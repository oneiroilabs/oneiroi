//! `cargo run --release -p oneiroi-perf -- <capture.rgp | saved.json>...
//! [--min <µs>] [--save <directory>] [--json]`
//!
//! Lists the problems of each capture, the most time at stake first, and
//! what could not be checked. `--min` hides findings with less at stake
//! (default: 1% of the capture). `--save` keeps the record of each capture
//! as JSON, which can be read again in its place. `--json` prints the
//! records and findings instead of tables.
//!
//! `cargo run --release -p oneiroi-perf -- run --panel <directory>
//! [--out <directory>] [--against <other build>] [--accept] [--starts <n>]
//! [--captures <n>] [--dispatches <n>] [--warm <s>] [--min <µs>] [--json]
//! -- <benchmark> [<arguments>]`
//!
//! Measures the benchmark with timestamps in `n` starts (default 5),
//! captures it `n` times with
//! counters (default 5) and once with instruction tracing, and lists what
//! the captures agree on. `--panel` is the directory of the Radeon
//! Developer Tool Suite (or `ONEIROI_PERF_PANEL`). All of it is kept in
//! `--out` (default `profiles/run`), where `run.json` can be read again.
//!
//! The run is compared with the baseline of its GPU and case, if there is
//! one: `--accept` makes it the baseline, in `benchmarks/profiles`. With
//! `--against` it is compared with another build of the benchmark instead,
//! whose starts take turns with its own.
//!
//! `cargo run --release -p oneiroi-perf -- check [--panel <directory>]
//! [--base <branch>] [--only <text>] [--starts <n>] [--out <directory>]`
//!
//! Compares the branch which is checked out with where it left `--base`
//! (default `origin/main`), over the cases of [`oneiroi_perf::check`]. A
//! case is captured on both only if it got slower. The times are kept in
//! `benchmarks/frames`, to be committed with the branch, unless something
//! is not committed yet. Without the panel it only times, at whatever clocks
//! the GPU picks, and keeps nothing. It exits with 2 if something got slower.
//!
//! `cargo run --release -p oneiroi-perf -- build (--bin | --example) <name>
//! <commit>...` builds a benchmark as each commit has it, and prints where
//! the executables are. They are kept, for all worktrees, and built without
//! the optimization over all crates of a release, which takes minutes: only
//! compare the times of the CPU with those of another build made like this.
//!
//! `cargo run --release -p oneiroi-perf -- alone -- <command> [<arguments>]`
//! runs a command once nobody else builds or measures with this program, and
//! lets nobody else begin until it ends. It exits with what the command did.
//!
//! `cargo run --release -p oneiroi-perf -- compare <before.json>
//! <after.json> [--json]` compares two runs kept before.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use oneiroi_perf::{
    build::{Kind, Place, Program, Turn},
    check::{self, Options},
    compare::compare,
    drive::{self, Held, Job, Timed},
    history::file_name,
    record::Record,
    report,
    rules::{self, Analysis},
    run::{self, Clocks, Run, Summary},
    times::Times,
};
use serde::Serialize;

/// The directory of the Radeon Developer Tool Suite.
const PANEL: &str = "ONEIROI_PERF_PANEL";

const USAGE: &str = "\
usage: oneiroi-perf <capture.rgp | saved.json>... [--min <µs>] [--save <directory>] [--json]
       oneiroi-perf run --panel <directory> [--out <directory>] [--against <other build>] [--accept] [--starts <n>] [--captures <n>] [--dispatches <n>] [--warm <s>] [--min <µs>] [--json] -- <benchmark> [<arguments>]
       oneiroi-perf check [--panel <directory>] [--base <branch>] [--only <text>] [--starts <n>] [--out <directory>]
       oneiroi-perf build (--bin | --example) <name> <commit>...
       oneiroi-perf alone -- <command> [<arguments>]
       oneiroi-perf compare <before.json> <after.json> [--json]";

