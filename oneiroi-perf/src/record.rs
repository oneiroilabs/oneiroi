//! What is kept of a capture: flat tables whose rows name each other by
//! index. Small enough to save next to a benchmark, and all the rules
//! need, so they run on saved records without the capture.

use std::path::Path;

use oneiroi_rgp::{
    capture::{self, Capture, Waves},
    counters::Unit,
    isa,
    marker::{Caches, Reason, Waits},
    pipeline::{Limits, Stage},
    report::{gaps, regions},
};
use serde::{Deserialize, Serialize};

/// Counts up when a saved record would read wrong.
pub const VERSION: u32 = 2;

/// Shorter waits than this, in µs, are left out: waves of one event do
/// not start and end seamlessly either.
const SHORTEST_GAP: f64 = 0.5;

/// With fewer waves on each SIMD than this, on average, most of the GPU
/// has nothing to do.
pub const FEW: f64 = 0.25;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    /// The file name of the capture.
    pub name: String,
    pub device: String,
    pub shader_engines: u32,
    pub limits: Limits,
    /// From the first wave to the last, in µs. All times count from the
    /// first wave.
    pub length: f64,
    /// How long any wave ran, in µs.
    pub busy: f64,
    /// Whether the decoder read the whole capture without a doubt.
    pub clean: bool,
    /// Whether the capture traced instructions.
    pub instructions: bool,
    pub passes: Vec<Pass>,
    pub events: Vec<Event>,
    pub pipelines: Vec<Pipeline>,
    pub gaps: Vec<Gap>,
    pub barriers: Vec<Barrier>,
    /// The shader clock, or 0 if it is not known.
    pub clock_mhz: f64,
    /// Empty when the capture has no hardware counters.
    pub counters: Vec<Counter>,
    /// The µs between two samples of the counters.
    pub sample: f64,
}

/// A debug label with everything recorded under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pass {
    /// The labels it is under and its own, outermost first.
    pub path: Vec<String>,
    pub start: f64,
    pub end: f64,
    pub waves: u64,
    /// How long some waves ran, but fewer than [`FEW`] on each SIMD, in µs,
    /// and how many ran then on average, on the whole GPU.
    pub few_time: f64,
    pub few_waves: f64,
    /// The value of each of [`Record::counters`] over the pass.
    pub counts: Vec<Option<f64>>,
}

