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
//! [--out <directory>] [--captures <n>] [--dispatches <n>] [--warm <s>]
//! [--min <µs>] [--json] -- <benchmark> [<arguments>]`
//!
//! Measures the benchmark with timestamps, captures it `n` times with
//! counters (default 5) and once with instruction tracing, and lists what
//! the captures agree on. `--panel` is the directory of the Radeon
//! Developer Tool Suite (or `ONEIROI_PERF_PANEL`). All of it is kept in
//! `--out` (default `profiles/run`), where `run.json` can be read again.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use oneiroi_perf::{
    drive::{Job, drive},
    record::Record,
    report,
    rules::{self, Analysis},
    run::{self, Run, Summary},
    times::Times,
};
use oneiroi_rgp::capture;
use serde::Serialize;

const USAGE: &str = "\
usage: oneiroi-perf <capture.rgp | saved.json>... [--min <µs>] [--save <directory>] [--json]
       oneiroi-perf run --panel <directory> [--out <directory>] [--captures <n>] [--dispatches <n>] [--warm <s>] [--min <µs>] [--json] -- <benchmark> [<arguments>]";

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
    let mut panel = std::env::var_os("ONEIROI_PERF_PANEL").map(PathBuf::from);
    let mut out = PathBuf::from("profiles/run");
    let (mut captures, mut dispatches, mut warm) = (5, 100, 15);
    let mut min = None;
    let mut json = false;
    let mut args = args.iter();
    loop {
        match args.next().ok_or(USAGE)?.as_str() {
            "--panel" => panel = Some(args.next().ok_or(USAGE)?.into()),
            "--out" => out = args.next().ok_or(USAGE)?.into(),
            "--captures" => captures = number(args.next())?,
            "--dispatches" => dispatches = number(args.next())?,
            "--warm" => warm = number(args.next())?,
            "--min" => min = Some(number(args.next())?),
            "--json" => json = true,
            "--" => break,
            _ => return Err(USAGE.into()),
        }
    }
    let benchmark = PathBuf::from(args.next().ok_or(USAGE)?);
    let args: Vec<String> = args.cloned().collect();
    let panel = panel.ok_or("--panel names the directory of the Radeon Developer Tool Suite")?;
    let job = Job {
        panel: panel
            .join("RadeonDeveloperPanelCLI")
            .with_extension(std::env::consts::EXE_EXTENSION),
        out,
        captures,
        dispatches,
        warm: Duration::from_secs(warm),
        patience: Duration::from_secs(60),
        benchmark,
        args,
    };
    let files = drive(&job)?;
    let name = job.benchmark.file_stem().unwrap_or_default();
    let run = Run {
        version: run::VERSION,
        benchmark: [&*name.to_string_lossy()]
            .into_iter()
            .chain(job.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        commit: commit(),
        clocks: files.clocks,
        times: files.times.as_deref().map(Times::load).transpose()?,
        captures: files
            .captures
            .iter()
            .map(|path| decode(path).map_err(|why| format!("{}: {why}", path.display())))
            .collect::<Result<_, _>>()?,
    };
    write(&job.out.join("run.json"), &run)?;
    print(&[analyze(Input::Run(run))], min, json);
    Ok(())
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
        return decode(path).map(Input::Capture);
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

fn decode(path: &Path) -> Result<Record, String> {
    let file = std::fs::read(path).map_err(|error| error.to_string())?;
    let options = capture::Options { instructions: true };
    let capture = capture::read_with(&file, options).map_err(|error| error.to_string())?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok(Record::new(&name, &capture))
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
