//! What is kept of a capture: flat tables whose rows name each other by
//! index. Small enough to save next to a benchmark, and all the rules
//! need, so they run on saved records without the capture.

use oneiroi_rgp::{
    capture::Capture,
    counters::Unit,
    isa,
    pipeline::{Limits, Stage},
    report::{gaps, regions},
};
use serde::{Deserialize, Serialize};

/// Counts up when a saved record would read wrong.
pub const VERSION: u32 = 1;

/// Shorter waits than this, in µs, are left out: waves of one event do
/// not start and end seamlessly either.
const SHORTEST_GAP: f64 = 0.5;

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
pub struct Counter {
    pub name: String,
    pub unit: Option<Unit>,
}

impl Record {
    pub fn new(name: &str, capture: &Capture) -> Self {
        let regions = regions(capture);
        let length = capture.busy.last().map_or(0.0, |last| last.1);
        // Events without waves, such as barriers the driver made of copies,
        // take no time on the shader engines: their rows are left out.
        let mut rows = vec![None; capture.events.len()];
        let mut events = Vec::new();
        for (index, event) in capture.events.iter().enumerate() {
            let Some((start, end)) = event.span else {
                continue;
            };
            rows[index] = Some(events.len());
            let label = &capture.labels[event.label];
            events.push(Event {
                api: event.api.to_string(),
                pass: regions.iter().position(|region| &region.path == label),
                pipeline: event.pipeline,
                start,
                end,
                waves: event.waves,
                wave_time: event.wave_time,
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
                .into_iter()
                .map(|region| Pass {
                    counts: capture.counters.as_ref().map_or(Vec::new(), |counters| {
                        (0..counters.counters.len())
                            .map(|index| counters.over(index, region.span))
                            .collect()
                    }),
                    path: region.path,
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
                    starved: gap.issued_late(capture),
                })
                .collect(),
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
        self.shader_engines * self.limits.cus_per_engine * self.limits.simds_per_cu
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
