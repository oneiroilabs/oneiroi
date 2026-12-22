//! An analysis as Markdown.

use std::fmt::Write;

use crate::{
    record::Record,
    rules::{Analysis, Confidence, Evidence, Finding, Missing, Rule},
};

/// The findings with at least `min` µs at stake, what each was seen by and
/// what to try, and what could not be checked.
pub fn report(record: &Record, analysis: &Analysis, min: f64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}", record.name);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{}: {:.1} µs from the first wave to the last, busy {:.0}% of it",
        record.device,
        record.length,
        100.0 * record.busy / record.length.max(f64::MIN_POSITIVE)
    );
    if !record.clean {
        let _ = writeln!(
            out,
            "**The capture did not decode cleanly**, `oneiroi-rgp` says why: do not trust the numbers."
        );
    }
    let _ = writeln!(out);
    let shown: Vec<&Finding> = analysis
        .findings
        .iter()
        .filter(|finding| finding.at_stake >= min)
        .collect();
    if shown.is_empty() {
        let _ = writeln!(out, "No problem found with {min:.1} µs or more at stake.");
    } else {
        let _ = writeln!(
            out,
            "At stake is the most a fix could save. Findings overlap, so they don't add up. Times are of the capture, which slows down submits."
        );
        let _ = writeln!(out);
        let _ = writeln!(out, "| at stake µs | known | where | problem | try |");
        let _ = writeln!(out, "|---:|---|---|---|---|");
    }
    for finding in &shown {
        let _ = writeln!(
            out,
            "| {:.1} | {} | {} | {} | {} |",
            finding.at_stake,
            match finding.confidence {
                Confidence::Measured => "measured",
                Confidence::ByTime => "by time",
                Confidence::Estimated => "estimated",
            },
            place(record, finding),
            problem(record, &finding.evidence),
            advice(&finding.evidence),
        );
    }
    let hidden = analysis.findings.len() - shown.len();
    if hidden > 0 {
        let _ = writeln!(out);
        let _ = writeln!(out, "{hidden} more with less than {min:.1} µs at stake.");
    }
    let _ = writeln!(out);
    if analysis.unchecked.is_empty() {
        let _ = writeln!(out, "Every rule could check everything.");
    } else {
        let _ = writeln!(out, "Not checked:");
    }
    for unchecked in &analysis.unchecked {
        let _ = writeln!(
            out,
            "- {}: {}",
            title(unchecked.rule),
            why(&unchecked.missing)
        );
    }
    out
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
    }
}

fn pass_name(record: &Record, pass: Option<usize>) -> String {
    match pass {
        // A pipe in a label would end its cell.
        Some(pass) => record.passes[pass].path.join(" / ").replace('|', "\\|"),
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
        | Evidence::Hotspot { .. } => pass_name(record, finding.pass),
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
            "{gaps} gaps before {}, which was handed over late",
            pass_name(record, *after)
        ),
        Evidence::HeldBack { gaps, longest } => {
            format!("{gaps} gaps with the next work already there, the longest {longest:.1} µs")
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
