//! Tables of a capture, as Markdown.

use std::fmt::Write;

use crate::capture::Capture;

/// One debug label, with everything recorded under it.
pub struct Region {
    pub path: Vec<String>,
    /// The first wave's start and the last wave's end of all its events.
    pub span: (f64, f64),
    pub events: u32,
    /// Its events' durations, summed.
    pub event_time: f64,
    pub waves: u64,
}

/// The labels of the capture and their sub-labels, in the order they were
/// first used. Events outside any label are left out.
pub fn regions(capture: &Capture) -> Vec<Region> {
    let mut out: Vec<Region> = Vec::new();
    for event in &capture.events {
        let Some(span) = event.span else { continue };
        let path = &capture.labels[event.label];
        for depth in 1..=path.len() {
            let prefix = &path[..depth];
            match out.iter_mut().find(|r| r.path == prefix) {
                Some(region) => {
                    region.span = (region.span.0.min(span.0), region.span.1.max(span.1));
                    region.events += 1;
                    region.event_time += event.duration();
                    region.waves += event.waves;
                }
                None => out.push(Region {
                    path: prefix.to_vec(),
                    span,
                    events: 1,
                    event_time: event.duration(),
                    waves: event.waves,
                }),
            }
        }
    }
    out
}

pub fn summary(capture: &Capture, name: &str) -> String {
    let mut out = String::new();
    let busy: f64 = capture.busy.iter().map(|(s, e)| e - s).sum();
    let span = capture.busy.last().map_or(0.0, |b| b.1);
    let _ = writeln!(
        out,
        "{name}: {}, {} shader engines, {} events",
        capture.device,
        capture.shader_engines,
        capture.events.len()
    );
    let _ = writeln!(
        out,
        "first wave to last: {span:.1} µs, GPU busy {busy:.1} µs ({:.0}%)",
        100.0 * busy / span.max(f64::MIN_POSITIVE)
    );
    let c = &capture.checks;
    if c.clean() {
        let _ = writeln!(out, "checks: clean");
    } else {
        let _ = writeln!(out, "checks: {c:?}");
    }
    if c.waves_running_at_end + c.waves_before_first_event > 0 {
        let _ = writeln!(
            out,
            "(trace edges: {} waves from before the first event, {} still running at the end)",
            c.waves_before_first_event, c.waves_running_at_end
        );
    }
    out
}

pub fn region_table(capture: &Capture) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "| region | start µs | span µs | events | sum of events µs | waves |"
    );
    let _ = writeln!(out, "|---|---:|---:|---:|---:|---:|");
    for r in regions(capture) {
        let name = format!(
            "{}{}",
            "· ".repeat(r.path.len() - 1),
            r.path.last().unwrap()
        );
        let _ = writeln!(
            out,
            "| {name} | {:.1} | {:.1} | {} | {:.1} | {} |",
            r.span.0,
            r.span.1 - r.span.0,
            r.events,
            r.event_time,
            r.waves
        );
    }
    out
}

/// Every event with waves (or all with `all`) whose label or API name
/// contains `filter`.
pub fn event_table(capture: &Capture, filter: &str, all: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "| # | start µs | duration µs | api | label | dispatches | waves |"
    );
    let _ = writeln!(out, "|---:|---:|---:|---|---|---:|---:|");
    for (index, event) in capture.events.iter().enumerate() {
        let label = capture.labels[event.label].join(" / ");
        if !(label.contains(filter) || event.api.contains(filter)) || (!all && event.waves == 0) {
            continue;
        }
        let (start, duration) = match event.span {
            Some((s, e)) => (format!("{s:.1}"), format!("{:.1}", e - s)),
            None => ("".into(), "".into()),
        };
        let mark = if event.approximate { "~" } else { "" };
        let pipeline = event.pipeline.map_or(String::new(), |p| {
            let stages = &capture.pipelines[p].stages;
            let described: Vec<String> =
                stages.iter().map(|s| s.describe(&capture.limits)).collect();
            described.join(", ")
        });
        let _ = writeln!(
            out,
            "| {index} | {start} | {mark}{duration} | {} | {label} | {} | {} | {pipeline} |",
            event.api, event.dispatches, event.waves
        );
    }
    out
}

