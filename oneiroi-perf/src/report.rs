//! An analysis as Markdown.

use std::fmt::Write;

use crate::{
    check::{Checked, FRAME},
    compare::{Comparison, Doubt, Verdict},
    record::Record,
    rules::{Analysis, Confidence, Evidence, Finding, Missing, Rule, Unchecked, unexplained},
    run::{Basis, Clocks, Run, Summary},
    times::median,
};

/// The findings of one capture with at least `min` µs at stake, what each
/// was seen by and what to try, and what could not be checked.
pub fn report(record: &Record, analysis: &Analysis, min: f64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}", record.name);
    let _ = writeln!(out);
    capture_line(&mut out, record);
    let _ = writeln!(out);
    let rows = analysis.findings.iter().map(|finding| Row {
        at_stake: finding.at_stake,
        known: known(finding).to_string(),
        record,
        finding,
    });
    let note = "Times are of the capture, which slows down submits.";
    table(&mut out, rows.collect(), min, note);
    for unexplained in unexplained(record, analysis) {
        let pass = &record.passes[unexplained.pass];
        let _ = writeln!(
            out,
            "**Nothing found explains {}**: {:.1} µs, with {:.1} waves on each SIMD on average.",
            pass_name(record, Some(unexplained.pass)),
            pass.end - pass.start,
            unexplained.waves
        );
        let _ = writeln!(out);
    }
    not_checked(&mut out, &analysis.unchecked);
    out
}

/// The findings the captures of a run agree on, as [`report`] shows those
/// of one, after how long each pass took with and without the profiler.
pub fn run_report(run: &Run, summary: &Summary, min: f64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {} at {}", run.benchmark, run.commit);
    let _ = writeln!(out);
    for record in &run.captures {
        let _ = write!(out, "- {}: ", record.name);
        capture_line(&mut out, record);
    }
    if run.clocks == Clocks::Normal {
        let _ = writeln!(
            out,
            "- The clocks were not held stable: times vary with the load."
        );
    }
    let _ = writeln!(out);
    if run.times.is_empty() {
        let _ = writeln!(
            out,
            "No timestamps: times are of the captures, which slow down submits."
        );
    } else {
        let _ = writeln!(out, "| pass | µs | with the profiler µs |");
        let _ = writeln!(out, "|---|---:|---:|");
    }
    for label in run.labels() {
        let real = run.length(label).unwrap_or(0.0);
        let captured = run.captures.iter().filter_map(|record| {
            let pass = &record.passes[record.pass_named(label)?];
            Some(pass.end - pass.start)
        });
        let captured = median(captured.collect());
        let captured = captured.map_or(String::new(), |length| format!("{length:.1}"));
        let _ = writeln!(out, "| {} | {real:.1} | {captured} |", cell(label));
    }
    let _ = writeln!(out);
    let rows = summary.findings.iter().map(|agreed| Row {
        at_stake: agreed.at_stake,
        known: format!(
            "{} of {}, {}, {}",
            agreed.seen,
            agreed.of,
            known(&agreed.finding),
            match agreed.basis {
                Basis::Timestamps => "timestamps",
                Basis::Capture => "captures only",
            }
        ),
        record: &run.captures[agreed.capture],
        finding: &agreed.finding,
    });
    let note = "The numbers in a problem are of the capture in the middle, what is at stake is the median, brought to the length of the timestamps where they cover it.";
    table(&mut out, rows.collect(), min, note);
    not_checked(&mut out, &summary.unchecked);
    out
}

fn capture_line(out: &mut String, record: &Record) {
    let _ = writeln!(
        out,
        "{}: {:.1} µs from the first wave to the last, busy {:.0}% of it",
        record.device,
        record.length,
        100.0 * record.busy / record.length.max(f64::MIN_POSITIVE)
    );
    let barriers = &record.barriers;
    let compute = barriers.iter().filter(|b| b.waits.compute).count();
    let flushes = barriers.iter().filter(|b| b.caches.flushed).count();
    let _ = writeln!(
        out,
        "  {} barriers, {compute} wait for compute, {flushes} write back a cache; shaders at {:.0} MHz",
        barriers.len(),
        record.clock_mhz
    );
    if !record.clean {
        let _ = writeln!(
            out,
            "**The capture did not decode cleanly**, `oneiroi-rgp` says why: do not trust the numbers."
        );
    }
}

