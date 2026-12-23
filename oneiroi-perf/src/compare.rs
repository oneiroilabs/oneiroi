//! Two runs side by side: which passes clearly changed, and what else is
//! different about those. That may be why, but it is not proof.

use serde::{Deserialize, Serialize};

use oneiroi_rgp::{counters::Unit, pipeline::Stage};

use crate::{
    record::Record,
    rules::Rule,
    run::Run,
    times::{Times, median},
};

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Too little to matter.
    Same = 0,
    Faster = 1,
    Slower = 2,
    /// Too few starts to tell a change from chance.
    Unknown = 3,
    /// The pass is only in one of the runs.
    Only = 4,
    /// Enough to matter, but less than what starts vary: it may have changed.
    Unsteady = 5,
}

/// Why the runs may not be comparable.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Doubt {
    Device = 0,
    Clocks = 1,
    Benchmark = 2,
    /// Times are of the captures, as one of the runs has no others.
    NoTimestamps = 3,
    /// The shader clocks of the captures differ.
    Speed = 4,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Beside {
    pub what: String,
    pub before: f64,
    pub after: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PassChange {
    /// `None` for the whole frame.
    pub label: Option<String>,
    /// Medians, in µs.
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub verdict: Verdict,
    /// What else changed, only looked for when the time did.
    pub beside: Vec<Beside>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub rule: Rule,
    /// The innermost label of the pass.
    pub pass: Option<String>,
    pub at_stake: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub doubts: Vec<Doubt>,
    /// The whole frame, then its passes in order.
    pub passes: Vec<PassChange>,
    /// Problems only one of the runs has.
    pub new: Vec<Problem>,
    pub gone: Vec<Problem>,
}

impl Comparison {
    /// What clearly got slower.
    pub fn slower(&self) -> impl Iterator<Item = &PassChange> {
        self.passes.iter().filter(|p| p.verdict == Verdict::Slower)
    }
}

/// The starts each run needs. If nothing changed, all of 4 are slower than
/// all of 4 others, or all faster, in 2 of 70 comparisons; with 5, in 2 of
/// 252.
const STARTS: usize = 4;
/// Changes below this share, or this many µs, are not worth reporting,
/// however steady the runs are.
const LEAST_SHARE: f64 = 0.02;
const LEAST_US: f64 = 0.5;
/// How far a percentage has to move to be listed, in points.
const POINTS: f64 = 3.0;
/// How much a count has to change to be listed.
const SHARE: f64 = 0.03;

/// Whether every start of one run is on the same side of every start of
/// the other. This asks nothing of how times are spread, and one slow
/// start can hide a change but never make one up.
pub fn verdict(before: &[f64], after: &[f64]) -> Verdict {
    let (Some(a), Some(b)) = (median(before.to_vec()), median(after.to_vec())) else {
        return Verdict::Only;
    };
    if before.len().min(after.len()) < STARTS {
        return Verdict::Unknown;
    }
    if (b - a).abs() < (a * LEAST_SHARE).max(LEAST_US) {
        return Verdict::Same;
    }
    match apart(before, after) {
        false => Verdict::Unsteady,
        true if b < a => Verdict::Faster,
        true => Verdict::Slower,
    }
}

/// Whether the ranges of `a` and `b` do not touch.
fn apart(a: &[f64], b: &[f64]) -> bool {
    let range = |values: &[f64]| {
        values
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), &v| {
                (low.min(v), high.max(v))
            })
    };
    let (a, b) = (range(a), range(b));
    a.1 < b.0 || b.1 < a.0
}

/// The untraced captures of a run, or all if every one is traced.
fn plain(run: &Run) -> Vec<&Record> {
    let untraced: Vec<&Record> = run.captures.iter().filter(|c| !c.instructions).collect();
    match untraced.is_empty() {
        true => run.captures.iter().collect(),
        false => untraced,
    }
}

