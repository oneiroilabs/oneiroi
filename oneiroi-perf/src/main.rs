//! `cargo run --release -p oneiroi-perf -- <capture.rgp | record.json>...
//! [--min <µs>] [--save <directory>] [--json]`
//!
//! Lists the problems of each capture, the most time at stake first, and
//! what could not be checked. `--min` hides findings with less at stake
//! (default: 1% of the capture). `--save` keeps the record of each capture
//! as JSON, which can be read again in its place. `--json` prints the
//! records and findings instead of tables.

use std::path::{Path, PathBuf};

use oneiroi_perf::{
    record::Record,
    report,
    rules::{self, Analysis},
};
use oneiroi_rgp::capture;
use serde::Serialize;

const USAGE: &str =
    "usage: oneiroi-perf <capture.rgp | record.json>... [--min <µs>] [--save <directory>] [--json]";

#[derive(Serialize)]
struct Analyzed {
    record: Record,
    analysis: Analysis,
}

fn main() {
    let mut min = None;
    let mut save: Option<PathBuf> = None;
    let mut json = false;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--min" => {
                let number = args.next().and_then(|number| number.parse::<f64>().ok());
                min = Some(number.unwrap_or_else(|| fail(USAGE)));
            }
            "--save" => save = Some(args.next().unwrap_or_else(|| fail(USAGE)).into()),
            "--json" => json = true,
            other if other.starts_with("--") => fail(USAGE),
            path => paths.push(PathBuf::from(path)),
        }
    }
    if paths.is_empty() {
        fail(USAGE);
    }
    let mut all = Vec::new();
    for path in &paths {
        let record = load(path).unwrap_or_else(|why| fail(&format!("{}: {why}", path.display())));
        if let Some(directory) = &save {
            let target = directory.join(format!("{}.json", record.name));
            let text = serde_json::to_string(&record).expect("a record is plain data");
            std::fs::create_dir_all(directory)
                .and_then(|()| std::fs::write(&target, text))
                .unwrap_or_else(|error| fail(&format!("{}: {error}", target.display())));
        }
        let analysis = rules::analyze(&record);
        if !json {
            let min = min.unwrap_or(record.length / 100.0);
            println!("{}", report::report(&record, &analysis, min));
        }
        all.push(Analyzed { record, analysis });
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&all).expect("records are plain data")
        );
    }
}

fn load(path: &Path) -> Result<Record, String> {
    if path
        .extension()
        .is_some_and(|extension| extension == "json")
    {
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        return Record::load(&text);
    }
    let file = std::fs::read(path).map_err(|error| error.to_string())?;
    let options = capture::Options { instructions: true };
    let capture = capture::read_with(&file, options).map_err(|error| error.to_string())?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok(Record::new(&name, &capture))
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}