/// The regions of two captures side by side: their spans and how much `b`
/// gained or lost against `a`.
pub fn compare_table(a: &Capture, b: &Capture) -> String {
    let (a, b) = (regions(a), regions(b));
    let mut out = String::new();
    let _ = writeln!(out, "| region | a µs | b µs | b − a µs | b / a |");
    let _ = writeln!(out, "|---|---:|---:|---:|---:|");
    let mut paths: Vec<&Vec<String>> = a.iter().map(|r| &r.path).collect();
    for r in &b {
        if !paths.contains(&&r.path) {
            paths.push(&r.path);
        }
    }
    let span = |list: &[Region], path: &Vec<String>| {
        list.iter()
            .find(|r| &r.path == path)
            .map(|r| r.span.1 - r.span.0)
    };
    for path in paths {
        let name = format!("{}{}", "· ".repeat(path.len() - 1), path.last().unwrap());
        let cell = |v: Option<f64>| v.map_or("".into(), |v| format!("{v:.1}"));
        let (x, y) = (span(&a, path), span(&b, path));
        let (delta, ratio) = match (x, y) {
            (Some(x), Some(y)) => (format!("{:+.1}", y - x), format!("{:.2}", y / x)),
            _ => ("".into(), "".into()),
        };
        let _ = writeln!(
            out,
            "| {name} | {} | {} | {delta} | {ratio} |",
            cell(x),
            cell(y)
        );
    }
    out
}

/// The instructions each traced event waited on most, `top` per event.
pub fn instruction_table(capture: &Capture, filter: &str, top: usize) -> String {
    let mut out = String::new();
    let mut texts: Vec<Option<std::collections::HashMap<u64, String>>> =
        vec![None; capture.pipelines.len()];
    for (index, event) in capture.events.iter().enumerate() {
        let label = capture.labels[event.label].join(" / ");
        if event.instructions.is_empty() || !(label.contains(filter) || event.api.contains(filter))
        {
            continue;
        }
        let total: u64 = event.instructions.iter().map(|i| i.cycles).sum();
        let _ = writeln!(
            out,
            "#{index} {} {label}: {} traced waves, {total} clocks",
            event.api, event.traced_waves
        );
        if let Some(pipeline) = event.pipeline.map(|p| &capture.pipelines[p]) {
            let _ = writeln!(
                out,
                "by kind: {}",
                kind_shares(&pipeline.text, &event.instructions, total)
            );
        }
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "| stage | offset | hits | clocks | share | clocks/hit | instruction |"
        );
        let _ = writeln!(out, "|---|---:|---:|---:|---:|---:|---|");
        let text = event
            .pipeline
            .map(|p| &*texts[p].get_or_insert_with(|| capture.pipelines[p].disassemble()));
        for i in event.instructions.iter().take(top) {
            let asm = text
                .and_then(|t| t.get(&i.offset))
                .map_or("", String::as_str);
            let _ = writeln!(
                out,
                "| {} | {:#06x} | {} | {} | {:.1}% | {:.1} | `{asm}` |",
                i.stage,
                i.offset,
                i.hits,
                i.cycles,
                100.0 * i.cycles as f64 / total.max(1) as f64,
                i.cycles as f64 / i.hits.max(1) as f64,
            );
        }
        let _ = writeln!(out);
    }
    out
}

/// How the clocks of `instructions` split by kind of instruction, most
/// first, such as "wait 41%, valu 22%".
fn kind_shares(code: &[u8], instructions: &[crate::capture::Instruction], total: u64) -> String {
    use crate::isa::{self, Class};
    let mut kinds: Vec<(&str, u64)> = Vec::new();
    for i in instructions {
        let at = &code[i.offset as usize..];
        let class = isa::length(at).map(|length| isa::class(at, i.offset, length));
        let kind = match class {
            Some(Class::Wait) => "wait",
            Some(Class::Valu) => "valu",
            Some(Class::Salu) => "salu",
            Some(Class::Smem) => "smem",
            Some(Class::Vmem) => "vmem",
            Some(Class::Lds) => "lds",
            Some(Class::Branch { .. }) => "branch",
            Some(Class::Immediate) => "other",
            Some(Class::Silent | Class::Indirect) | None => "?",
        };
        match kinds.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, cycles)) => *cycles += i.cycles,
            None => kinds.push((kind, i.cycles)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1));
    let parts: Vec<String> = kinds
        .iter()
        .map(|(kind, cycles)| {
            format!(
                "{kind} {:.0}%",
                100.0 * *cycles as f64 / total.max(1) as f64
            )
        })
        .collect();
    parts.join(", ")
}