#[derive(Serialize)]
#[serde(untagged)]
enum Analyzed {
    Capture { record: Record, analysis: Analysis },
    Run { run: Run, summary: Summary },
}

enum Input {
    Capture(Record),
    Run(Run),
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.split_first() {
        Some((first, rest)) if first == "run" => measure(rest),
        Some((first, rest)) if first == "check" => check_branch(rest),
        Some((first, rest)) if first == "build" => build(rest),
        Some((first, rest)) if first == "alone" => alone(rest),
        Some((first, rest)) if first == "compare" => compare_saved(rest),
        _ => read(&args),
    };
    if let Err(why) = done {
        eprintln!("{why}");
        std::process::exit(1);
    }
}

fn read(args: &[String]) -> Result<(), String> {
    let mut min = None;
    let mut save: Option<PathBuf> = None;
    let mut json = false;
    let mut paths = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--min" => min = Some(number(args.next())?),
            "--save" => save = Some(args.next().ok_or(USAGE)?.into()),
            "--json" => json = true,
            other if other.starts_with("--") => return Err(USAGE.into()),
            path => paths.push(PathBuf::from(path)),
        }
    }
    if paths.is_empty() {
        return Err(USAGE.into());
    }
    let mut all = Vec::new();
    for path in &paths {
        let input = load(path).map_err(|why| format!("{}: {why}", path.display()))?;
        if let (Input::Capture(record), Some(directory)) = (&input, &save) {
            std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
            write(&directory.join(format!("{}.json", record.name)), record)?;
        }
        all.push(analyze(input));
    }
    print(&all, min, json);
    Ok(())
}

fn measure(args: &[String]) -> Result<(), String> {
    let mut panel = std::env::var_os(PANEL).map(PathBuf::from);
    let mut out = PathBuf::from("profiles/run");
    let mut against = None;
    let mut accept = false;
    let (mut starts, mut captures, mut dispatches) = (5, 5, 100);
    let mut warm = None;
    let mut min = None;
    let mut json = false;
    let mut args = args.iter();
    loop {
        match args.next().ok_or(USAGE)?.as_str() {
            "--panel" => panel = Some(args.next().ok_or(USAGE)?.into()),
            "--out" => out = args.next().ok_or(USAGE)?.into(),
            "--against" => against = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            "--accept" => accept = true,
            "--starts" => starts = number(args.next())?,
            "--captures" => captures = number(args.next())?,
            "--dispatches" => dispatches = number(args.next())?,
            "--warm" => warm = Some(number(args.next())?),
            "--min" => min = Some(number(args.next())?),
            "--json" => json = true,
            "--" => break,
            _ => return Err(USAGE.into()),
        }
    }
    let benchmark = PathBuf::from(args.next().ok_or(USAGE)?);
    let args: Vec<String> = args.cloned().collect();
    let panel = panel.ok_or("--panel names the directory of the Radeon Developer Tool Suite")?;
    let panel = command_line(&panel);
    let job = |benchmark: PathBuf, out: PathBuf| Job {
        benchmark,
        args: args.clone(),
        panel: panel.clone(),
        out,
        starts,
        captures,
        dispatches,
        warm: warm.map(Duration::from_secs),
        patience: Duration::from_secs(60),
    };
    let mut jobs = vec![job(benchmark, out.clone())];
    if let Some(against) = against {
        jobs.push(job(against, out.join("against")));
    }
    let _alone = Place::of(&root())?.turn(Turn::Alone)?;
    let held = Held::stable(&jobs[0].panel)?;
    let mut runs = jobs
        .iter()
        .zip(drive::time(&jobs)?)
        .map(|(job, timed)| collect(job, &timed, Held::clocks(&held)))
        .collect::<Result<Vec<Run>, String>>()?;
    drop(held);
    let other = runs.drain(1..).next();
    let run = runs.remove(0);
    let baseline = baseline_path(&run);
    let before = match other {
        // Not a commit's: say which file it was instead.
        Some(other) => Some(Run {
            commit: jobs[1].benchmark.display().to_string(),
            ..other
        }),
        None if baseline.exists() => match load(&baseline)? {
            Input::Run(run) => Some(run),
            Input::Capture(_) => return Err(format!("{} is no run", baseline.display())),
        },
        None => None,
    };
    if let (Some(before), false) = (&before, json) {
        let changes = compare(before, &run);
        println!("{}", report::comparison(before, &run, &changes));
    }
    if accept {
        std::fs::create_dir_all(baseline.with_file_name(""))
            .map_err(|error| format!("{}: {error}", baseline.display()))?;
        write(&baseline, &run)?;
        eprintln!("the new baseline is {}", baseline.display());
    }
    print(&[analyze(Input::Run(run))], min, json);
    Ok(())
}

