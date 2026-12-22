//! A run: one case of a benchmark, measured with timestamps and captured
//! several times. A single capture is one frame, slowed down by the
//! profiler. What all captures of a run agree on, at the length the
//! timestamps give it, is worth fixing.

use serde::{Deserialize, Serialize};

use crate::{
    record::Record,
    rules::{Evidence, Finding, Missing, Rule, Unchecked, analyze},
    times::{Times, median},
};

/// Counts up when a saved run would read wrong.
pub const VERSION: u32 = 1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clocks {
    /// The driver changes them with the load: runs differ more.
    Normal = 0,
    /// Held at one speed below the highest.
    Stable = 1,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub version: u32,
    /// The command of the benchmark.
    pub benchmark: String,
    pub commit: String,
    pub clocks: Clocks,
    /// The timestamps of each time the benchmark was started. Frames of one
    /// start are alike, so only several starts show how much runs vary.
    pub times: Vec<Times>,
    pub captures: Vec<Record>,
}

/// Where a time at stake comes from.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    Capture = 0,
    /// Brought to the length the pass has without a profiler.
    Timestamps = 1,
}

/// A finding of the captures of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Agreed {
    /// The capture `finding` is from: the one in the middle.
    pub capture: usize,
    pub finding: Finding,
    /// The median of the captures it was seen in, in µs.
    pub at_stake: f64,
    pub basis: Basis,
    /// In how many of the captures its rule could look at.
    pub seen: u32,
    pub of: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// The most at stake first.
    pub findings: Vec<Agreed>,
    pub unchecked: Vec<Unchecked>,
}

/// What makes findings of two captures the same: names, as the captures
/// number passes and pipelines on their own.
#[derive(PartialEq)]
struct Key {
    rule: Rule,
    pass: Option<Vec<String>>,
    after: Option<Vec<String>>,
    pipeline: Option<u64>,
    stage: String,
}

impl Key {
    fn new(record: &Record, finding: &Finding) -> Self {
        let path = |pass: Option<usize>| pass.map(|pass| record.passes[pass].path.clone());
        let (after, stage) = match &finding.evidence {
            Evidence::Starved { after, .. } => (path(*after), String::new()),
            Evidence::Spill { stage, .. } | Evidence::Hotspot { stage, .. } => {
                (None, stage.clone())
            }
            Evidence::HeldBack { .. }
            | Evidence::Occupancy { .. }
            | Evidence::EmptyLanes { .. }
            | Evidence::Memory { .. }
            | Evidence::LdsConflicts { .. }
            | Evidence::FewWaves { .. }
            | Evidence::Uneven { .. }
            | Evidence::CostlyBarriers { .. } => (None, String::new()),
        };
        Self {
            rule: finding.evidence.rule(),
            pass: path(finding.pass),
            after,
            pipeline: finding
                .pipeline
                .map(|pipeline| record.pipelines[pipeline].hash),
            stage,
        }
    }
}

/// Whether a capture lacks all a rule needs, not only some of it.
fn blind(missing: &Missing) -> bool {
    match missing {
        Missing::Counters | Missing::Counter(_) | Missing::Instructions => true,
        Missing::ShortPasses(_)
        | Missing::FewTraced(_)
        | Missing::Pipelines(_)
        | Missing::Draws(_) => false,
    }
}

impl Run {
    pub fn load(json: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Versioned {
            version: u32,
        }
        let Versioned { version } =
            serde_json::from_str(json).map_err(|error| format!("not a run: {error}"))?;
        if version != VERSION {
            return Err(format!(
                "a run of version {version}, this reads version {VERSION}"
            ));
        }
        let run: Self =
            serde_json::from_str(json).map_err(|error| format!("a broken run: {error}"))?;
        match run
            .captures
            .iter()
            .find(|c| c.version != crate::record::VERSION)
        {
            Some(other) => Err(format!("it holds a record of version {}", other.version)),
            None => Ok(run),
        }
    }

    /// [`Times::length`], the median of all starts.
    pub fn length(&self, label: &str) -> Option<f64> {
        median(self.times.iter().filter_map(|t| t.length(label)).collect())
    }

    /// [`Times::whole`], the median of all starts.
    pub fn whole(&self) -> Option<f64> {
        median(self.times.iter().filter_map(Times::whole).collect())
    }

