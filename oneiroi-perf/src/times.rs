//! What a benchmark measured with timestamps, without a profiler: how long
//! passes really take. A capture says why, but slows down what it looks
//! at, submits most of all.
//!
//! A benchmark `oneiroi-perf run` can drive looks at two variables:
//! [`TIMES`] and [`HOLD`].

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Names the file to write [`Times`] to. The benchmark measures its one
/// case and exits.
pub const TIMES: &str = "ONEIROI_PERF_TIMES";
/// For how many seconds to draw its one case again and again and then
/// exit, for a profiler to capture. It may be killed before.
pub const HOLD: &str = "ONEIROI_PERF_HOLD";

/// The passes of many frames, a column for each value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Times {
    /// The GPU and the API it was used with, if the benchmark says so.
    #[serde(default)]
    pub device: String,
    /// The labels of passes, each once.
    pub labels: Vec<String>,
    /// Where each frame starts in the columns below.
    pub frames: Vec<usize>,
    /// The label of each pass, an index into `labels`.
    pub label: Vec<usize>,
    /// When the device started and ended it, in µs of its frame.
    pub start: Vec<f64>,
    pub end: Vec<f64>,
}

impl Times {
    /// Adds a frame: the label, start and end (µs) of each of its passes,
    /// in the order the device ran them.
    pub fn push<'a>(&mut self, passes: impl IntoIterator<Item = (&'a str, f64, f64)>) {
        self.frames.push(self.label.len());
        for (name, start, end) in passes {
            let known = self.labels.iter().position(|label| label == name);
            let label = known.unwrap_or_else(|| {
                self.labels.push(name.to_string());
                self.labels.len() - 1
            });
            self.label.push(label);
            self.start.push(start);
            self.end.push(end);
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, serde_json::to_string(self).expect("plain data"))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        serde_json::from_str(&text).map_err(|error| error.to_string())
    }

    /// The columns of each frame.
    fn ranges(&self) -> impl Iterator<Item = std::ops::Range<usize>> {
        let ends = self.frames.iter().skip(1).copied();
        let ends = ends.chain([self.label.len()]);
        self.frames.iter().copied().zip(ends).map(|(a, b)| a..b)
    }

    /// From the start of the first pass called `name` to the end of the
    /// last one in a frame, as a capture measures a label: the median of
    /// all frames with one.
    pub fn length(&self, name: &str) -> Option<f64> {
        let label = self.labels.iter().position(|label| label == name)?;
        median(
            self.ranges()
                .filter_map(|frame| {
                    let mut own = frame.filter(|&at| self.label[at] == label);
                    let first = own.next()?;
                    Some(self.end[own.next_back().unwrap_or(first)] - self.start[first])
                })
                .collect(),
        )
    }

    /// From the start of the first pass of a frame to the end of the last:
    /// the median of all frames.
    pub fn whole(&self) -> Option<f64> {
        median(
            self.ranges()
                .filter_map(|frame| {
                    let start = self.start[frame.clone()].iter().copied().reduce(f64::min)?;
                    let end = self.end[frame].iter().copied().reduce(f64::max)?;
                    Some(end - start)
                })
                .collect(),
        )
    }

    /// How long the device had nothing to do before the first pass called
    /// `name`: the median of all frames where one was before it.
    pub fn idle_before(&self, name: &str) -> Option<f64> {
        let label = self.labels.iter().position(|label| label == name)?;
        median(
            self.ranges()
                .filter_map(|mut frame| {
                    let from = frame.start;
                    let first = frame.find(|&at| self.label[at] == label)?;
                    let before = self.end[from..first].iter().copied().reduce(f64::max)?;
                    Some((self.start[first] - before).max(0.0))
                })
                .collect(),
        )
    }
}

/// The middle value, or the mean of the middle two.
pub fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}
