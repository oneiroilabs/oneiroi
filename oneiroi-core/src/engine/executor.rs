//! What runs the work which was planned: the interface of a backend, and
//! the backend which runs everything on the CPU.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    node::{Inputs, NodeDef, Outputs},
    store::{ContentKey, Location, Store},
    tasks::{Inline, TaskPool},
};

/// One node to run. Every input is either in the store already or an
/// output of work that comes earlier in the same work list.
#[derive(Debug)]
pub struct Work {
    pub node: &'static NodeDef,
    pub inputs: Box<[ContentKey]>,
    pub outputs: Box<[ContentKey]>,
}

/// A backend. It has to leave every output of every piece of work in the
/// store, under the key the work names.
pub trait Executor {
    /// Runs `work`, after everything it was asked for before. Without any it
    /// still comes between the joins before it and those after, which may
    /// read what the former make.
    fn execute(&mut self, store: &mut Store, work: &[Work]);

    /// Hands everything which was recorded to wherever it runs. The engine
    /// calls it once everything it was asked for is planned to run, so a
    /// backend may hold work back until then, across work lists and joins. A
    /// backend which runs everything right away has nothing to do.
    fn submit(&mut self) {}

    /// Brings the values of `keys` which only the backend has so far into
    /// the store, so they can be read. A backend which keeps nothing to
    /// itself has nothing to do.
    fn download(&mut self, _store: &mut Store, _keys: &[ContentKey]) {}

    /// Stores the values of `inputs`, one after the other, as the value of
    /// `output`. Every input is in the store already.
    ///
    /// A backend which keeps values to itself does it without bringing
    /// them over, see [`Executor::gather_ranges`].
    fn gather(&mut self, store: &mut Store, inputs: &[ContentKey], output: ContentKey) {
        let ranges: Vec<GatherRange> = inputs
            .iter()
            .filter_map(|input| Some(GatherRange::whole(*input, store.get(*input)?.len)))
            .collect();
        self.gather_ranges(store, &ranges, output);
    }

    /// Stores `ranges`, one after the other, as the value of `output`.
    /// Every value they are taken of is in the store already.
    ///
    /// This does it on the CPU. A backend which keeps values to itself can
    /// do it without bringing them over, and together with others: nothing
    /// is made of the output of another one since the last
    /// [`Executor::execute`].
    fn gather_ranges(&mut self, store: &mut Store, ranges: &[GatherRange], output: ContentKey) {
        let keys: Vec<ContentKey> = ranges.iter().map(|range| range.key).collect();
        self.download(store, &keys);
        let len = ranges.iter().map(|range| range.len).sum();
        // Each piece is copied once, right where the whole is kept.
        let whole = store.reserve_output(output, len);
        // SAFETY: the room of the whole is new, so no piece is in it, and
        // nothing is evicted or written while the pieces are copied.
        let whole = unsafe { store.output_words(whole) };
        let mut at = 0;
        for range in ranges {
            let Some(location) = store.get(range.key) else {
                continue;
            };
            let words = unsafe { store.words_unbound(location) };
            let words = &words[range.start as usize..][..range.len as usize];
            for (to, word) in whole[at..at + words.len()].iter_mut().zip(words) {
                *to = range.rebase(*word);
            }
            at += words.len();
        }
        store.commit(output);
    }
}

/// A range of the words of a value, for [`Executor::gather_ranges`]: `len` words
/// from `start` on, each as `min(word, clamp) + add`. That moves offsets to
/// where the elements they point at are after the gather.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatherRange {
    pub key: ContentKey,
    pub start: u32,
    pub len: u32,
    pub add: u32,
    pub clamp: u32,
}

impl GatherRange {
    /// All `len` words of `key`, as they are.
    pub fn whole(key: ContentKey, len: u32) -> Self {
        Self {
            key,
            start: 0,
            len,
            add: 0,
            clamp: u32::MAX,
        }
    }

    pub fn rebase(&self, word: u32) -> u32 {
        word.min(self.clamp) + self.add
    }
}

/// How much an executor measures of its own work, for monitors and
/// benchmarks. A host which shows none of it turns it [`Metrics::Off`] and
/// saves what measuring costs: a clock read around every node and pass on
/// the CPU, and timestamps around every pass on the device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Metrics {
    /// Nothing is measured.
    Off,
    /// What the CPU spends, measured on the CPU: no clock is read without.
    #[default]
    Cpu,
    /// What the CPU spends, and how long the device works on each pass, from
    /// timestamps which arrive some frames later. An executor on the CPU measures
    /// what [`Cpu`] does.
    ///
    /// [`Cpu`]: Metrics::Cpu
    Gpu,
}