    /// [`Times::idle_before`], the median of all starts.
    pub fn idle_before(&self, label: &str) -> Option<f64> {
        let idle = self.times.iter().filter_map(|t| t.idle_before(label));
        median(idle.collect())
    }

    /// The labels of the passes with timestamps, in the order of a frame.
    pub fn labels(&self) -> &[String] {
        self.times.first().map_or(&[], |times| &times.labels)
    }

    pub fn summarize(&self) -> Summary {
        let analyses: Vec<_> = self.captures.iter().map(analyze).collect();
        let traced = |capture: &usize| self.captures[*capture].instructions;
        let mut out = Summary::default();
        for rule in Rule::ALL {
            let sees = |capture: &usize| {
                let unchecked = analyses[*capture].unchecked.iter();
                !unchecked
                    .clone()
                    .any(|u| u.rule == rule && blind(&u.missing))
            };
            let mut looked: Vec<usize> = (0..analyses.len()).filter(sees).collect();
            // Tracing instructions slows waves down: only what needs it
            // looks at such a capture, if there is another.
            if rule != Rule::Hotspot && looked.iter().any(|capture| !traced(capture)) {
                looked.retain(|capture| !traced(capture));
            }
            // What the first capture lacks stands for all, as they are of
            // the same frame.
            let says = looked.first().copied().unwrap_or(0);
            if let Some(analysis) = analyses.get(says) {
                let of_rule = analysis.unchecked.iter().filter(|u| u.rule == rule);
                out.unchecked.extend(of_rule.cloned());
            }
            let mut same: Vec<(Key, Vec<(usize, &Finding)>)> = Vec::new();
            for &capture in &looked {
                let findings = analyses[capture].findings.iter();
                for finding in findings.filter(|f| f.evidence.rule() == rule) {
                    let key = Key::new(&self.captures[capture], finding);
                    match same.iter_mut().find(|(known, _)| *known == key) {
                        Some((_, list)) => list.push((capture, finding)),
                        None => same.push((key, vec![(capture, finding)])),
                    }
                }
            }
            out.findings.extend(
                same.into_iter()
                    .map(|(key, seen)| self.agree(&key, seen, looked.len() as u32)),
            );
        }
        out.findings
            .sort_by(|a, b| b.at_stake.total_cmp(&a.at_stake));
        out
    }

    fn agree(&self, key: &Key, seen: Vec<(usize, &Finding)>, of: u32) -> Agreed {
        let count = seen.len() as u32;
        let mut at: Vec<(f64, Basis, usize, &Finding)> = seen
            .into_iter()
            .map(|(capture, finding)| {
                let (at_stake, basis) = self.real(key, &self.captures[capture], finding);
                (at_stake, basis, capture, finding)
            })
            .collect();
        at.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (_, basis, capture, finding) = at[at.len() / 2];
        Agreed {
            capture,
            finding: finding.clone(),
            at_stake: median(at.iter().map(|a| a.0).collect()).unwrap_or(0.0),
            basis,
            seen: count,
            of,
        }
    }

    /// What is at stake without a profiler, where timestamps cover it.
    fn real(&self, key: &Key, record: &Record, finding: &Finding) -> (f64, Basis) {
        let captured = (finding.at_stake, Basis::Capture);
        // Timestamps know a pass by its own label: no other may have it.
        let label = |path: &Option<Vec<String>>| -> Option<String> {
            let label = path.as_ref()?.last()?;
            record.pass_named(label).map(|_| label.clone())
        };
        let real = match key.rule {
            Rule::Starved => label(&key.after).and_then(|label| self.idle_before(&label)),
            // Barriers are inside of passes too, where no timestamp is.
            Rule::HeldBack | Rule::CostlyBarriers => None,
            Rule::Spill
            | Rule::Occupancy
            | Rule::EmptyLanes
            | Rule::Memory
            | Rule::LdsConflicts
            | Rule::Hotspot
            | Rule::FewWaves
            | Rule::Uneven => label(&key.pass)
                .and_then(|label| self.length(&label))
                .zip(finding.pass)
                .and_then(|(real, pass)| {
                    let pass = &record.passes[pass];
                    let captured = pass.end - pass.start;
                    (captured > 0.0).then(|| finding.at_stake * real / captured)
                }),
        };
        real.map_or(captured, |real| (real, Basis::Timestamps))
    }
}
