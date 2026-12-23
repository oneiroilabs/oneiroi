//! Builds benchmarks of any commit, and gives builds and measurements their
//! turns.
//!
//! All worktrees of a repository share one [`Place`], in the first checkout.
//! There every commit is built, one after the other, with the dependencies of
//! the last one. What was built is kept for each commit.

use std::{
    fs::{File, TryLockError},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// What cargo calls the kind of a target.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bin = 0,
    Example = 1,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Bin => "bin",
            Kind::Example => "example",
        }
    }
}

/// Something to build, whichever package it is in: it may be in another one
/// in another commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program<'a> {
    pub kind: Kind,
    pub name: &'a str,
}

/// Set for a command which has its turn already, so that what it starts does
/// not wait for it.
const HAS_TURN: &str = "ONEIROI_PERF_HAS_TURN";

/// Where commits are checked out and built, for all worktrees.
pub struct Place(pub(crate) PathBuf);

impl Place {
    /// That of the repository `root` is a checkout of: in the first one, as a
    /// new worktree would build all dependencies again.
    pub fn of(root: &Path) -> Result<Place, String> {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let common = PathBuf::from(git(root, &common)?);
        // The repository of a submodule, or a bare one, is in no checkout.
        let first = match common.file_name() {
            Some(name) if name == ".git" => common.parent().unwrap_or(root),
            _ => root,
        };
        Ok(Place(first.join("target").join("perf")))
    }

    /// The whole name of `commit`, which may be a branch or a short one.
    pub fn commit(&self, commit: &str) -> Result<String, String> {
        let Place(place) = self;
        std::fs::create_dir_all(place).map_err(|e| format!("{}: {e}", place.display()))?;
        let commit = format!("{commit}^{{commit}}");
        git(
            place,
            &["rev-parse", "--verify", "--end-of-options", &commit],
        )
    }

    /// Waits until this may build, next to others who do, or measure, while
    /// nobody else does either. The turn ends once the file is dropped.
    pub fn turn(&self, turn: Turn) -> Result<Option<File>, String> {
        if std::env::var_os(HAS_TURN).is_some() {
            return Ok(None);
        }
        lock(&self.0.join("quiet.lock"), turn).map(Some)
    }

    /// Runs `command` alone, and says what it ended with.
    pub fn alone(&self, command: &mut Command) -> Result<i32, String> {
        let _alone = self.turn(Turn::Alone)?;
        let status = command.env(HAS_TURN, "1").status();
        let status =
            status.map_err(|error| format!("{}: {error}", command.get_program().display()))?;
        Ok(status.code().unwrap_or(1))
    }

    /// Builds `programs` as `commit` has them, `None` for those it does not
    /// have. Only during a [`Turn::Together`].
    pub fn build(
        &self,
        commit: &str,
        programs: &[Program],
    ) -> Result<Vec<Option<PathBuf>>, String> {
        let Place(place) = self;
        let own = place.join(format!("{commit}-{}", rustc()?));
        keep_built(&own, programs, &mut || {
            let worktree = place.join("base");
            check_out(place, &worktree, commit)?;
            build(&worktree, &place.join("build-base"), programs)
        })
    }
}

/// Who else may hold a lock at the same time.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// All who want it together.
    Together = 0,
    Alone = 1,
}

/// Waits for `turn` at the lock file `path`. It ends once the file is
/// dropped, however the program ends.
pub(crate) fn lock(path: &Path, turn: Turn) -> Result<File, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(failed)?;
    }
    let file = File::create(path).map_err(failed)?;
    let tried = match turn {
        Turn::Together => file.try_lock_shared(),
        Turn::Alone => file.try_lock(),
    };
    match tried {
        Ok(()) => return Ok(file),
        Err(TryLockError::WouldBlock) => eprintln!("waiting for others who build or measure"),
        Err(TryLockError::Error(error)) => return Err(failed(error)),
    }
    match turn {
        Turn::Together => file.lock_shared(),
        Turn::Alone => file.lock(),
    }
    .map_err(failed)?;
    Ok(file)
}

