//! `cargo run --release -p oneiroi-rgp -- <capture.rgp> [<other.rgp>]
//! [--events] [--all] [--filter <text>] [--json]`
//!
//! Prints how long the labelled regions (wgpu's passes) and the events of
//! an RGP capture ran on the GPU. With two captures, compares their
//! regions. `--events` lists every event with waves (`--all`: every
//! event), `--filter` only those whose label or API name contains the
//! text, `--json` everything read instead of tables. Durations with `~`
//! are of graphics events, whose waves are told apart by time alone.

use oneiroi_rgp::{capture, report};

const USAGE: &str =
    "usage: oneiroi-rgp <capture.rgp> [<other.rgp>] [--events] [--all] [--filter <text>] [--json]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let mut filter = "";
    let mut paths = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--filter" => {
                i += 1;
                filter = args.get(i).map_or("", String::as_str);
            }
            "--events" | "--all" | "--json" => {}
            other if other.starts_with("--") => fail(USAGE),
            path => paths.push(path),
        }
        i += 1;
    }
    let captures: Vec<(String, capture::Capture)> = match paths.as_slice() {
        [_] | [_, _] => paths.iter().map(|path| load(path)).collect(),
        _ => fail(USAGE),
    };
    if flag("--json") {
        let all: Vec<&capture::Capture> = captures.iter().map(|(_, c)| c).collect();
        let json = match all.as_slice() {
            [one] => serde_json::to_string_pretty(one),
            many => serde_json::to_string_pretty(many),
        };
        println!("{}", json.unwrap());
        return;
    }
    for (name, capture) in &captures {
        println!("{}", report::summary(capture, name));
    }
    match captures.as_slice() {
        [(_, a), (_, b)] => println!("{}", report::compare_table(a, b)),
        [(_, capture)] => {
            println!("{}", report::region_table(capture));
            if flag("--events") || !filter.is_empty() {
                println!("{}", report::event_table(capture, filter, flag("--all")));
            }
        }
        _ => unreachable!(),
    }
}

fn load(path: &str) -> (String, capture::Capture) {
    let file = std::fs::read(path).unwrap_or_else(|error| fail(&format!("{path}: {error}")));
    let capture = capture::read(&file).unwrap_or_else(|error| fail(&format!("{path}: {error}")));
    let name = std::path::Path::new(path)
        .file_name()
        .map_or(path.into(), |n| n.to_string_lossy().into_owned());
    (name, capture)
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}