/// How long the passes of two runs took, which of them clearly changed,
/// and what else changed about those.
pub fn comparison(a: &Run, b: &Run, comparison: &Comparison) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}: {} against {}", b.benchmark, b.commit, a.commit);
    let _ = writeln!(out);
    for doubt in &comparison.doubts {
        let _ = writeln!(
            out,
            "**Not the same setup**: {}.",
            match doubt {
                Doubt::Device => "the runs are of different GPUs",
                Doubt::Clocks => "the clocks were held differently",
                Doubt::Speed => "the shaders ran at different clocks",
                Doubt::Benchmark => "the runs are of different cases",
                Doubt::NoTimestamps => {
                    "a run has no timestamps, so times are of the captures"
                }
            }
        );
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "| pass | before µs | after µs | change | |");
    let _ = writeln!(out, "|---|---:|---:|---:|---|");
    for pass in &comparison.passes {
        let time = |time: Option<f64>| time.map_or(String::new(), |time| format!("{time:.1}"));
        let change = match (pass.before, pass.after) {
            (Some(before), Some(after)) if before > 0.0 => {
                format!("{:+.1}%", 100.0 * (after / before - 1.0))
            }
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {change} | {} |",
            pass.label.as_deref().map_or(FRAME.into(), cell),
            time(pass.before),
            time(pass.after),
            match pass.verdict {
                Verdict::Same => "",
                Verdict::Faster => "**faster**",
                Verdict::Slower => "**slower**",
                Verdict::Unknown => "too few runs to say",
                Verdict::Only => "only in one",
                Verdict::Unsteady => "starts vary more",
            }
        );
    }
    let _ = writeln!(out);
    for pass in comparison.passes.iter().filter(|p| !p.beside.is_empty()) {
        let _ = writeln!(
            out,
            "What else changed in {}, which may be why:",
            pass.label.as_deref().unwrap_or("the frame")
        );
        for beside in &pass.beside {
            let _ = writeln!(
                out,
                "- {}: {} -> {}",
                beside.what,
                short(beside.before),
                short(beside.after)
            );
        }
        let _ = writeln!(out);
    }
    for (title, list) in [("New", &comparison.new), ("Gone", &comparison.gone)] {
        for problem in list {
            let _ = writeln!(
                out,
                "{title}: {}, {}, {:.1} µs at stake",
                self::title(problem.rule),
                problem.pass.as_deref().map_or("whole capture".into(), cell),
                problem.at_stake
            );
        }
    }
    out
}

/// What a check found out about one case.
pub fn checked(checked: &Checked) -> String {
    let mut out = String::new();
    match (&checked.before, &checked.changes) {
        (Some(before), Some(changes)) => {
            out += &comparison(before, &checked.after, changes);
        }
        _ => {
            let _ = writeln!(out, "# {}", checked.case);
            let _ = writeln!(out);
            let _ = writeln!(out, "Nothing to compare with: the base does not have it.");
            let _ = writeln!(out);
            for label in checked.after.labels() {
                let length = checked.after.length(label).unwrap_or(0.0);
                let _ = writeln!(out, "- {label}: {length:.1} µs");
            }
        }
    }
    if !checked.passing.is_empty() {
        let passes = checked.passing.join(", ");
        let _ = writeln!(
            out,
            "Slower only when first measured, not again: {passes}. That is chance."
        );
    }
    out
}

/// All cases of a check at a glance.
pub fn check(all: &[Checked]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# All cases");
    let _ = writeln!(out);
    let _ = writeln!(out, "| case | before µs | after µs | change | slower |");
    let _ = writeln!(out, "|---|---:|---:|---:|---|");
    for checked in all {
        let after = checked.after.whole();
        let before = checked.before.as_ref().and_then(Run::whole);
        let time = |time: Option<f64>| time.map_or(String::new(), |time| format!("{time:.1}"));
        let change = before.zip(after).map_or(String::new(), |(before, after)| {
            format!("{:+.1}%", 100.0 * (after / before - 1.0))
        });
        let slower: Vec<String> = checked
            .changes
            .iter()
            .flat_map(Comparison::slower)
            .map(|pass| pass.label.as_deref().map_or(FRAME.into(), cell))
            .collect();
        let _ = writeln!(
            out,
            "| {} | {} | {} | {change} | {} |",
            cell(&checked.case),
            time(before),
            time(after),
            slower.join(", ")
        );
    }
    let _ = writeln!(out);
    let slower = all.iter().filter(|checked| checked.slower()).count();
    let _ = match slower {
        0 => writeln!(out, "Nothing got slower."),
        _ => writeln!(out, "{slower} of {} cases got slower.", all.len()),
    };
    let unsteady = |checked: &&Checked| {
        let mut passes = checked.changes.iter().flat_map(|changes| &changes.passes);
        passes.any(|p| p.label.is_none() && p.verdict == Verdict::Unsteady && p.after > p.before)
    };
    for checked in all.iter().filter(unsteady) {
        let _ = writeln!(
            out,
            "**{} may be slower**, but its starts vary more than that. Measure it again while nothing else runs.",
            cell(&checked.case)
        );
    }
    if all.iter().any(|c| c.after.clocks == Clocks::Normal) {
        let _ = writeln!(
            out,
            "The clocks were not held stable: times vary with the load."
        );
    }
    out
}

