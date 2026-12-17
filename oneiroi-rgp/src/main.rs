//! `cargo run --release -p oneiroi-rgp -- <capture.rgp> [<other.rgp>]
//! [--events] [--all] [--filter <text>] [--hotspots [<n>]] [--gaps <µs>] [--counters] [--json]`
//!
//! Prints how long the labelled regions (wgpu's passes) and the events of
//! an RGP capture ran on the GPU. With two captures, compares their
//! regions. `--events` lists every event with waves (`--all`: every
//! event), `--filter` only those whose label or API name contains the
//! text, `--json` everything read instead of tables. Durations with `~`
//! are of graphics events, whose waves are told apart by time alone.
//! `--hotspots` lists the `n` (default 20) instructions the traced unit
//! spent the most time on, per event; `ONEIROI_OBJDUMP` names the
//! `llvm-objdump` that prints their text. `--gaps <µs>` lists the times
//! between waves when no wave ran of at least that long (default 10), and
//! whether the GPU had the work after them yet. A capture with hardware
//! counters ("Collect counters", `--rgp-counter-collection`) also lists
//! RGP's cache hit rates and memory traffic per region; `--counters` says
//! so when a capture has none.

use oneiroi_rgp::{capture, report};

const USAGE: &str = "usage: oneiroi-rgp <capture.rgp> [<other.rgp>] [--events] [--all] [--filter <text>] [--hotspots [<n>]] [--gaps <µs>] [--counters] [--json]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let mut filter = "";
    let mut hotspots = None;
    let mut gaps = 10.0;
    let mut paths = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--filter" => {
                i += 1;
                filter = args.get(i).map_or("", String::as_str);
            }
            "--hotspots" => {
                let n = args.get(i + 1).and_then(|n| n.parse().ok());
                if n.is_some() {
                    i += 1;
                }
                hotspots = Some(n.unwrap_or(20));
            }
            "--gaps" => {
                i += 1;
                gaps = args
                    .get(i)
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_else(|| fail(USAGE));
            }
            "--events" | "--all" | "--json" | "--counters" => {}
            other if other.starts_with("--") => fail(USAGE),
            path => paths.push(path),
        }
        i += 1;
    }
    let captures: Vec<(String, capture::Capture)> = match paths.as_slice() {
        [_] | [_, _] => paths
            .iter()
            .map(|path| load(path, hotspots.is_some()))
            .collect(),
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
        [(name_a, a), (name_b, b)] => {
            println!("{}", report::compare_table(a, b));
            for (name, capture) in [(name_a, a), (name_b, b)] {
                println!("{name}: {}", report::gap_table(capture, gaps));
            }
        }
        [(_, capture)] => {
            println!("{}", report::region_table(capture));
            println!("{}", report::gap_table(capture, gaps));
            if capture.counters.is_some() || flag("--counters") {
                println!("{}", report::counter_table(capture));
            }
            if flag("--events") || !filter.is_empty() {
                println!("{}", report::event_table(capture, filter, flag("--all")));
            }
            if let Some(top) = hotspots {
                println!("{}", report::instruction_table(capture, filter, top));
            }
        }
        _ => unreachable!(),
    }
}

fn load(path: &str, instructions: bool) -> (String, capture::Capture) {
    let file = std::fs::read(path).unwrap_or_else(|error| fail(&format!("{path}: {error}")));
    let capture = capture::read_with(&file, capture::Options { instructions })
        .unwrap_or_else(|error| fail(&format!("{path}: {error}")));
    let name = std::path::Path::new(path)
        .file_name()
        .map_or(path.into(), |n| n.to_string_lossy().into_owned());
    (name, capture)
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}
