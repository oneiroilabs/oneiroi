//! What every backend which runs kernels on a device shares: which work goes
//! there, in which order, and which calls run together.
//!
//! A backend implements [`Device`] and calls [`execute`] and [`gather`] from
//! its [`Executor`](crate::engine::Executor). What is left to it is what
//! differs between graphics APIs: buffers, pipelines, barriers, timestamps.

mod batch;
mod gather;
#[cfg(test)]
mod tests;

pub use gather::gather;

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    cost::Prices,
    engine::{CpuExecutor, Metrics, Phases, Work},
    node::{GpuKernel, Inputs, NodeDef},
    store::{ContentKey, KeyMap, Location, Store},
    tasks::TaskPool,
};

use self::batch::run_node;

/// How many nodes ran where since the executor was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuStats {
    /// How many nodes ran on the GPU.
    pub gpu: usize,
    /// How many nodes ran on the CPU.
    pub cpu: usize,
    /// How many dispatches the nodes on the GPU took together, one for
    /// every stage and output of all calls of one node.
    pub dispatches: usize,
    /// How many compute passes the dispatches were recorded in: one for
    /// each level of the work, and one more for every stage a kernel of
    /// the level runs before its outputs.
    pub passes: usize,
    /// How many values were brought back from the GPU.
    pub downloads: usize,
    /// How many buffers the executor made. Stops growing once every page of the
    /// store has one.
    pub buffers: usize,
    /// How many times work was handed to the device.
    pub submits: usize,
}

/// What one level of the last run did, for monitors. A level is work
/// which reads nothing else of its work list that has not run before it, and
/// a work list is what runs between two joins. Kept while the executor
/// measures at least [`Metrics::Cpu`], see [`Plan::set_metrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LevelStats {
    /// Which work list of the run the level is in, from 0.
    pub work_list: u32,
    /// How many nodes ran in the level.
    pub nodes: u32,
    /// How many of those ran on the GPU, the rest on the CPU.
    pub on_gpu: u32,
    /// How many dispatches the nodes on the GPU took.
    pub dispatches: u32,
    /// How many values nodes on the CPU had to bring back from the GPU
    /// first, each a wait for the device.
    pub downloads: u32,
    /// How long the CPU took for the level: running the nodes which run
    /// there and recording the dispatches of the others.
    pub cpu: Duration,
    /// How long the device worked on the level, from where its first pass
    /// began to where its last ended, waiting between them included. Only
    /// with [`Metrics::Gpu`], for levels with dispatches, and only once
    /// their timestamps arrived, a frame or two after they ran: `None`
    /// until then, and for good if some of its passes had to go without.
    pub gpu: Option<Duration>,
}

/// Where a [`Device`] runs work both sides can do.
#[repr(u32)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProcessorChoice {
    /// Wherever it is done sooner, see [`Prices::processor`]. Nothing is brought
    /// back for it, so work which reads what only the device has stays there.
    #[default]
    Cheapest,
    /// On the device, to test and to measure kernels.
    Device,
}

/// The most a device takes at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The bytes of one value.
    pub value_bytes: u64,
    /// The workgroups along each side of a dispatch.
    pub groups: u32,
}

/// Kernels a device has a pipeline for.
#[derive(Clone, Copy)]
pub struct Ready {
    pub kernel: &'static GpuKernel,
    /// How many words one call has, see
    /// [`compute`](crate::compute::compute()).
    pub call_words: usize,
}

/// What a dispatch runs.
#[derive(Clone, Copy)]
pub enum Runs {
    /// A pass of the kernel the device said is [`Ready`] for `node`: every
    /// stage is one, then every output, offsets included.
    Kernel { node: &'static NodeDef, pass: usize },
    /// [`gather`](crate::compute::gather()).
    Gather,
}

impl Runs {
    pub fn label(&self) -> &'static str {
        match self {
            Runs::Kernel { node, .. } => node.id,
            Runs::Gather => "Oneiroi Gather",
        }
    }
}

pub struct Dispatch {
    /// Which round of the level it runs in. A stage of a kernel has to be
    /// done before its next stage or its outputs read it, so stage `n`
    /// runs in round `n`, and the outputs after the last stage. Kernels
    /// without stages run all in the first.
    round: u32,
    pub runs: Runs,
    /// Where its calls are in [`Level::calls`].
    pub calls: Range<u32>,
    pub groups: (u32, u32),
}