fn count(number: u32, what: &str) -> String {
    match number {
        1 => format!("1 {what}"),
        _ => format!("{number} {what}s"),
    }
}

/// A number with a decimal where it needs one.
fn short(number: f64) -> String {
    match number.fract().abs() < 0.05 || number.abs() >= 1000.0 {
        true => format!("{number:.0}"),
        false => format!("{number:.1}"),
    }
}

fn known(finding: &Finding) -> &'static str {
    match finding.confidence {
        Confidence::Measured => "measured",
        Confidence::ByTime => "by time",
        Confidence::Estimated => "estimated",
    }
}

struct Row<'a> {
    at_stake: f64,
    known: String,
    record: &'a Record,
    finding: &'a Finding,
}

fn table(out: &mut String, mut rows: Vec<Row>, min: f64, note: &str) {
    let all = rows.len();
    rows.retain(|row| row.at_stake >= min);
    if rows.is_empty() {
        let _ = writeln!(out, "No problem found with {min:.1} µs or more at stake.");
    } else {
        let _ = writeln!(
            out,
            "At stake is the most a fix could save. Findings overlap, so they don't add up. {note}"
        );
        let _ = writeln!(out);
        let _ = writeln!(out, "| at stake µs | known | where | problem | try |");
        let _ = writeln!(out, "|---:|---|---|---|---|");
    }
    for row in &rows {
        let _ = writeln!(
            out,
            "| {:.1} | {} | {} | {} | {} |",
            row.at_stake,
            row.known,
            place(row.record, row.finding),
            problem(row.record, &row.finding.evidence),
            advice(&row.finding.evidence),
        );
    }
    let hidden = all - rows.len();
    if hidden > 0 {
        let _ = writeln!(out);
        let _ = writeln!(out, "{hidden} more with less than {min:.1} µs at stake.");
    }
    let _ = writeln!(out);
}

fn not_checked(out: &mut String, unchecked: &[Unchecked]) {
    if unchecked.is_empty() {
        let _ = writeln!(out, "Every rule could check everything.");
    } else {
        let _ = writeln!(out, "Not checked:");
    }
    for unchecked in unchecked {
        let _ = writeln!(
            out,
            "- {}: {}",
            title(unchecked.rule),
            why(&unchecked.missing)
        );
    }
}

/// A label in a table: a pipe would end its cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

pub fn title(rule: Rule) -> &'static str {
    match rule {
        Rule::Starved => "GPU without work",
        Rule::HeldBack => "waiting for barriers",
        Rule::Spill => "spilled registers",
        Rule::Occupancy => "limited occupancy",
        Rule::EmptyLanes => "empty lanes",
        Rule::Memory => "bound by memory",
        Rule::LdsConflicts => "LDS bank conflicts",
        Rule::Hotspot => "hot instruction",
        Rule::FewWaves => "mostly empty GPU",
        Rule::Uneven => "uneven shader engines",
        Rule::CostlyBarriers => "costly barriers",
    }
}

fn pass_name(record: &Record, pass: Option<usize>) -> String {
    match pass {
        Some(pass) => cell(&record.passes[pass].path.join(" / ")),
        None => "outside of any pass".into(),
    }
}

fn place(record: &Record, finding: &Finding) -> String {
    let mut place = match finding.evidence {
        Evidence::HeldBack { .. } => "whole capture".to_string(),
        Evidence::Starved { .. } => format!("after {}", pass_name(record, finding.pass)),
        Evidence::Spill { .. }
        | Evidence::Occupancy { .. }
        | Evidence::EmptyLanes { .. }
        | Evidence::Memory { .. }
        | Evidence::LdsConflicts { .. }
        | Evidence::Hotspot { .. }
        | Evidence::FewWaves { .. }
        | Evidence::Uneven { .. }
        | Evidence::CostlyBarriers { .. } => pass_name(record, finding.pass),
    };
    if let Some(pipeline) = finding.pipeline {
        let _ = write!(place, ", pipeline {:016x}", record.pipelines[pipeline].hash);
    }
    if finding.events > 1 {
        let _ = write!(place, ", {} events", finding.events);
    }
    place
}

