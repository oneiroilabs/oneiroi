//! Runs nodes on the GPU.

mod batch;
mod bindless;
mod deferred;
mod gather;
mod metrics;
mod pipelines;
mod record;
mod requests;
mod transfer;

pub use batch::DISPATCH_IN_WORKGROUPS;
pub use deferred::DeferredExecutor;

use std::{collections::HashMap, sync::Arc, time::Duration};

use oneiroi_core::{
    engine::{CpuExecutor, Executor, Metrics, Phases, Piece, Work},
    node::{Caps, NodeDef},
    shader::ShaderError,
    store::{ContentKey, KeyMap, Store},
    tasks::TaskPool,
};

use crate::{
    background::{Background, PipelineCache},
    timestamps::Timestamps,
};

use self::{
    bindless::Bindless,
    metrics::{LevelTiming, PassOf},
    pipelines::Pipeline,
    record::{Level, RING_WORDS},
    requests::Request,
};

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
    /// How many buffers the executor made. Once every page of the store
    /// has one, this does not grow anymore.
    pub buffers: usize,
    /// How many times work was handed to the device.
    pub submits: usize,
}

/// What one level of the last run did, for monitors. A level is work
/// which reads nothing else of its batch that has not run before it, and
/// a batch is what runs between two joins. Kept while the executor
/// measures at least [`Metrics::Cpu`], see [`GpuExecutor::set_metrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LevelStats {
    /// Which batch of the run the level is in, from 0.
    pub batch: u32,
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

/// The features a device needs for an executor to run anything on it.
/// Without them everything runs on the CPU.
pub const FEATURES: wgpu::Features = wgpu::Features::BUFFER_BINDING_ARRAY
    .union(wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY)
    .union(wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY)
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);

/// How many pages of the store a device has to be able to bind at once.
/// A store with more pages runs what touches the others on the CPU.
pub const MAX_PAGES: u32 = 1024;

/// Up to how many words a call whose inputs the CPU has makes on the CPU
/// by default, see [`GpuExecutor::set_small_on_cpu`].
pub const SMALL_ON_CPU: usize = 4096;

/// An [`Executor`] which runs every node that has a kernel for this device
/// as a compute shader, and all the others on the CPU.
///
/// The pages of the store are mirrored into buffers on the device, and
/// only what was written since the last time is uploaded. All of them are
/// bound at once, so a kernel reads its inputs from wherever they are and
/// writes its output right where the store reserved it. Nodes which do not
/// depend on each other run together: all calls of one node are a single
/// compute pass.
///
/// Nothing is made per call: calls go through a ring buffer, results are
/// read back through one buffer which only grows, and all work of one run
/// is handed to the device at once.
///
/// A result stays on the device. It is only brought back when a node on
/// the CPU reads it or somebody asks for it, see
/// [`Engine::fetch`](oneiroi_core::engine::Engine::fetch).
pub struct GpuExecutor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    caps: Caps,
    cpu: CpuExecutor,
    /// `None` when the device lacks [`FEATURES`].
    bindless: Option<Bindless>,
    /// The buffer of every page of the store, by its index.
    pages: Vec<wgpu::Buffer>,
    /// The calls of the dispatches which were not handed over yet.
    ring: wgpu::Buffer,
    ring_cursor: u32,
    /// In words, what a dynamic offset into the ring has to be a multiple of.
    ring_alignment: u32,
    /// What the device allows, asked once: asking wgpu looks it up every
    /// time, and it is needed for every input of every call.
    limits: wgpu::Limits,
    readback: Option<wgpu::Buffer>,
    /// What is on its way back, see [`GpuExecutor::request`].
    requests: Vec<Request>,
    /// The compute pass being recorded into, ended at every point where
    /// what comes after reads what came before.
    pass: Option<wgpu::ComputePass<'static>>,
    /// The pages bound in `pass`.
    pass_pages: Option<wgpu::BindGroup>,
    /// Work which was recorded and not handed over yet.
    encoder: Option<wgpu::CommandEncoder>,
    /// What the level being planned dispatches, kept between runs for
    /// its memory.
    level: Level,
    /// By the id of the node. `None` for nodes which run on the CPU.
    pipelines: HashMap<&'static str, Option<Pipeline>>,
    /// The pipelines still being compiled on another thread.
    background: Option<Background<&'static str, Result<Option<Pipeline>, ShaderError>>>,
    cache: Option<PipelineCache>,
    stats: GpuStats,
    errors: Vec<ShaderError>,
    /// What is measured, see [`GpuExecutor::set_metrics`].
    metrics: Metrics,
    /// Timestamps around every compute pass, with [`Metrics::Gpu`].
    times: Option<Timestamps<PassOf>>,
    /// Whether every submit waits for its timestamps, for benchmarks.
    wait_for_times: bool,
    /// The time of all passes measured since it was last taken, see
    /// [`GpuExecutor::take_gpu_time`].
    gpu_nanoseconds: f64,
    phases: Phases,
    /// See [`GpuExecutor::set_small_on_cpu`].
    small_on_cpu: usize,
    /// See [`GpuExecutor::set_dispatch_in_workgroups`].
    dispatch_in_workgroups: u64,
    /// The levels of the last run, see [`GpuExecutor::levels`].
    levels: Vec<LevelStats>,
    /// What the device was measured for of each of `levels`.
    level_times: Vec<LevelTiming>,
    /// Counts the runs, so that timestamps which arrive late find their
    /// levels, or find that those are gone.
    run: u32,
    /// The level whose passes are being recorded, `None` between levels.
    timing_level: Option<u32>,
    /// The batch the next work is in.
    batch: u32,
    /// Whether everything so far was handed over, so that the next work
    /// starts a new run.
    handed_over: bool,
}

