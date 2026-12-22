//! The rules: each looks for one kind of problem in a record.
//!
//! A finding says how much time is at stake: the most a fix could save,
//! not what it will. Findings about the same pass overlap, so their times
//! do not add up. A rule which lacks what it needs says so instead of
//! finding nothing.

use oneiroi_rgp::{counters::Unit, marker::Reason, pipeline::Stage};
use serde::{Deserialize, Serialize};

use crate::record::{Event, Record};

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Rule {
    /// The GPU had nothing to do: the CPU, or the time between submits.
    Starved = 0,
    /// The GPU held back work it had: a barrier or a cache flush.
    HeldBack = 1,
    /// Registers are spilled to memory.
    Spill = 2,
    /// Registers or LDS keep more waves from running at once.
    Occupancy = 3,
    /// Workgroups which do not fill their waves.
    EmptyLanes = 4,
    /// The memory unit is what a pass waits for.
    Memory = 5,
    /// Threads read the same bank of the LDS at once.
    LdsConflicts = 6,
    /// One instruction takes much of the time.
    Hotspot = 7,
    /// Waves run, but so few that most of the GPU does nothing.
    FewWaves = 8,
    /// One shader engine works longer than the others.
    Uneven = 9,
    /// Barriers the driver added, or which rewrite an image.
    CostlyBarriers = 10,
}

impl Rule {
    pub const ALL: [Rule; 11] = [
        Rule::Starved,
        Rule::HeldBack,
        Rule::Spill,
        Rule::Occupancy,
        Rule::EmptyLanes,
        Rule::Memory,
        Rule::LdsConflicts,
        Rule::Hotspot,
        Rule::FewWaves,
        Rule::Uneven,
        Rule::CostlyBarriers,
    ];
}

/// How well the time at stake is known.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confidence {
    /// Read off the capture.
    Measured = 0,
    /// Of a draw, whose waves are told apart by time alone.
    ByTime = 1,
    /// Follows from a model of the hardware.
    Estimated = 2,
}

/// What a rule saw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Evidence {
    Starved {
        gaps: u32,
        /// The pass the GPU waited for.
        after: Option<usize>,
    },
    HeldBack {
        gaps: u32,
        /// The longest of them, in µs.
        longest: f64,
    },
    Spill {
        stage: String,
        /// Bytes per thread.
        bytes: u32,
        vgprs: u32,
    },
    Occupancy {
        /// The waves which ran on a SIMD on average, and the most that fit.
        waves: f64,
        most: u32,
        /// The registers used now, and the most with which another wave
        /// fits. `None` when LDS is the limit.
        vgprs: u32,
        needed: Option<u32>,
    },
    EmptyLanes {
        threads: u32,
        wave_size: u32,
    },
    Memory {
        /// Percent of the time. Being stalled is a part of being busy.
        busy: f64,
        stalled: f64,
    },
    LdsConflicts {
        percent: f64,
    },
    Hotspot {
        stage: String,
        offset: u64,
        kind: String,
        /// Of the clocks of the traced waves, 0 to 1.
        share: f64,
        traced_waves: u32,
    },
    FewWaves {
        /// For how long, in µs, and how many waves ran then on average.
        time: f64,
        waves: f64,
        simds: u32,
    },
    Uneven {
        /// From the first shader engine being done to the last, in µs.
        apart: f64,
        engines: u32,
    },
    CostlyBarriers {
        /// Added by the driver.
        driver: u32,
        /// With a layout transition which rewrites the image.
        rewriting: u32,
    },
}

impl Evidence {
    pub fn rule(&self) -> Rule {
        match self {
            Evidence::Starved { .. } => Rule::Starved,
            Evidence::HeldBack { .. } => Rule::HeldBack,
            Evidence::Spill { .. } => Rule::Spill,
            Evidence::Occupancy { .. } => Rule::Occupancy,
            Evidence::EmptyLanes { .. } => Rule::EmptyLanes,
            Evidence::Memory { .. } => Rule::Memory,
            Evidence::LdsConflicts { .. } => Rule::LdsConflicts,
            Evidence::Hotspot { .. } => Rule::Hotspot,
            Evidence::FewWaves { .. } => Rule::FewWaves,
            Evidence::Uneven { .. } => Rule::Uneven,
            Evidence::CostlyBarriers { .. } => Rule::CostlyBarriers,
        }
    }