fn problem(record: &Record, evidence: &Evidence) -> String {
    let title = title(evidence.rule());
    let detail = match evidence {
        Evidence::Starved { gaps, after } => format!(
            "{} before {}, which was handed over late",
            count(*gaps, "gap"),
            pass_name(record, *after)
        ),
        Evidence::HeldBack { gaps, longest } => {
            let gaps = count(*gaps, "gap");
            format!("{gaps} between dependent work, the longest {longest:.1} µs")
        }
        Evidence::Spill {
            stage,
            bytes,
            vgprs,
        } => format!("{stage} spills {bytes} bytes per thread, with {vgprs} VGPRs"),
        Evidence::Occupancy {
            waves,
            most,
            vgprs,
            needed,
        } => match needed {
            Some(needed) => format!(
                "{waves:.1} waves per SIMD of the {most} that fit, with {vgprs} VGPRs; one more fits with {needed}"
            ),
            None => format!("{waves:.1} waves per SIMD of the {most} that fit in LDS"),
        },
        Evidence::EmptyLanes { threads, wave_size } => {
            format!("workgroups of {threads} threads in waves of {wave_size}")
        }
        Evidence::Memory { busy, stalled } => {
            format!("memory unit busy {busy:.0}%, stalled {stalled:.0}%")
        }
        Evidence::LdsConflicts { percent } => format!("{percent:.0}% of the time"),
        Evidence::Hotspot {
            stage,
            offset,
            kind,
            share,
            traced_waves,
        } => format!(
            "{:.0}% of the clocks of {traced_waves} traced waves on one `{kind}` at {stage} {offset:#x}",
            100.0 * share
        ),
        Evidence::FewWaves { time, waves, simds } => {
            format!("{time:.1} µs with {waves:.1} waves on {simds} SIMDs on average")
        }
        Evidence::Uneven { apart, engines } => {
            format!("{engines} engines are done {apart:.1} µs apart")
        }
        Evidence::CostlyBarriers { driver, rewriting } => {
            format!("{driver} added by the driver, {rewriting} rewrite an image")
        }
    };
    format!("**{title}**: {detail}")
}

/// What to try, with the guideline of AMD's RDNA Performance Guide where
/// it has one.
fn advice(evidence: &Evidence) -> &'static str {
    match evidence {
        Evidence::Starved { .. } => {
            "record both sides into one submit (RDNA guide: batch submissions); check with timestamps, captures stretch submits"
        }
        Evidence::HeldBack { .. } => {
            "fewer dependent dispatches, or put independent ones next to each other (RDNA guide: keep barriers few)"
        }
        Evidence::Spill { .. } => "smaller or no local arrays, fewer values alive at once",
        Evidence::Occupancy {
            needed: Some(_), ..
        } => "fewer values alive at once, 16 bit types (RDNA guide: FP16 can reduce VGPRs)",
        Evidence::Occupancy { needed: None, .. } => "less workgroup memory",
        Evidence::EmptyLanes { .. } => {
            "a multiple of the wave size (RDNA guide: workgroups of a multiple of 64)"
        }
        Evidence::Memory { .. } => {
            "recompute instead of storing, pack what is stored, keep reads close to each other"
        }
        Evidence::LdsConflicts { .. } => {
            "lay out workgroup memory so threads read different banks (RDNA guide: structs of arrays, padding)"
        }
        Evidence::Hotspot { .. } => {
            "`oneiroi-rgp --hotspots` lists the code around it; a `wait` waits for the memory or export before it"
        }
        Evidence::FewWaves { .. } => {
            "more work per dispatch, or let independent work overlap instead of waiting for the last waves (RDNA guide: keep barriers few)"
        }
        Evidence::Uneven { .. } => "more, smaller pieces of work of about the same cost each",
        Evidence::CostlyBarriers { .. } => {
            "keep images in one layout, and use them as storage and as targets apart (RDNA guide: compression)"
        }
    }
}

fn why(missing: &Missing) -> String {
    match missing {
        Missing::Counters => "the capture has no counters (`--rgp-counter-collection`)".into(),
        Missing::Counter(name) => format!("the capture has no counter named like \"{name}\""),
        Missing::Instructions => {
            "the capture traced no instructions (`--rgp-instruction-tracing`)".into()
        }
        Missing::ShortPasses(count) => {
            format!("{count} passes are too short for the samples of the counters")
        }
        Missing::FewTraced(count) => format!("too few waves of {count} events were traced"),
        Missing::Pipelines(count) => {
            format!("the capture lacks the pipelines of {count} events, such as clears")
        }
        Missing::Draws(count) => format!("{count} draws, whose stages share the SIMDs"),
    }
}