/// Whether `ONEIROI_COMPUTE=cpu` asks for every node to run on the CPU.
/// Values are still drawn from the device.
pub fn compute_disabled() -> bool {
    std::env::var("ONEIROI_COMPUTE").is_ok_and(|value| value.eq_ignore_ascii_case("cpu"))
}

impl GpuExecutor {
    /// Whether a device has what an executor needs to run anything on it.
    pub fn supports(device: &wgpu::Device) -> bool {
        device.features().contains(FEATURES)
            && device.limits().max_binding_array_elements_per_shader_stage > 0
    }

    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        // Without it a lost device shows up only later, as some buffer
        // which is invalid, far away from why.
        device.set_device_lost_callback(|reason, message| {
            eprintln!("oneiroi: the GPU device was lost ({reason:?}): {message}");
        });
        let features = device.features();
        let caps = Caps {
            subgroups: features.contains(wgpu::Features::SUBGROUP),
            mesh_shaders: features.contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER),
        };
        let ring = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Calls"),
            size: RING_WORDS as u64 * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindless = (Self::supports(&device) && !compute_disabled())
            .then(|| Self::bindless(&device, &ring))
            .flatten();
        let limits = device.limits();
        Self {
            ring_alignment: (limits.min_storage_buffer_offset_alignment / 4).max(1),
            limits,
            device,
            queue,
            caps,
            cpu: CpuExecutor::default(),
            bindless,
            pages: Vec::new(),
            ring,
            ring_cursor: 0,
            readback: None,
            requests: Vec::new(),
            pass: None,
            pass_pages: None,
            encoder: None,
            level: Level::default(),
            pipelines: HashMap::new(),
            background: None,
            cache: None,
            stats: GpuStats {
                buffers: 1,
                ..GpuStats::default()
            },
            errors: Vec::new(),
            metrics: Metrics::default(),
            times: None,
            wait_for_times: false,
            gpu_nanoseconds: 0.0,
            phases: Phases::default(),
            small_on_cpu: SMALL_ON_CPU,
            dispatch_in_workgroups: DISPATCH_IN_WORKGROUPS,
            levels: Vec::new(),
            level_times: Vec::new(),
            run: 0,
            timing_level: None,
            batch: 0,
            handed_over: true,
        }
    }

    /// Runs a call on the CPU when the CPU has all of its inputs and it
    /// makes at most `words` words, and joins parts the CPU has there too.
    /// The CPU is done with such small work before the device would have
    /// started it, and what it makes goes up with the next upload: nothing
    /// is brought back for it. 0 sends all the device can take to it.
    pub fn set_small_on_cpu(&mut self, words: usize) {
        self.small_on_cpu = words;
    }

    /// How many workgroups with nothing to do cost as much as another
    /// dispatch: calls of one node which differ in size are split into
    /// dispatches where that saves more of them. `u64::MAX` never splits.
    pub fn set_dispatch_in_workgroups(&mut self, workgroups: u64) {
        self.dispatch_in_workgroups = workgroups;
    }

    /// Where the kernels which run on the CPU split their work up, see
    /// [`CpuExecutor::set_tasks`].
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        self.cpu.set_tasks(tasks);
    }

    /// Whether the CPU may take work which reads `inputs`: it has them
    /// all, so nothing is brought back for it.
    fn cpu_has(&self, store: &Store, mut inputs: impl Iterator<Item = ContentKey>) -> bool {
        self.small_on_cpu > 0 && inputs.all(|key| store.is_resident(key))
    }

    /// How long the executor spent since the last call on uploading,
    /// recording passes, submitting, downloading, and running nodes on the
    /// CPU. The rest of its time goes to finding out sizes, making what
    /// the CPU makes, and making room in the store.
    pub fn take_phases(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        self.phases.take()
    }

    /// Hands over what was recorded and waits until the device is done
    /// with all of it.
    pub fn wait(&mut self) {
        self.hand_over();
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
    }

    /// What the device can do, which decides the kernels that are used.
    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// Whether anything runs on the GPU at all, see [`FEATURES`].
    pub fn is_supported(&self) -> bool {
        self.bindless.is_some()
    }

    pub fn stats(&self) -> GpuStats {
        self.stats
    }

    /// The levels of the work of the last run, in the order they ran: from
    /// the first work after things were handed over to the device until
    /// they were handed over again.
    pub fn levels(&self) -> &[LevelStats] {
        &self.levels
    }

    /// The kernels which did not compile. Their nodes run on the CPU.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }
}