/// The panel without a window in `directory`.
fn command_line(directory: &Path) -> PathBuf {
    directory
        .join("RadeonDeveloperPanelCLI")
        .with_extension(std::env::consts::EXE_EXTENSION)
}

/// Captures `job` and puts that together with its times, kept as one file
/// next to them.
fn collect(job: &Job, timed: &Timed, clocks: Clocks) -> Result<Run, String> {
    fn all<T>(
        paths: &[PathBuf],
        read: impl Fn(&Path) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let read = |path: &PathBuf| read(path).map_err(|why| format!("{}: {why}", path.display()));
        paths.iter().map(read).collect()
    }
    let name = job.benchmark.file_stem().unwrap_or_default();
    let name = [name.to_string_lossy().into_owned()];
    let mut run = Run {
        version: run::VERSION,
        benchmark: [&name[..], &job.args].concat().join(" "),
        commit: commit(),
        clocks,
        times: all(&timed.times, Times::load)?,
        captures: Vec::new(),
    };
    let missing = |path: &Path| Ok(Record::decode(path)?.missing(run.labels()));
    let captures = drive::capture(job, timed.took, &missing)?;
    run.captures = all(&captures, Record::decode)?;
    write(&job.out.join("run.json"), &run)?;
    Ok(run)
}

/// What the program exits with when a check found something slower.
const SLOWER: i32 = 2;

/// The checkout this was built in.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn build(args: &[String]) -> Result<(), String> {
    let [kind, name, commits @ ..] = args else {
        return Err(USAGE.into());
    };
    let kind = match kind.as_str() {
        "--bin" => Kind::Bin,
        "--example" => Kind::Example,
        _ => return Err(USAGE.into()),
    };
    if commits.is_empty() {
        return Err(USAGE.into());
    }
    let place = Place::of(&root())?;
    // All of them, so that a wrong one is known before the first is built.
    let commits: Vec<String> = commits
        .iter()
        .map(|commit| place.commit(commit))
        .collect::<Result<_, _>>()?;
    let _building = place.turn(Turn::Together)?;
    for commit in &commits {
        match &place.build(commit, &[Program { kind, name }])?[..] {
            [Some(built)] => println!("{}", built.display()),
            _ => return Err(format!("{commit} has no {name}")),
        }
    }
    Ok(())
}

fn alone(args: &[String]) -> Result<(), String> {
    let [separator, command, args @ ..] = args else {
        return Err(USAGE.into());
    };
    if separator != "--" {
        return Err(USAGE.into());
    }
    let ended = Place::of(&root())?.alone(Command::new(command).args(args))?;
    std::process::exit(ended)
}