    /// Whether both are of one problem, given the same pass and pipeline.
    fn is_like(&self, other: &Evidence) -> bool {
        match (self, other) {
            (Evidence::Starved { after: a, .. }, Evidence::Starved { after: b, .. }) => a == b,
            (Evidence::Spill { stage: a, .. }, Evidence::Spill { stage: b, .. })
            | (Evidence::Hotspot { stage: a, .. }, Evidence::Hotspot { stage: b, .. }) => a == b,
            _ => self.rule() == other.rule(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub evidence: Evidence,
    /// Index into [`Record::passes`].
    pub pass: Option<usize>,
    /// Index into [`Record::pipelines`].
    pub pipeline: Option<usize>,
    /// The events it was seen in.
    pub events: u32,
    /// The most a fix could save, in µs.
    pub at_stake: f64,
    pub confidence: Confidence,
}

/// Why a rule could not look at everything.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Missing {
    /// The capture was taken without hardware counters.
    Counters,
    /// It has counters, but not this one.
    Counter(String),
    /// The capture was taken without instruction tracing.
    Instructions,
    /// These passes are too short for the counters, which are sampled.
    ShortPasses(u32),
    /// Too few waves of these events were followed.
    FewTraced(u32),
    /// These events run a pipeline the capture does not have.
    Pipelines(u32),
    /// The rule can't tell the stages of these draws apart.
    Draws(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unchecked {
    pub rule: Rule,
    pub missing: Missing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    /// The most at stake first.
    pub findings: Vec<Finding>,
    pub unchecked: Vec<Unchecked>,
}

/// Percent of the time the memory unit is busy from which a pass counts as
/// bound by it. On an RX 7800 XT, Lod Look (whose cost was its traffic)
/// had 82, the draw of the same frame (bound by its triangles) 47.
const MEMORY_BUSY: f64 = 75.0;
/// The same for being stalled: there, Lod Sort had 74, others up to 3.
const MEMORY_STALLED: f64 = 25.0;
/// Percent of LDS bank conflicts worth a look.
const LDS_CONFLICTS: f64 = 10.0;
/// The samples of the counters a pass needs for its values to be its own.
const SAMPLES: f64 = 4.0;
/// How much of the most waves have to run on average for that most to be
/// what holds an event back. Ramping up and running out lower the average.
const FULL: f64 = 0.6;
/// The share of clocks one instruction has to take.
const HOT: f64 = 0.15;
/// The waves which have to be followed for a share to mean something.
const TRACED: u32 = 16;
/// The share of an event one engine has to work on alone.
const UNEVEN: f64 = 0.1;
/// The waves an event needs per engine to be spread evenly at all.
const SPREAD: u64 = 32;

pub fn analyze(record: &Record) -> Analysis {
    let mut out = Analysis::default();
    waiting(record, &mut out);
    pipelines(record, &mut out);
    counters(record, &mut out);
    hotspots(record, &mut out);
    spread(record, &mut out);
    barriers(record, &mut out);
    out.merge();
    out
}

impl Analysis {
    /// Sorts the findings by what is at stake, those of the same thing in
    /// the same pass as one: a pass often runs a pipeline many times. The
    /// evidence of the event with the most at stake stands for all.
    fn merge(&mut self) {
        let by_stake = |a: &Finding, b: &Finding| b.at_stake.total_cmp(&a.at_stake);
        self.findings.sort_by(by_stake);
        let mut merged: Vec<Finding> = Vec::new();
        for finding in self.findings.drain(..) {
            let same = merged.iter_mut().find(|known| {
                known.pass == finding.pass
                    && known.pipeline == finding.pipeline
                    && known.evidence.is_like(&finding.evidence)
            });
            match same {
                Some(known) => {
                    known.events += finding.events;
                    known.at_stake += finding.at_stake;
                }
                None => merged.push(finding),
            }
        }
        merged.sort_by(by_stake);
        self.findings = merged;
    }

    fn miss(&mut self, rule: Rule, missing: Missing) {
        self.unchecked.push(Unchecked { rule, missing });
    }

    fn miss_some(&mut self, rule: Rule, count: u32, missing: fn(u32) -> Missing) {
        if count > 0 {
            self.miss(rule, missing(count));
        }
    }
}

/// The times no wave ran. Starving is told apart by what came next, as
/// that is where to look for the submit. Waiting for barriers is one
/// finding: wgpu puts one between any two dispatches which write, so
/// single ones are no news.
fn waiting(record: &Record, out: &mut Analysis) {
    let mut starved: Vec<(Option<usize>, Finding)> = Vec::new();
    let mut held = (0u32, 0.0f64, 0.0f64);
    for gap in &record.gaps {
        let length = gap.end - gap.start;
        // Without an event after it, nothing says what it waited for.
        let Some(is_starved) = gap.starved else {
            continue;
        };
        if !is_starved {
            held = (held.0 + 1, held.1 + length, held.2.max(length));
            continue;
        }
        let pass = |event: Option<usize>| event.and_then(|event| record.events[event].pass);
        let after = pass(gap.after);
        match starved.iter_mut().find(|(known, _)| *known == after) {
            Some((_, finding)) => {
                finding.at_stake += length;
                if let Evidence::Starved { gaps, .. } = &mut finding.evidence {
                    *gaps += 1;
                }
            }
            None => starved.push((
                after,
                Finding {
                    evidence: Evidence::Starved { gaps: 1, after },
                    pass: pass(gap.before),
                    pipeline: None,
                    events: 0,
                    at_stake: length,
                    confidence: Confidence::Measured,
                },
            )),
        }
    }
    out.findings
        .extend(starved.into_iter().map(|(_, finding)| finding));
    let (gaps, total, longest) = held;
    if gaps > 0 {
        out.findings.push(Finding {
            evidence: Evidence::HeldBack { gaps, longest },
            pass: None,
            pipeline: None,
            events: 0,
            at_stake: total,
            confidence: Confidence::Measured,
        });
    }
}

/// Whether an event is long enough to say that it was not checked.
fn matters(record: &Record, event: &Event) -> bool {
    event.length() >= 0.01 * record.length
}

/// A pass no finding explains.
#[derive(Clone, Debug, PartialEq)]
pub struct Unexplained {
    pub pass: usize,
    /// How many waves ran on each SIMD on average.
    pub waves: f64,
}

/// The passes with at least a tenth of the capture's time of which the
/// findings have less than a tenth at stake, longest first.
pub fn unexplained(record: &Record, analysis: &Analysis) -> Vec<Unexplained> {
    let length = |pass: usize| record.passes[pass].end - record.passes[pass].start;
    let mut out: Vec<Unexplained> = (0..record.passes.len())
        .filter(|&pass| record.is_innermost(pass))
        .filter(|&pass| length(pass) >= 0.1 * record.length)
        .filter(|&pass| {
            let mut findings = analysis.findings.iter();
            !findings.any(|f| f.pass == Some(pass) && f.at_stake >= 0.1 * length(pass))
        })
        .map(|pass| {
            let events = record.events.iter().filter(|e| e.pass == Some(pass));
            let wave_time: f64 = events.map(|event| event.wave_time).sum();
            Unexplained {
                pass,
                waves: wave_time / (length(pass) * record.simds() as f64),
            }
        })
        .collect();
    out.sort_by(|a, b| length(b.pass).total_cmp(&length(a.pass)));
    out
}

/// What the pipelines of events use of the hardware.
fn pipelines(record: &Record, out: &mut Analysis) {
    let (mut unknown, mut draws) = (0, 0);
    for event in &record.events {
        let Some(pipeline) = event.pipeline else {
            unknown += matters(record, event) as u32;
            continue;
        };
        let length = event.length();
        let finding = |evidence, at_stake, confidence| Finding {
            evidence,
            pass: event.pass,
            pipeline: Some(pipeline),
            events: 1,
            at_stake,
            confidence,
        };
        let stages = &record.pipelines[pipeline].stages;
        for stage in stages.iter().filter(|stage| stage.scratch > 0) {
            // What the spilling costs is not known: at most all of it.
            out.findings.push(finding(
                Evidence::Spill {
                    stage: stage.name.clone(),
                    bytes: stage.scratch,
                    vgprs: stage.vgprs,
                },
                length,
                Confidence::Estimated,
            ));
        }
        // A draw's stages share the SIMDs: its waves can't be compared
        // with the most of any one of them.
        let [stage] = stages.as_slice() else {
            draws += 1;
            continue;
        };
        if let Some([x, y, z]) = stage.threads {
            let threads = x * y * z;
            let lanes = threads.next_multiple_of(stage.wave_size);
            if threads > 0 && threads < lanes {
                let empty = 1.0 - threads as f64 / lanes as f64;
                out.findings.push(finding(
                    Evidence::EmptyLanes {
                        threads,
                        wave_size: stage.wave_size,
                    },
                    length * empty,
                    Confidence::Estimated,
                ));
            }
        }
        let most = stage.occupancy(&record.limits);
        let waves = event.wave_time / (length * record.simds() as f64);
        if most < record.limits.waves_per_simd && waves >= FULL * most as f64 {
            out.findings.push(finding(
                Evidence::Occupancy {
                    waves,
                    most,
                    vgprs: stage.vgprs,
                    needed: vgprs_for_more(stage, record),
                },
                // With one more wave on each SIMD and nothing else in the
                // way, the same waves take most / (most + 1) of the time.
                length / (most + 1) as f64,
                Confidence::Estimated,
            ));
        }
    }
    for rule in [Rule::Spill, Rule::Occupancy, Rule::EmptyLanes] {
        out.miss_some(rule, unknown, Missing::Pipelines);
    }
    out.miss_some(Rule::Occupancy, draws, Missing::Draws);
}

/// The most registers with which one more wave of `stage` fits on a SIMD,
/// or `None` if saving registers does not help.
fn vgprs_for_more(stage: &Stage, record: &Record) -> Option<u32> {
    let now = stage.occupancy(&record.limits);
    let mut less = stage.clone();
    (1..stage.vgprs).rev().find(|&vgprs| {
        less.vgprs = vgprs;
        less.occupancy(&record.limits) > now
    })
}

/// What RGP's hardware counters say about each innermost pass.
fn counters(record: &Record, out: &mut Analysis) {
    if record.counters.is_empty() {
        out.miss(Rule::Memory, Missing::Counters);
        out.miss(Rule::LdsConflicts, Missing::Counters);
        return;
    }
    let mut find = |rule, name: &str| {
        let found = percentage(record, name);
        if found.is_none() {
            out.miss(rule, Missing::Counter(name.to_string()));
        }
        found
    };
    let busy = find(Rule::Memory, "memory unit busy");
    let stalled = find(Rule::Memory, "memory unit stalled");
    let conflicts = find(Rule::LdsConflicts, "LDS bank conflict");
    let mut short = 0;
    for (index, pass) in record.passes.iter().enumerate() {
        if !record.is_innermost(index) {
            continue;
        }
        let length = pass.end - pass.start;
        if length < SAMPLES * record.sample {
            short += 1;
            continue;
        }
        let value = |counter: Option<usize>| counter.and_then(|c| pass.counts[c]).unwrap_or(0.0);
        let finding = |evidence, percent: f64| Finding {
            evidence,
            pass: Some(index),
            pipeline: None,
            events: 0,
            at_stake: length * (percent / 100.0).min(1.0),
            confidence: Confidence::Estimated,
        };
        let (busy, stalled) = (value(busy), value(stalled));
        if busy >= MEMORY_BUSY || stalled >= MEMORY_STALLED {
            out.findings.push(finding(
                Evidence::Memory { busy, stalled },
                busy.max(stalled),
            ));
        }
        let percent = value(conflicts);
        if percent >= LDS_CONFLICTS {
            out.findings
                .push(finding(Evidence::LdsConflicts { percent }, percent));
        }
    }
    out.miss_some(Rule::Memory, short, Missing::ShortPasses);
    out.miss_some(Rule::LdsConflicts, short, Missing::ShortPasses);
}

/// The percentage named `name`, however RGP and GPUPerfAPI spell it:
/// "Memory unit busy" is also `MemUnitBusy`.
fn percentage(record: &Record, name: &str) -> Option<usize> {
    let plain = |name: &str| {
        let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
        letters.to_ascii_lowercase().replace("memory", "mem")
    };
    let name = plain(name);
    record
        .counters
        .iter()
        .position(|c| c.unit == Some(Unit::Percent) && plain(&c.name).contains(&name))
}

/// Single instructions the traced waves spent much of their time on.
fn hotspots(record: &Record, out: &mut Analysis) {
    if !record.instructions {
        out.miss(Rule::Hotspot, Missing::Instructions);
        return;
    }
    let mut few = 0;
    for event in &record.events {
        let traced = event.traced_waves >= TRACED;
        let Some(hot) = event.hottest.as_ref().filter(|_| traced) else {
            few += matters(record, event) as u32;
            continue;
        };
        let share = hot.clocks as f64 / event.clocks.max(1) as f64;
        if share < HOT {
            continue;
        }
        out.findings.push(Finding {
            evidence: Evidence::Hotspot {
                stage: hot.stage.clone(),
                offset: hot.offset,
                kind: hot.kind.clone(),
                share,
                traced_waves: event.traced_waves,
            },
            pass: event.pass,
            pipeline: event.pipeline,
            events: 1,
            at_stake: event.length() * share,
            confidence: match event.approximate {
                true => Confidence::ByTime,
                false => Confidence::Estimated,
            },
        });
    }
    out.miss_some(Rule::Hotspot, few, Missing::FewTraced);
}

/// Whether the work fills the GPU: over time, and over shader engines.
fn spread(record: &Record, out: &mut Analysis) {
    let simds = record.simds();
    for (index, pass) in record.passes.iter().enumerate() {
        if pass.few_time == 0.0 || !record.is_innermost(index) {
            continue;
        }
        out.findings.push(Finding {
            evidence: Evidence::FewWaves {
                time: pass.few_time,
                waves: pass.few_waves,
                simds,
            },
            pass: Some(index),
            pipeline: None,
            events: 0,
            // The same work at only one wave per SIMD.
            at_stake: pass.few_time * (1.0 - pass.few_waves / simds as f64),
            confidence: Confidence::Estimated,
        });
    }
    for event in &record.events {
        let ends = &event.engine_ends;
        let engines = ends.len();
        if engines < 2 || event.waves < SPREAD * engines as u64 {
            continue;
        }
        // With the same work moved around, all would be done at the mean.
        let mean = ends.iter().sum::<f64>() / engines as f64;
        let at_stake = event.end - mean;
        if at_stake < UNEVEN * event.length() {
            continue;
        }
        let first = ends.iter().copied().fold(f64::INFINITY, f64::min);
        out.findings.push(Finding {
            evidence: Evidence::Uneven {
                apart: event.end - first,
                engines: engines as u32,
            },
            pass: event.pass,
            pipeline: event.pipeline,
            events: 1,
            at_stake,
            confidence: match event.approximate {
                true => Confidence::ByTime,
                false => Confidence::Measured,
            },
        });
    }
}

/// Barriers nobody asked for, or which do more than wait. What the others
/// cost shows as time without waves, or with few. A barrier lasts as long
/// as the work it waits for: it costs only the time without any.
fn barriers(record: &Record, out: &mut Analysis) {
    for barrier in &record.barriers {
        let driver = barrier.reason == Reason::Driver;
        let rewriting = barrier.rewrites > 0;
        if !driver && !rewriting {
            continue;
        }
        let same = out.findings.iter_mut().find_map(|known| {
            let same = known.pass == barrier.pass;
            match &mut known.evidence {
                Evidence::CostlyBarriers { driver, rewriting } if same => {
                    Some((driver, rewriting, &mut known.at_stake))
                }
                _ => None,
            }
        });
        let length: f64 = record
            .gaps
            .iter()
            .map(|gap| gap.end.min(barrier.end) - gap.start.max(barrier.start))
            .filter(|&idle| idle > 0.0)
            .sum();
        match same {
            Some((drivers, rewrites, at_stake)) => {
                *drivers += driver as u32;
                *rewrites += rewriting as u32;
                *at_stake += length;
            }
            None => out.findings.push(Finding {
                evidence: Evidence::CostlyBarriers {
                    driver: driver as u32,
                    rewriting: rewriting as u32,
                },
                pass: barrier.pass,
                pipeline: None,
                events: 0,
                at_stake: length,
                confidence: Confidence::Measured,
            }),
        }
    }
}
