//! Whether a branch draws slower than what it is based on, over a fixed set
//! of cases.
//!
//! Both are built with the same settings, and the starts of every case take
//! turns between them. Timestamps alone decide: a pass which got slower has
//! to do so in two rounds. Only then both builds are captured, to say what
//! else changed about it, so a check of a branch which slows nothing down
//! never waits for the profiler.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    build::{Kind, Place, Program, Turn, build, git},
    compare::{Comparison, Verdict, compare},
    drive::{self, Held, Job, Timed},
    history::{History, Kept},
    record::Record,
    run::{self, Clocks, Run},
    times::Times,
};

/// A benchmark and what it is called with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Case {
    pub kind: Kind,
    /// The name of the benchmark, whichever package it is in: it may be in
    /// another one on the branch.
    pub benchmark: &'static str,
    pub args: &'static [&'static str],
}

impl Case {
    fn program(&self) -> Program<'static> {
        Program {
            kind: self.kind,
            name: self.benchmark,
        }
    }

    pub fn name(&self) -> String {
        [&[self.benchmark], self.args].concat().join(" ")
    }
}

/// References, tubes, and what artists see: whole graphs in the editor.
pub const CASES: [Case; 10] = [
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["meadow", "across"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["palace", "overview"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["forest", "overview"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["forest", "across"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["city", "inside"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "frames",
        args: &["city", "inside", "districts=32"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "scatter_bench",
        args: &["--case", "1000", "0"],
    },
    Case {
        kind: Kind::Example,
        benchmark: "scatter_bench",
        args: &["--case", "1000", "1"],
    },
    Case {
        kind: Kind::Bin,
        benchmark: "sweeps",
        args: &["draw", "1000"],
    },
    Case {
        kind: Kind::Bin,
        benchmark: "sweeps",
        args: &["sweep", "1000", "one"],
    },
];

pub struct Options {
    /// The checkout of the branch.
    pub root: PathBuf,
    /// `RadeonDeveloperPanelCLI`. Without it clocks are not held, and
    /// nothing is captured.
    pub panel: Option<PathBuf>,
    /// The branch it will be merged into.
    pub base: String,
    /// Only cases whose name contains this.
    pub only: Option<String>,
    pub starts: u32,
    pub out: PathBuf,
}

/// One of the two builds of a case.
pub struct Side<'a> {
    pub job: &'a Job,
    pub commit: &'a str,
}

/// What a check found out about one case.
pub struct Checked {
    pub case: String,
    pub before: Option<Run>,
    pub after: Run,
    /// `None` without something to compare with.
    pub changes: Option<Comparison>,
    /// The passes which were slower in the first round only.
    pub passing: Vec<String>,
}

impl Checked {
    pub fn slower(&self) -> bool {
        let changes = self.changes.iter();
        changes.flat_map(|changes| changes.slower()).count() > 0
    }
}

/// Builds the branch and what it is based on, and checks every case.
pub fn check(options: &Options, report: &mut dyn FnMut(&Checked)) -> Result<Vec<Checked>, String> {
    let root = &options.root;
    let base = merge_base(root, &options.base)?;
    let place = Place::of(root)?;
    let wanted = |case: &&Case| {
        let only = options.only.as_ref();
        only.is_none_or(|only| case.name().contains(only.as_str()))
    };
    let cases: Vec<&Case> = CASES.iter().filter(wanted).collect();
    if cases.is_empty() {
        let names = CASES.map(|case| case.name()).join(", ");
        return Err(format!("no case has that in its name: {names}"));
    }
    let commits = [git(root, &["describe", "--always", &base])?, describe(root)];
    let programs: Vec<Program> = cases.iter().map(|case| case.program()).collect();
    let building = place.turn(Turn::Together)?;
    // Its own directory: cargo takes what one checkout built for up to date
    // in another.
    let after = build(root, &root.join("target/perf/build"), &programs)?;
    let before = place.build(&base, &programs)?;
    drop(building);
    let _measuring = place.turn(Turn::Alone)?;
    let held = match &options.panel {
        Some(panel) => Held::stable(panel)?,
        None => None,
    };
    let clocks = Held::clocks(&held);
    let mut all = Vec::new();
    for ((case, before), after) in cases.iter().zip(before).zip(after) {
        let name = case.name();
        let Some(after) = after else {
            return Err(format!("this branch has no benchmark {}", case.benchmark));
        };
        let job = |benchmark: PathBuf, build: &str| Job {
            benchmark,
            args: case.args.iter().map(|arg| arg.to_string()).collect(),
            panel: options.panel.clone().unwrap_or_default(),
            out: options
                .out
                .join(crate::history::file_name(&name))
                .join(build),
            starts: options.starts,
            captures: 1,
            dispatches: 100,
            warm: None,
            patience: Duration::from_secs(60),
        };
        let after = job(after, "after");
        let before = before.map(|before| job(before, "before"));
        eprintln!("measuring {name}");
        let after = Side {
            job: &after,
            commit: &commits[1],
        };
        let before = before.as_ref().map(|job| Side {
            job,
            commit: &commits[0],
        });
        let capture = options.panel.is_some();
        let checked = check_case(&name, before, after, clocks, capture, &Record::decode)?;
        report(&checked);
        all.push(checked);
    }
    Ok(all)
}

/// Times one case, and captures it if it got slower and `captures` says
/// that it can be.
pub fn check_case(
    name: &str,
    before: Option<Side>,
    after: Side,
    clocks: Clocks,
    captures: bool,
    decode: &dyn Fn(&Path) -> Result<Record, String>,
) -> Result<Checked, String> {
    let run = |side: &Side, timed: &Timed| -> Result<Run, String> {
        let load = |path: &PathBuf| Times::load(path);
        Ok(Run {
            version: run::VERSION,
            benchmark: name.into(),
            commit: side.commit.into(),
            clocks,
            times: timed.times.iter().map(load).collect::<Result<_, _>>()?,
            captures: Vec::new(),
        })
    };
    let Some(before) = before else {
        let timed = drive::time(std::slice::from_ref(after.job))?;
        let run = run(&after, &timed[0])?;
        save(after.job, &run)?;
        return Ok(Checked {
            case: name.into(),
            before: None,
            after: run,
            changes: None,
            passing: Vec::new(),
        });
    };
    let jobs = [before.job.clone(), after.job.clone()];
    let round = || -> Result<_, String> {
        let timed = drive::time(&jobs)?;
        let runs = [run(&before, &timed[0])?, run(&after, &timed[1])?];
        let changes = compare(&runs[0], &runs[1]);
        Ok((timed, runs, changes))
    };
    let labels = |changes: &Comparison| -> Vec<Option<String>> {
        changes.slower().map(|pass| pass.label.clone()).collect()
    };
    let (mut timed, mut runs, mut changes) = round()?;
    let first = labels(&changes);
    let mut passing = Vec::new();
    if !first.is_empty() {
        eprintln!("something got slower, measuring again");
        (timed, runs, changes) = round()?;
        let second = labels(&changes);
        // Slower only this time is chance as well.
        for pass in changes.passes.iter_mut() {
            if pass.verdict == Verdict::Slower && !first.contains(&pass.label) {
                pass.verdict = Verdict::Unsteady;
            }
        }
        let gone = first.into_iter().filter(|label| !second.contains(label));
        passing = gone.map(|label| label.unwrap_or(FRAME.into())).collect();
    }
    let slower: Vec<Option<String>> = labels(&changes);
    if captures && !slower.is_empty() {
        for ((job, timed), run) in jobs.iter().zip(&timed).zip(&mut runs) {
            let labels = run.labels().to_vec();
            let missing = |path: &Path| Ok(decode(path)?.missing(&labels));
            // The times are worth reporting without a capture, too.
            let captured = drive::capture(job, timed.took, &missing)
                .and_then(|paths| paths.iter().map(|path| decode(path)).collect());
            match captured {
                Ok(captures) => run.captures = captures,
                Err(why) => eprintln!("{name} was not captured: {why}"),
            }
        }
        if runs.iter().all(|run| !run.captures.is_empty()) {
            // The times are the same as before, so the verdicts stay but for
            // those which were chance.
            changes = compare(&runs[0], &runs[1]);
            for pass in changes.passes.iter_mut() {
                if pass.verdict == Verdict::Slower && !slower.contains(&pass.label) {
                    pass.verdict = Verdict::Unsteady;
                }
            }
        }
    }
    let [before_run, after_run] = runs;
    for (job, run) in jobs.iter().zip([&before_run, &after_run]) {
        save(job, run)?;
    }
    Ok(Checked {
        case: name.into(),
        before: Some(before_run),
        after: after_run,
        changes: Some(changes),
        passing,
    })
}

/// Writes `run` next to what `job` left behind.
fn save(job: &Job, run: &Run) -> Result<(), String> {
    let path = job.out.join("run.json");
    let text = serde_json::to_string(run).expect("plain data");
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// What the whole frame is called where passes are.
pub const FRAME: &str = "whole frame";

/// At the end of a commit something was changed since.
const DIRTY: &str = "-dirty";

/// Keeps the times of `checked` for later in `directory`, and says where.
/// `None` if they were not measured at held clocks, as those can not be
/// compared with others, or are of no commit.
pub fn keep(directory: &Path, checked: &[Checked]) -> Result<Option<PathBuf>, String> {
    let steady = checked
        .iter()
        .filter(|c| c.after.clocks == Clocks::Stable && !c.after.commit.ends_with(DIRTY));
    let mut history: Option<History> = None;
    for checked in steady {
        let device = checked.after.times.first().map(|t| t.device.clone());
        let Some((device, kept)) = device.zip(Kept::of(&checked.after)) else {
            continue;
        };
        let history = match &mut history {
            Some(history) => history,
            None => history.insert(History::load(directory, &device)?),
        };
        history.cases.insert(checked.case.clone(), kept);
    }
    history.map(|history| history.save(directory)).transpose()
}

/// Where the branch checked out in `root` left `base`, after fetching that:
/// what was merged since is no change of the branch.
fn merge_base(root: &Path, base: &str) -> Result<String, String> {
    if let Some((remote, branch)) = base.split_once('/')
        && let Err(why) = git(root, &["fetch", "--quiet", remote, branch])
    {
        eprintln!("comparing with {base} as it is here: {why}");
    }
    git(root, &["merge-base", "HEAD", base])
}

/// The commit checked out in `root`, marked if something was changed since:
/// times which are kept don't count, they change with every check.
fn describe(root: &Path) -> String {
    let Ok(commit) = git(root, &["describe", "--always"]) else {
        return "unknown".into();
    };
    let changed = ["status", "--porcelain", "--", ".", ":!benchmarks"];
    match git(root, &changed) {
        Ok(changed) if changed.is_empty() => commit,
        _ => commit + DIRTY,
    }
}