impl Executor for GpuExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        if work.is_empty() {
            return;
        }
        if std::mem::take(&mut self.handed_over) {
            self.levels.clear();
            self.level_times.clear();
            self.run = self.run.wrapping_add(1);
            self.batch = 0;
        }
        // The joins before this batch, which it may read, in a pass of
        // their own.
        self.record_level();
        // Work which reads nothing of this batch is level 0, work which
        // reads from level 0 is level 1 and so on. Whatever shares a level
        // can run in any order, and therefore together.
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

        let measured = self.metrics.cpu();
        for level in levels {
            let start = measured.then(std::time::Instant::now);
            let before = self.stats;
            if measured {
                self.timing_level = Some(self.levels.len() as u32);
                self.level_times.push(LevelTiming::default());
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
                self.run_node(store, node, &items);
            }
            self.record_level();
            self.timing_level = None;
            let Some(start) = start else {
                continue;
            };
            let ran = |after: usize, before: usize| (after - before) as u32;
            self.levels.push(LevelStats {
                batch: self.batch,
                nodes: ran(self.stats.gpu + self.stats.cpu, before.gpu + before.cpu),
                on_gpu: ran(self.stats.gpu, before.gpu),
                dispatches: ran(self.stats.dispatches, before.dispatches),
                downloads: ran(self.stats.downloads, before.downloads),
                cpu: start.elapsed(),
                gpu: None,
            });
        }
        self.batch += 1;
        // Handed over once the engine is done, see `Executor::submit`: work
        // after a join goes to the device together with what came before.
    }

    fn submit(&mut self) {
        self.hand_over();
        self.handed_over = true;
    }

    fn gather_pieces(&mut self, store: &mut Store, pieces: &[Piece], output: ContentKey) {
        self.gather_on_device(store, pieces, output);
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.timed_download(store, keys);
    }
}