/// A dispatch, draw or copy which ran waves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub api: String,
    /// The innermost of [`Record::passes`] it is in.
    pub pass: Option<usize>,
    pub pipeline: Option<usize>,
    pub start: f64,
    pub end: f64,
    pub waves: u64,
    /// The lifetimes of its waves, summed, in µs.
    pub wave_time: f64,
    /// When its last wave ended on each shader engine which ran any.
    pub engine_ends: Vec<f64>,
    /// Whether its waves were given to it by time alone (draws).
    pub approximate: bool,
    /// Waves whose instructions were followed.
    pub traced_waves: u32,
    /// The clocks those waves took.
    pub clocks: u64,
    /// The instruction they waited for the longest.
    pub hottest: Option<Hot>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hot {
    /// The hardware stage whose code it is in.
    pub stage: String,
    /// Its byte offset in the code of the pipeline.
    pub offset: u64,
    /// What kind of instruction it is, such as `wait` or `vmem`.
    pub kind: String,
    pub hits: u64,
    pub clocks: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pipeline {
    pub hash: u64,
    pub stages: Vec<Stage>,
}

/// A time when no wave ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gap {
    pub start: f64,
    pub end: f64,
    /// The [`Record::events`] on either side of it.
    pub before: Option<usize>,
    pub after: Option<usize>,
    /// Whether the GPU was only handed the work after it late in the gap,
    /// so it had nothing to do. Otherwise it held back work it had.
    pub starved: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Barrier {
    /// When the command processor began and ended it.
    pub start: f64,
    pub end: f64,
    pub pass: Option<usize>,
    pub reason: Reason,
    pub waits: Waits,
    pub caches: Caches,
    /// The layout transitions which rewrote their image.
    pub rewrites: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Counter {
    pub name: String,
    pub unit: Option<Unit>,
}

impl Record {
    pub fn new(name: &str, capture: &Capture) -> Self {
        let regions = regions(capture);
        let simds = simds(capture.shader_engines as u32, &capture.limits);
        let flight = InFlight::new(&capture.waves);
        let ends = engine_ends(capture);
        let length = capture.busy.last().map_or(0.0, |last| last.1);
        let pass_of = |label: usize| {
            let path = &capture.labels[label];
            regions.iter().position(|region| &region.path == path)
        };
        // Events without waves, such as barriers the driver made of copies,
        // take no time on the shader engines: their rows are left out.
        let mut rows = vec![None; capture.events.len()];
        let mut events = Vec::new();
        for (index, event) in capture.events.iter().enumerate() {
            let Some((start, end)) = event.span else {
                continue;
            };
            rows[index] = Some(events.len());
            events.push(Event {
                api: event.api.to_string(),
                pass: pass_of(event.label),
                pipeline: event.pipeline,
                start,
                end,
                waves: event.waves,
                wave_time: event.wave_time,
                engine_ends: ends[index].iter().flatten().copied().collect(),
                approximate: event.approximate,
                traced_waves: event.traced_waves,
                clocks: event.instructions.iter().map(|i| i.cycles).sum(),
                hottest: event.instructions.first().map(|hot| {
                    let code = event
                        .pipeline
                        .and_then(|p| capture.pipelines[p].text.get(hot.offset as usize..));
                    let kind = code.and_then(|code| {
                        let length = isa::length(code)?;
                        Some(isa::class(code, hot.offset, length).name())
                    });
                    Hot {
                        stage: hot.stage.to_string(),
                        offset: hot.offset,
                        kind: kind.unwrap_or("?").to_string(),
                        hits: hot.hits,
                        clocks: hot.cycles,
                    }
                }),
            });
        }
        let samples = capture.counters.as_ref().map_or(&[][..], |c| &c.samples);
        let sample = match samples {
            [first, .., last] => (last - first) / (samples.len() - 1) as f64,
            _ => 0.0,
        };
        Self {
            version: VERSION,
            name: name.to_string(),
            device: capture.device.clone(),
            shader_engines: capture.shader_engines as u32,
            limits: capture.limits,
            length,
            busy: capture.busy.iter().map(|(start, end)| end - start).sum(),
            clean: capture.checks.clean(),
            instructions: capture.events.iter().any(|e| e.traced_waves > 0),
            passes: regions
                .iter()
                .map(|region| {
                    let (few_time, few_waves) = flight.few(region.span, FEW * simds as f64);
                    (region, few_time, few_waves)
                })
                .map(|(region, few_time, few_waves)| Pass {
                    few_time,
                    few_waves,
                    counts: capture.counters.as_ref().map_or(Vec::new(), |counters| {
                        (0..counters.counters.len())
                            .map(|index| counters.over(index, region.span))
                            .collect()
                    }),
                    path: region.path.clone(),
                    start: region.span.0,
                    end: region.span.1,
                    waves: region.waves,
                })
                .collect(),
            events,
            pipelines: capture
                .pipelines
                .iter()
                .map(|pipeline| Pipeline {
                    hash: pipeline.api_hash,
                    stages: pipeline.stages.clone(),
                })
                .collect(),
            gaps: gaps(capture, SHORTEST_GAP)
                .into_iter()
                .map(|gap| Gap {
                    start: gap.span.0,
                    end: gap.span.1,
                    before: gap.before.and_then(|event| rows[event]),
                    after: gap.after.and_then(|event| rows[event]),
                    starved: gap.starved(capture),
                })
                .collect(),
            barriers: capture
                .barriers
                .iter()
                .map(|barrier| Barrier {
                    start: barrier.start,
                    end: barrier.end,
                    pass: pass_of(barrier.label),
                    reason: barrier.reason,
                    waits: barrier.waits,
                    caches: barrier.caches,
                    rewrites: barrier.rewrites,
                })
                .collect(),
            clock_mhz: capture.clock_mhz,
            counters: capture.counters.as_ref().map_or(Vec::new(), |counters| {
                counters
                    .counters
                    .iter()
                    .map(|counter| Counter {
                        name: counter.name.clone(),
                        unit: counter.unit,
                    })
                    .collect()
            }),
            sample,
        }
    }

    /// Reads the capture `path`.
    pub fn decode(path: &Path) -> Result<Self, String> {
        let file = std::fs::read(path).map_err(|error| error.to_string())?;
        let options = capture::Options { instructions: true };
        let capture = capture::read_with(&file, options).map_err(|error| error.to_string())?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Ok(Self::new(&name, &capture))
    }

    /// How many of `labels` no pass has.
    pub fn missing(&self, labels: &[String]) -> usize {
        let has = |label: &String| self.passes.iter().any(|p| p.path.last() == Some(label));
        labels.iter().filter(|label| !has(label)).count()
    }

    /// Reads a saved record, refusing one of another version.
    pub fn load(json: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Versioned {
            version: u32,
        }
        let Versioned { version } =
            serde_json::from_str(json).map_err(|error| format!("not a record: {error}"))?;
        if version != VERSION {
            return Err(format!(
                "a record of version {version}, this reads version {VERSION}"
            ));
        }
        serde_json::from_str(json).map_err(|error| format!("a broken record: {error}"))
    }

    /// The SIMDs of the whole GPU.
    pub fn simds(&self) -> u32 {
        simds(self.shader_engines, &self.limits)
    }

    /// The pass with `label` as its own, if only one has it.
    pub fn pass_named(&self, label: &str) -> Option<usize> {
        let mut named = (0..self.passes.len())
            .filter(|&pass| self.passes[pass].path.last().is_some_and(|l| l == label));
        let first = named.next()?;
        named.next().is_none().then_some(first)
    }

    /// Whether no other pass is inside of pass `index`.
    pub fn is_innermost(&self, index: usize) -> bool {
        let path = &self.passes[index].path;
        !self
            .passes
            .iter()
            .any(|other| other.path.len() > path.len() && other.path.starts_with(path))
    }
}

impl Event {
    pub fn length(&self) -> f64 {
        self.end - self.start
    }
}

fn simds(shader_engines: u32, limits: &Limits) -> u32 {
    shader_engines * limits.cus_per_engine * limits.simds_per_cu
}

/// When the last wave of every event ended on each shader engine.
fn engine_ends(capture: &Capture) -> Vec<Vec<Option<f64>>> {
    let mut ends = vec![vec![None; capture.shader_engines]; capture.events.len()];
    let waves = &capture.waves;
    for wave in 0..waves.len() {
        let Some(event) = ends.get_mut(waves.event[wave] as usize) else {
            // Of no event of the capture.
            continue;
        };
        let last = &mut event[waves.engine[wave] as usize];
        let end = waves.end[wave] as f64;
        *last = Some(last.map_or(end, |last: f64| last.max(end)));
    }
    ends
}

/// How many waves run on the whole GPU over time.
struct InFlight {
    /// When the number changes, and what it is from then on.
    at: Vec<f32>,
    waves: Vec<u32>,
}

impl InFlight {
    fn new(waves: &Waves) -> Self {
        let mut starts = waves.start.clone();
        let mut ends = waves.end.clone();
        starts.sort_unstable_by(f32::total_cmp);
        ends.sort_unstable_by(f32::total_cmp);
        let mut out = Self {
            at: Vec::with_capacity(2 * starts.len()),
            waves: Vec::with_capacity(2 * starts.len()),
        };
        let (mut started, mut ended) = (0, 0);
        while ended < ends.len() {
            if started < starts.len() && starts[started] <= ends[ended] {
                out.at.push(starts[started]);
                started += 1;
            } else {
                out.at.push(ends[ended]);
                ended += 1;
            }
            out.waves.push((started - ended) as u32);
        }
        out
    }

    /// How long in `span` at least one wave but fewer than `few` ran, and
    /// how many did on average in that time.
    fn few(&self, span: (f64, f64), few: f64) -> (f64, f64) {
        let first = self.at.partition_point(|&at| (at as f64) < span.0);
        let (mut time, mut wave_time) = (0.0, 0.0);
        for i in first.saturating_sub(1)..self.at.len().saturating_sub(1) {
            let start = (self.at[i] as f64).max(span.0);
            if start >= span.1 {
                break;
            }
            let waves = self.waves[i] as f64;
            let length = (self.at[i + 1] as f64).min(span.1) - start;
            if length > 0.0 && waves > 0.0 && waves < few {
                time += length;
                wave_time += length * waves;
            }
        }
        (time, if time > 0.0 { wave_time / time } else { 0.0 })
    }
}