/// The dispatches of one level of the work, recorded once all of it is
/// known, so that everything which can run together does.
#[derive(Default)]
pub struct Level {
    /// Round by round once all of the level is planned.
    dispatches: Vec<Dispatch>,
    /// The calls of every dispatch, one after the other.
    calls: Vec<u32>,
}

impl Level {
    pub fn is_empty(&self) -> bool {
        self.dispatches.is_empty()
    }

    /// The dispatches of each round, one round after the other: those of one
    /// may run at the same time, and the next reads what they write.
    pub fn rounds(&self) -> impl Iterator<Item = &[Dispatch]> {
        self.dispatches.chunk_by(|a, b| a.round == b.round)
    }

    /// The words of the calls of all dispatches.
    pub fn calls(&self) -> &[u32] {
        &self.calls
    }

    pub fn clear(&mut self) {
        self.dispatches.clear();
        self.calls.clear();
    }
}

/// What a backend keeps for the planning of its work.
#[derive(Default)]
pub struct Plan {
    /// What the level being planned dispatches. [`Device::record`] takes it,
    /// and puts it back [cleared](Level::clear) for its memory.
    pub level: Level,
    /// For what does not run on the device.
    cpu: CpuExecutor,
    processor_choice: ProcessorChoice,
    prices: Prices,
    pub stats: GpuStats,
    pub phases: Phases,
    metrics: Metrics,
    /// The levels of the last run, see [`Plan::levels`].
    levels: Vec<LevelStats>,
    /// Counts the runs, so that timestamps which arrive late find their
    /// levels, or find that those are gone.
    run: u32,
    /// The level whose rounds are being recorded, `None` between levels.
    timing_level: Option<u32>,
    /// The work list the next work is in.
    work_list: u32,
    /// Whether work was planned since everything was handed over.
    running: bool,
}

impl Plan {
    /// Where work runs which both sides can do.
    pub fn set_processor_choice(&mut self, processor_choice: ProcessorChoice) {
        self.processor_choice = processor_choice;
    }

    /// How long work takes on this machine, to find where it is done sooner.
    pub fn set_prices(&mut self, prices: Prices) {
        self.prices = prices;
    }

    /// Where the kernels which run on the CPU split their work up, see
    /// [`CpuExecutor::set_tasks`].
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        self.cpu.set_tasks(tasks);
    }

    /// What is measured from now on. [`Metrics::Cpu`] unless set.
    /// [`Metrics::Off`] leaves the levels and the phases empty and reads no
    /// clock.
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.metrics = metrics;
        self.phases.set_on(metrics.cpu());
        self.cpu.set_metrics(metrics);
        if !metrics.cpu() {
            self.levels.clear();
        }
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// The levels of the work of the last run, in the order they ran: from
    /// the first work after things were handed over to the device until
    /// they were handed over again.
    pub fn levels(&self) -> &[LevelStats] {
        &self.levels
    }

    /// Which run and which of its levels is being recorded, to remember for
    /// timestamps. The level is `None` for joins between work lists.
    pub fn recording(&self) -> (u32, Option<u32>) {
        (self.run, self.timing_level)
    }

    /// The device took `time` for `level` of `run`. Ignored once another run
    /// began.
    pub fn set_gpu_time(&mut self, run: u32, level: u32, time: Duration) {
        if run == self.run
            && let Some(stats) = self.levels.get_mut(level as usize)
        {
            stats.gpu = Some(time);
        }
    }

    /// Everything so far was handed over, so the next work starts a new run.
    pub fn submitted(&mut self) {
        self.running = false;
    }

    /// Whether the CPU may take work which reads `inputs`: it has them
    /// all, so nothing is brought back for it.
    fn cpu_may(&self, store: &Store, mut inputs: impl Iterator<Item = ContentKey>) -> bool {
        match self.processor_choice {
            ProcessorChoice::Cheapest => inputs.all(|key| store.is_resident(key)),
            ProcessorChoice::Device => false,
        }
    }
}

/// A device which runs kernels, as [`execute`] and [`gather`] use it.
pub trait Device {
    fn plan(&self) -> &Plan;
    fn plan_mut(&mut self) -> &mut Plan;
    fn limits(&self) -> Limits;