/// The `programs` in `own`, the directory of one commit, where `build` is asked for them only if one is missing.
///
/// Only the executables are kept for each commit. All commits are built in
/// one place, one after the other: a target directory for each would build
/// all dependencies again.
pub(crate) fn keep_built(
    own: &Path,
    programs: &[Program],
    build: &mut dyn FnMut() -> Result<Vec<Option<PathBuf>>, String>,
) -> Result<Vec<Option<PathBuf>>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", own.display());
    let name = |program: &Program| format!("{}{}", program.name, std::env::consts::EXE_SUFFIX);
    let kept = || {
        let kept = programs.iter().map(|program| Some(own.join(name(program))));
        let kept: Vec<Option<PathBuf>> = kept.collect();
        let whole = kept.iter().flatten().all(|path| path.exists());
        whole.then_some(kept)
    };
    if let Some(kept) = kept() {
        return Ok(kept);
    }
    let _building = lock(&own.with_file_name("base.lock"), Turn::Alone)?;
    // Another one may have built them while this one waited.
    if let Some(kept) = kept() {
        return Ok(kept);
    }
    let built = build()?;
    std::fs::create_dir_all(own).map_err(failed)?;
    let keep = |(built, program): (Option<PathBuf>, &Program)| {
        let Some(built) = built else {
            return Ok(None);
        };
        // Another one, which does not wait, must never see half a file.
        let (part, whole) = (own.join("part"), own.join(name(program)));
        std::fs::copy(built, &part).map_err(failed)?;
        std::fs::rename(&part, &whole).map_err(failed)?;
        Ok(Some(whole))
    };
    built.into_iter().zip(programs).map(keep).collect()
}

/// The version of the compiler: with a new one everything is built again.
fn rustc() -> Result<String, String> {
    let output = Command::new("rustc")
        .arg("--version")
        .output()
        .map_err(|error| format!("rustc: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.split_whitespace().nth(1);
    version.map(String::from).ok_or("rustc: no version".into())
}

/// Checks `commit` out in `worktree`, which is only ever used for this.
fn check_out(root: &Path, worktree: &Path, commit: &str) -> Result<(), String> {
    // One which was deleted along with `target` is still known to git.
    git(root, &["worktree", "prune"])?;
    if worktree.join(".git").exists() {
        return git(worktree, &["checkout", "--quiet", "--detach", commit]).map(drop);
    }
    let path = worktree.to_string_lossy();
    let add = ["worktree", "add", "--quiet", "--detach", &path, commit];
    git(root, &add).map(drop)
}

/// Builds `programs` in the checkout `root`, and says where each is, `None` for
/// those it does not have.
pub(crate) fn build(
    root: &Path,
    target: &Path,
    programs: &[Program],
) -> Result<Vec<Option<PathBuf>>, String> {
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cargo: {error}"))?;
    let known: Metadata = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata in {}: {error}", root.display()))?;
    let mut found: Vec<Option<PathBuf>> = vec![None; programs.len()];
    for (at, program) in programs.iter().enumerate() {
        // The same one may be asked for twice, for two cases.
        if let Some(earlier) = programs[..at].iter().position(|earlier| earlier == program) {
            found[at] = found[earlier].clone();
            continue;
        }
        let Some(package) = known.package_of(program) else {
            continue;
        };
        eprintln!("building {} in {}", program.name, root.display());
        let output = Command::new("cargo")
            .args(["build", "--release", "--package", package])
            .args([&format!("--{}", program.kind.name()), program.name])
            .args(["--message-format", "json-render-diagnostics"])
            .arg("--target-dir")
            .arg(target)
            // Shaders are the same without it, and it takes minutes.
            .env("CARGO_PROFILE_RELEASE_LTO", "false")
            .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "16")
            .current_dir(root)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|error| format!("cargo: {error}"))?;
        if !output.status.success() {
            let place = root.display();
            return Err(format!("{} does not build in {place}", program.name));
        }
        let messages = String::from_utf8_lossy(&output.stdout);
        found[at] = messages.lines().find_map(|line| {
            let built: Built = serde_json::from_str(line).ok()?;
            let ours = built.target.name == program.name && built.target.is(program.kind);
            built.executable.filter(|_| ours)
        });
    }
    Ok(found)
}

/// What cargo says of a workspace.
#[derive(serde::Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(serde::Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
}

#[derive(serde::Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

/// What cargo says of something it built.
#[derive(serde::Deserialize)]
struct Built {
    target: Target,
    executable: Option<PathBuf>,
}

impl Target {
    fn is(&self, kind: Kind) -> bool {
        self.kind.iter().any(|own| own == kind.name())
    }
}

impl Metadata {
    fn package_of(&self, program: &Program) -> Option<&str> {
        let has = |package: &&Package| {
            let mut targets = package.targets.iter();
            targets.any(|target| target.name == program.name && target.is(program.kind))
        };
        self.packages.iter().find(has).map(|p| p.name.as_str())
    }
}

pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|error| format!("git: {error}"))?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_string()),
        false => Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}