pub fn compare(before: &Run, after: &Run) -> Comparison {
    let mut doubts = Vec::new();
    // Captures and timestamps call it by different names, and not every
    // benchmark says what it ran on.
    let captured = |run: &Run| run.captures.first().map(|c| c.device.clone());
    let timed = |run: &Run| run.times.first().map(|t| t.device.clone());
    let differ = |of: &dyn Fn(&Run) -> Option<String>| {
        let both = of(before).zip(of(after));
        both.is_some_and(|(a, b)| a != b && !a.is_empty() && !b.is_empty())
    };
    if differ(&captured) || differ(&timed) {
        doubts.push(Doubt::Device);
    }
    if before.clocks != after.clocks {
        doubts.push(Doubt::Clocks);
    }
    if before.benchmark != after.benchmark {
        doubts.push(Doubt::Benchmark);
    }
    // Times of a capture and timestamps don't compare: both or neither.
    let timed = !before.times.is_empty() && !after.times.is_empty();
    if !timed {
        doubts.push(Doubt::NoTimestamps);
        // The clocks of a capture are its own, whatever they are held at:
        // they only matter to times which are of captures.
        let speed = |run: &Run| median(run.captures.iter().map(|c| c.clock_mhz).collect());
        if let Some((a, b)) = speed(before).zip(speed(after))
            && (a - b).abs() > a * LEAST_SHARE
        {
            doubts.push(Doubt::Speed);
        }
    }
    let values = |run: &Run, label: Option<&str>| -> Vec<f64> {
        if timed {
            let of = |times: &Times| match label {
                Some(label) => times.length(label),
                None => times.whole(),
            };
            return run.times.iter().filter_map(of).collect();
        }
        let of = |record: &&Record| match label {
            Some(label) => {
                let pass = &record.passes[record.pass_named(label)?];
                Some(pass.end - pass.start)
            }
            None => Some(record.length),
        };
        plain(run).iter().filter_map(of).collect()
    };
    let mut labels: Vec<Option<String>> = vec![None];
    for run in [before, after] {
        let own: Vec<String> = match timed {
            true => run.labels().to_vec(),
            false => {
                let passes = plain(run).first().map_or(&[][..], |record| &record.passes);
                passes
                    .iter()
                    .filter_map(|p| p.path.last().cloned())
                    .collect()
            }
        };
        for label in own.into_iter().map(Some) {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    let passes = labels
        .into_iter()
        .map(|label| {
            let a = values(before, label.as_deref());
            let b = values(after, label.as_deref());
            let verdict = verdict(&a, &b);
            let beside = match (&label, verdict) {
                (Some(label), Verdict::Faster | Verdict::Slower) => beside(before, after, label),
                (None, Verdict::Faster | Verdict::Slower) => waits(before, after),
                _ => Vec::new(),
            };
            PassChange {
                label,
                before: median(a),
                after: median(b),
                verdict,
                beside,
            }
        })
        .collect();
    let (a, b) = (problems(before), problems(after));
    let without = |list: &[Problem], other: &[Problem]| -> Vec<Problem> {
        let known = |p: &Problem| other.iter().any(|o| (o.rule, &o.pass) == (p.rule, &p.pass));
        list.iter().filter(|p| !known(p)).cloned().collect()
    };
    Comparison {
        doubts,
        passes,
        new: without(&b, &a),
        gone: without(&a, &b),
    }
}

/// The problems most captures of a run agree on. Pipelines are left out:
/// one of a changed shader has another hash.
fn problems(run: &Run) -> Vec<Problem> {
    let agreed = run.summarize().findings.into_iter();
    agreed
        .filter(|found| 2 * found.seen > found.of && found.at_stake >= LEAST_US)
        .map(|found| Problem {
            rule: found.finding.evidence.rule(),
            pass: found.finding.pass.and_then(|pass| {
                run.captures[found.capture].passes[pass]
                    .path
                    .last()
                    .cloned()
            }),
            at_stake: found.at_stake,
        })
        .collect()
}

/// The passes of the frame the device waited longer or shorter before.
fn waits(before: &Run, after: &Run) -> Vec<Beside> {
    let wait = |label: &String| {
        let idle = |run: &Run| -> Vec<f64> {
            let idle = run.times.iter().filter_map(|t| t.idle_before(label));
            idle.collect()
        };
        let (a, b) = (idle(before), idle(after));
        matches!(verdict(&a, &b), Verdict::Faster | Verdict::Slower)
            .then_some(())
            .and(median(a).zip(median(b)))
            .map(|(before, after)| Beside {
                what: format!("µs idle before {label}"),
                before,
                after,
            })
    };
    after.labels().iter().filter_map(wait).collect()
}

/// What else changed about pass `label`: its waves, its counters, and what
/// its costliest pipeline uses.
fn beside(before: &Run, after: &Run, label: &str) -> Vec<Beside> {
    let mut out = Vec::new();
    // The pass of every capture, as far as it has it.
    let passes = |run: &'_ Run| -> Vec<(usize, usize)> {
        run.captures
            .iter()
            .enumerate()
            .filter(|(_, record)| {
                let all = run.captures.iter().all(|c| c.instructions);
                all || !record.instructions
            })
            .filter_map(|(at, record)| Some((at, record.pass_named(label)?)))
            .collect()
    };
    let (in_a, in_b) = (passes(before), passes(after));
    let mut compare = |what: String, a: Vec<f64>, b: Vec<f64>, least: &dyn Fn(f64) -> f64| {
        let Some((x, y)) = median(a.clone()).zip(median(b.clone())) else {
            return;
        };
        if apart(&a, &b) && (y - x).abs() >= least(x) {
            out.push(Beside {
                what,
                before: x,
                after: y,
            });
        }
    };
    let share = |before: f64| before * SHARE;
    let waves = |run: &Run, of: &[(usize, usize)]| -> Vec<f64> {
        of.iter()
            .map(|&(at, pass)| run.captures[at].passes[pass].waves as f64)
            .collect()
    };
    compare(
        "waves".into(),
        waves(before, &in_a),
        waves(after, &in_b),
        &share,
    );
    let few = |run: &Run, of: &[(usize, usize)]| -> Vec<f64> {
        of.iter()
            .map(|&(at, pass)| run.captures[at].passes[pass].few_time)
            .collect()
    };
    compare(
        "µs with a mostly empty GPU".into(),
        few(before, &in_a),
        few(after, &in_b),
        &|_| LEAST_US,
    );
    let waited = |run: &Run, of: &[(usize, usize)]| -> Vec<f64> {
        of.iter()
            .map(|&(at, pass)| {
                let barriers = run.captures[at].barriers.iter();
                barriers.filter(|b| b.pass == Some(pass)).count() as f64
            })
            .collect()
    };
    compare(
        "barriers".into(),
        waited(before, &in_a),
        waited(after, &in_b),
        &|_| 1.0,
    );
    let counters = in_a
        .first()
        .map_or(&[][..], |&(at, _)| &before.captures[at].counters);
    for counter in counters {
        let (unit, least): (&str, &dyn Fn(f64) -> f64) = match counter.unit {
            Some(Unit::Percent) => ("%", &|_| POINTS),
            Some(Unit::Bytes) => ("bytes", &share),
            // The parts percentages are made of say nothing new.
            Some(Unit::Cycles | Unit::Items) | None => continue,
        };
        let values = |run: &Run, of: &[(usize, usize)]| -> Vec<f64> {
            of.iter()
                .filter_map(|&(at, pass)| {
                    let record = &run.captures[at];
                    let own = record.counters.iter().position(|c| c == counter)?;
                    record.passes[pass].counts[own]
                })
                .collect()
        };
        compare(
            format!("{} ({unit})", counter.name),
            values(before, &in_a),
            values(after, &in_b),
            least,
        );
    }

    let stages = |run: &Run, of: &[(usize, usize)]| -> Vec<(Stage, u32)> {
        let Some(&(at, pass)) = of.first() else {
            return Vec::new();
        };
        let record = &run.captures[at];
        costliest(record, pass).map_or(Vec::new(), |pipeline| {
            let stages = record.pipelines[pipeline].stages.iter();
            stages
                .map(|stage| (stage.clone(), stage.occupancy(&record.limits)))
                .collect()
        })
    };
    let (a, b) = (stages(before, &in_a), stages(after, &in_b));
    for (a, most_a) in &a {
        let Some((b, most_b)) = b.iter().find(|(b, _)| b.name == a.name) else {
            continue;
        };
        let threads = |stage: &Stage| stage.threads.map_or(0, |[x, y, z]| x * y * z);
        for (what, before, after) in [
            ("VGPRs", a.vgprs, b.vgprs),
            ("waves that fit on a SIMD", *most_a, *most_b),
            ("scratch bytes per thread", a.scratch, b.scratch),
            ("LDS bytes per workgroup", a.lds, b.lds),
            ("threads per wave", a.wave_size, b.wave_size),
            ("threads per workgroup", threads(a), threads(b)),
        ] {
            if before != after {
                out.push(Beside {
                    what: format!("{} {what}", a.name),
                    before: before as f64,
                    after: after as f64,
                });
            }
        }
    }
    out
}

/// The pipeline which ran the longest in a pass.
fn costliest(record: &Record, pass: usize) -> Option<usize> {
    let mut lengths = vec![0.0; record.pipelines.len()];
    for event in record.events.iter().filter(|e| e.pass == Some(pass)) {
        if let Some(pipeline) = event.pipeline {
            lengths[pipeline] += event.length();
        }
    }
    let longest = (0..lengths.len()).max_by(|&a, &b| lengths[a].total_cmp(&lengths[b]))?;
    (lengths[longest] > 0.0).then_some(longest)
}