    /// The kernel of `node`, if it can run now. `None` while its pipeline is
    /// still being compiled: the CPU runs it meanwhile.
    fn ready(&mut self, node: &'static NodeDef) -> Option<Ready>;

    /// Whether kernels can reach a value where it is. It may be in a page the
    /// device has no buffer for yet.
    fn reachable(&self, location: &Location) -> bool;

    /// Whether something was recorded already which will be handed over, so
    /// that more work costs no submit of its own.
    fn records(&self) -> bool;

    /// Brings the device up to date with what the CPU wrote, and makes room
    /// for new pages.
    fn upload(&mut self, store: &mut Store);

    /// Brings values only the device has back, and waits for them.
    fn bring_back(&mut self, store: &mut Store, keys: &[ContentKey]);

    /// Records what is in [`Plan::level`], see [`Level::rounds`]. What is
    /// recorded after it may read everything it writes.
    fn record(&mut self);
}

/// Runs a work list, what the device can take there and the rest on the
/// CPU. What is recorded is handed over by the backend, once the engine asks
/// for it.
pub fn execute(device: &mut impl Device, store: &mut Store, work: &[Work]) {
    if work.is_empty() {
        // Joins after this may read what the joins before it make.
        device.record();
        return;
    }
    let plan = device.plan_mut();
    if !std::mem::replace(&mut plan.running, true) {
        plan.levels.clear();
        plan.run = plan.run.wrapping_add(1);
        plan.work_list = 0;
    }
    // The joins before this list, which it may read, in a pass of
    // their own.
    device.record();
    // Work which reads nothing of this list is level 0, work which reads from
    // level 0 is level 1 and so on. Work of one level can run together.
    let mut produced: KeyMap<usize> = KeyMap::default();
    let mut levels: Vec<Vec<&Work>> = Vec::new();
    for item in work {
        let level = item
            .inputs
            .iter()
            .filter_map(|key| produced.get(key))
            .max()
            .map_or(0, |level| level + 1);
        for output in &item.outputs {
            produced.insert(*output, level);
        }
        if levels.len() <= level {
            levels.resize_with(level + 1, Vec::new);
        }
        levels[level].push(item);
    }

    let measured = device.plan().metrics.cpu();
    for level in levels {
        let start = measured.then(Instant::now);
        let before = device.plan().stats;
        if measured {
            let plan = device.plan_mut();
            plan.timing_level = Some(plan.levels.len() as u32);
        }
        let mut nodes: Vec<(&'static NodeDef, Vec<&Work>)> = Vec::new();
        for item in level {
            match nodes
                .iter_mut()
                .find(|(node, _)| std::ptr::eq(*node, item.node))
            {
                Some((_, items)) => items.push(item),
                None => nodes.push((item.node, vec![item])),
            }
        }
        for (node, items) in nodes {
            run_node(device, store, node, &items);
        }
        // Stable, so that each round keeps the order they were asked for in.
        let planned = &mut device.plan_mut().level.dispatches;
        planned.sort_by_key(|dispatch| dispatch.round);
        device.record();
        let plan = device.plan_mut();
        plan.timing_level = None;
        let Some(start) = start else {
            continue;
        };
        let ran = |after: usize, before: usize| (after - before) as u32;
        plan.levels.push(LevelStats {
            work_list: plan.work_list,
            nodes: ran(plan.stats.gpu + plan.stats.cpu, before.gpu + before.cpu),
            on_gpu: ran(plan.stats.gpu, before.gpu),
            dispatches: ran(plan.stats.dispatches, before.dispatches),
            downloads: ran(plan.stats.downloads, before.downloads),
            cpu: start.elapsed(),
            gpu: None,
        });
    }
    device.plan_mut().work_list += 1;
    // Handed over once the engine is done, see `Executor::submit`: work
    // after a join goes to the device together with what came before.
}

/// What one pass of a kernel makes.
#[derive(Clone, Copy)]
struct Pass {
    /// The words of one element.
    words: usize,
    len: fn(&Inputs<'_>) -> usize,
    /// Made on the CPU instead.
    words_of: Option<fn(&Inputs<'_>) -> Vec<u32>>,
    /// A stage, which every pass reads, or else an output.
    stage: bool,
}

/// The passes of `kernel` of `node` in the order they run.
fn passes(node: &NodeDef, kernel: &GpuKernel) -> Vec<Pass> {
    let stages = kernel.stages.iter().map(|stage| Pass {
        words: stage.ty.words as usize,
        len: stage.len,
        words_of: stage.words,
        stage: true,
    });
    let words = node
        .outputs
        .iter()
        .map(|port| port.ty.words as usize)
        .chain(node.hidden_outputs().map(|_| 1))
        .chain(node.total_outputs().map(|_| 1));
    let outputs = kernel
        .outputs
        .iter()
        .zip(words)
        .map(|(output, words)| Pass {
            words,
            len: output.len,
            words_of: output.words,
            stage: false,
        });
    stages.chain(outputs).collect()
}
