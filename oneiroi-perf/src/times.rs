//! What a benchmark measured with timestamps, without a profiler: how long
//! passes really take. A capture says why, but slows down what it looks
//! at, submits most of all.
//!
//! A benchmark `oneiroi-perf run` can drive looks at two variables:
//! [`TIMES`] and [`HOLD`], the latter with [`Hold`].

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// Names the file to write [`Times`] to. The benchmark measures its one
/// case and exits.
pub const TIMES: &str = "ONEIROI_PERF_TIMES";
/// For how many seconds to draw its one case again and again and then
/// exit, for a profiler to capture. It may be killed before.
pub const HOLD: &str = "ONEIROI_PERF_HOLD";

/// Names a file in which a benchmark that holds its case says how far it
/// is, see [`Hold`].
pub const STATE: &str = "ONEIROI_PERF_STATE";
/// In that file once every frame is like the one before.
pub const SETTLED: &str = "settled";

/// Asks a benchmark to draw its case until it is captured. A profiler slows
/// compiling down, so only the benchmark knows from when on that is worth it.
pub struct Hold {
    time: Duration,
    state: Option<PathBuf>,
}

impl Hold {
    /// What [`HOLD`] asks for, if it is set. Call it before anything is
    /// drawn: from then on the benchmark is known to say when it settled.
    pub fn asked() -> Option<Self> {
        let seconds = std::env::var(HOLD).ok()?;
        let hold = Self {
            time: Duration::from_secs(seconds.parse().expect("seconds to hold the case for")),
            state: std::env::var_os(STATE).map(PathBuf::from),
        };
        hold.say("settling");
        Some(hold)
    }

    /// Calls `frame` over and over. All of them are alike.
    pub fn draw(&self, mut frame: impl FnMut()) {
        self.say(SETTLED);
        let until = Instant::now() + self.time;
        while Instant::now() < until {
            frame();
        }
    }

    fn say(&self, state: &str) {
        if let Some(path) = &self.state {
            std::fs::write(path, state).expect("the state can be written");
        }
    }
}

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
    /// last one in a frame, as a capture measures a label, but without what ran
    /// between two of them: a frame may do something in two parts. The median
    /// of all frames with one.
    pub fn length(&self, name: &str) -> Option<f64> {
        let label = self.labels.iter().position(|label| label == name)?;
        median(
            self.ranges()
                .filter_map(|frame| {
                    let runs = self.label[frame.clone()].chunk_by(|a, b| a == b);
                    let mut from = frame.start;
                    let lengths = runs.filter_map(|run| {
                        let first = from;
                        from += run.len();
                        let own = run[0] == label;
                        own.then(|| self.end[from - 1] - self.start[first])
                    });
                    lengths.reduce(|a, b| a + b)
                })
                .collect(),
        )
    }

    /// Whether at least half of the frames have a pass called `name`.
    pub fn is_usual(&self, name: &str) -> bool {
        let label = self.labels.iter().position(|label| label == name);
        let with = self.ranges().filter(|frame| {
            let mut own = self.label[frame.clone()].iter();
            own.any(|&own| Some(own) == label)
        });
        2 * with.count() >= self.frames.len()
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