impl Metrics {
    /// Whether the CPU's time is measured.
    pub fn cpu(self) -> bool {
        match self {
            Metrics::Off => false,
            Metrics::Cpu | Metrics::Gpu => true,
        }
    }

    /// Whether the device's time is measured, where it can be.
    pub fn gpu(self) -> bool {
        match self {
            Metrics::Off | Metrics::Cpu => false,
            Metrics::Gpu => true,
        }
    }
}

/// Time an executor spent on named phases of its work, added up until it is
/// read. Phases never contain each other. While it is off no clock is read.
#[derive(Debug, Clone)]
pub struct Phases {
    times: Vec<(&'static str, Duration)>,
    on: bool,
}

impl Default for Phases {
    fn default() -> Self {
        Self {
            times: Vec::new(),
            on: true,
        }
    }
}

impl Phases {
    /// Whether parts are timed from now on.
    pub fn set_on(&mut self, on: bool) {
        self.on = on;
    }

    /// Now, to time a part from, if parts are timed.
    pub fn start(&self) -> Option<Instant> {
        self.on.then(Instant::now)
    }

    pub fn add(&mut self, name: &'static str, time: Duration) {
        match self.times.iter_mut().find(|(phase, _)| *phase == name) {
            Some((_, total)) => *total += time,
            None => self.times.push((name, time)),
        }
    }

    /// Adds the time since `start` to `name`, if it was timed.
    pub fn since(&mut self, name: &'static str, start: Option<Instant>) {
        if let Some(start) = start {
            self.add(name, start.elapsed());
        }
    }

    /// What `name` added up to so far.
    pub fn get(&self, name: &str) -> Duration {
        self.times
            .iter()
            .find(|(phase, _)| *phase == name)
            .map_or(Duration::ZERO, |(_, time)| *time)
    }

    /// Everything added up so far, and starts again from nothing.
    pub fn take(&mut self) -> Vec<(&'static str, Duration)> {
        std::mem::take(&mut self.times)
    }
}

/// Runs every node through its CPU kernel, one after the other. A kernel
/// splits its work up only over the [`TaskPool`] it is given, which is
/// [`Inline`] unless [`CpuExecutor::set_tasks`] says otherwise.
pub struct CpuExecutor {
    locations: Vec<Location>,
    phases: Phases,
    tasks: Arc<dyn TaskPool>,
}

impl Default for CpuExecutor {
    fn default() -> Self {
        Self::with_tasks(Arc::new(Inline))
    }
}

impl CpuExecutor {
    pub fn with_tasks(tasks: Arc<dyn TaskPool>) -> Self {
        Self {
            locations: Vec::new(),
            phases: Phases::default(),
            tasks,
        }
    }

    /// Where kernels split their work up from now on.
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        self.tasks = tasks;
    }

    pub fn tasks(&self) -> &Arc<dyn TaskPool> {
        &self.tasks
    }

    /// Whether the kernels and writing what they made are timed, see
    /// [`CpuExecutor::take_phases`]. [`Metrics::Cpu`] unless set.
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.phases.set_on(metrics.cpu());
    }

    /// How long the kernels took, and writing what they made into the
    /// store, since the last call.
    pub fn take_phases(&mut self) -> Vec<(&'static str, Duration)> {
        self.phases.take()
    }
}

impl Executor for CpuExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        for item in work {
            self.locations.clear();
            self.locations.extend(item.inputs.iter().map(|key| {
                store
                    .get(*key)
                    .expect("planned inputs are stored before they are read")
            }));

            // SAFETY: the inputs were stored before the work was planned
            // and nothing is evicted while it runs. The outputs are kept
            // under other keys, in room which is reserved anew, so writing
            // them never touches what the inputs read.
            let inputs =
                unsafe { Inputs::unbound(store, item.node.inputs, &self.locations, &*self.tasks) };
            let mut outputs = Outputs::new(store, item.node.outputs, &item.outputs);
            let start = self.phases.start();
            (item.node.cpu)(&inputs, &mut outputs);
            self.phases.since("kernels", start);

            let start = self.phases.start();
            outputs.finish();
            self.phases.since("store", start);
        }
    }
}