fn check_branch(args: &[String]) -> Result<(), String> {
    let root = root();
    let mut options = Options {
        panel: std::env::var_os(PANEL).map(PathBuf::from),
        base: "origin/main".into(),
        only: None,
        starts: 5,
        out: root.join("profiles/check"),
        root,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match arg.as_str() {
            "--panel" => options.panel = Some(value.into()),
            "--base" => options.base = value.clone(),
            "--only" => options.only = Some(value.clone()),
            "--starts" => options.starts = number(Some(value))?,
            "--out" => options.out = value.into(),
            _ => return Err(USAGE.into()),
        }
    }
    options.panel = options.panel.map(|panel| command_line(&panel));
    if options.panel.is_none() {
        eprintln!("without `--panel` the clocks are not held, and nothing is captured or kept");
    }
    let checked = check::check(&options, &mut |checked| {
        println!("{}", report::checked(checked));
    })?;
    println!("{}", report::check(&checked));
    if let Some(kept) = check::keep(&options.root.join("benchmarks/frames"), &checked)? {
        println!("The times are kept in {}.", kept.display());
    }
    if checked.iter().any(|checked| checked.slower()) {
        std::process::exit(SLOWER);
    }
    Ok(())
}

fn compare_saved(args: &[String]) -> Result<(), String> {
    let (json, paths): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| *a == "--json");
    let [before, after] = paths[..] else {
        return Err(USAGE.into());
    };
    let load = |path: &str| match load(Path::new(path)) {
        Ok(Input::Run(run)) => Ok(run),
        Ok(Input::Capture(_)) => Err(format!("{path}: one capture, not a run")),
        Err(why) => Err(format!("{path}: {why}")),
    };
    let (before, after) = (load(before)?, load(after)?);
    let changes = compare(&before, &after);
    match json.is_empty() {
        true => println!("{}", report::comparison(&before, &after, &changes)),
        false => println!(
            "{}",
            serde_json::to_string_pretty(&changes).expect("changes are plain data")
        ),
    }
    Ok(())
}

/// Where the baseline of the GPU and case of `run` is kept.
fn baseline_path(run: &Run) -> PathBuf {
    let device = run.captures.first().map_or("", |c| &c.device);
    let name = file_name(&format!("{device} {}", run.benchmark));
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../benchmarks/profiles")
        .join(format!("{name}.json"))
}

fn analyze(input: Input) -> Analyzed {
    match input {
        Input::Capture(record) => Analyzed::Capture {
            analysis: rules::analyze(&record),
            record,
        },
        Input::Run(run) => Analyzed::Run {
            summary: run.summarize(),
            run,
        },
    }
}

fn print(all: &[Analyzed], min: Option<f64>, json: bool) {
    if json {
        let text = serde_json::to_string_pretty(all).expect("records are plain data");
        println!("{text}");
        return;
    }
    for analyzed in all {
        let text = match analyzed {
            Analyzed::Capture { record, analysis } => {
                report::report(record, analysis, min.unwrap_or(record.length / 100.0))
            }
            Analyzed::Run { run, summary } => {
                let shortest = run.captures.iter().map(|c| c.length).reduce(f64::min);
                let least = shortest.unwrap_or(0.0) / 100.0;
                report::run_report(run, summary, min.unwrap_or(least))
            }
        };
        println!("{text}");
    }
}

fn load(path: &Path) -> Result<Input, String> {
    if path.extension().is_none_or(|extension| extension != "json") {
        return Record::decode(path).map(Input::Capture);
    }
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    #[derive(serde::Deserialize)]
    struct Kind {
        captures: Option<serde::de::IgnoredAny>,
    }
    let kind: Kind = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    match kind.captures {
        Some(_) => Run::load(&text).map(Input::Run),
        None => Record::load(&text).map(Input::Capture),
    }
}

fn write(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string(value).expect("records are plain data");
    std::fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

fn number<T: std::str::FromStr>(arg: Option<&String>) -> Result<T, String> {
    arg.and_then(|arg| arg.parse().ok()).ok_or(USAGE.into())
}

/// The commit of the directory it runs in, which built the benchmark.
fn commit() -> String {
    let output = Command::new("git")
        .args(["describe", "--always", "--dirty"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => "unknown".into(),
    }
}
