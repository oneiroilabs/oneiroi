//! Runs nodes on the GPU.

mod bindless;
mod deferred;
mod metrics;
mod pipelines;
mod record;
mod requests;
mod transfer;

pub use deferred::DeferredExecutor;
pub use oneiroi_core::device::{GpuStats, LevelStats, ProcessorChoice};

use std::{collections::HashMap, sync::Arc};

use oneiroi_core::{
    background::Background,
    cost::Prices,
    device::{self, Device, Limits, Plan, Ready},
    engine::{Executor, GatherRange, Work},
    node::{DeviceCaps, NodeDef},
    store::{ContentKey, Location, Store},
    tasks::TaskPool,
    wgsl::ShaderError,
};

use crate::{background::PipelineCache, timestamps::Timestamps};

use self::{
    bindless::Bindless,
    metrics::{LevelTimes, PassOf},
    pipelines::Pipeline,
    record::RING_WORDS,
    requests::Request,
};

/// The features a device needs for an executor to run anything on it.
/// Without them everything runs on the CPU.
pub const FEATURES: wgpu::Features = wgpu::Features::BUFFER_BINDING_ARRAY
    .union(wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY)
    .union(wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY)
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);

/// How many pages of the store a device has to be able to bind at once.
/// A store with more pages runs what touches the others on the CPU.
pub const MAX_PAGES: u32 = 1024;

/// An [`Executor`] which runs every node that has a kernel for this device as a
/// compute shader, and all the others on the CPU.
///
/// The pages of the store are mirrored into buffers on the device, and only what
/// was written since the last time is uploaded. All of them are bound at once,
/// so a kernel reads its inputs from wherever they are and writes its output
/// right where the store reserved it. Calls of one node are
/// dispatched together, and nodes which do not depend on each other share a
/// compute pass.
///
/// No resources are made per call: calls go through a ring buffer, results are
/// read back through one buffer which only grows, and all work of one run is
/// submitted at once.
///
/// A result stays on the device until a node on the CPU reads it or
/// [`Engine::fetch`](oneiroi_core::engine::Engine::fetch) asks for it.
pub struct GpuExecutor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    caps: DeviceCaps,
    /// What runs where and together, and what was measured of it.
    plan: Plan,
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
    /// By the id of the node. `None` for nodes which run on the CPU.
    pipelines: HashMap<&'static str, Option<Pipeline>>,
    /// The pipelines still being compiled on another thread.
    background: Option<Background<&'static str, Result<Option<Pipeline>, ShaderError>>>,
    cache: Option<PipelineCache>,
    errors: Vec<ShaderError>,
    /// Timestamps around every compute pass, with [`Metrics::Gpu`].
    times: Option<Timestamps<PassOf>>,
    /// Whether every submit waits for its timestamps, for benchmarks.
    wait_for_times: bool,
    /// The time of all passes measured since it was last taken, see
    /// [`GpuExecutor::take_gpu_time`].
    gpu_nanoseconds: f64,
    /// What the device was measured for of each level of the run.
    level_times: LevelTimes,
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
        let features = device.features();
        let caps = DeviceCaps {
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
        let mut plan = Plan::default();
        // The ring.
        plan.stats.buffers = 1;
        Self {
            ring_alignment: (limits.min_storage_buffer_offset_alignment / 4).max(1),
            limits,
            device,
            queue,
            caps,
            plan,
            bindless,
            pages: Vec::new(),
            ring,
            ring_cursor: 0,
            readback: None,
            requests: Vec::new(),
            pass: None,
            pass_pages: None,
            encoder: None,
            pipelines: HashMap::new(),
            background: None,
            cache: None,
            errors: Vec::new(),
            times: None,
            wait_for_times: false,
            gpu_nanoseconds: 0.0,
            level_times: LevelTimes::default(),
        }
    }

    /// Where work runs which both sides can do.
    pub fn set_processor_choice(&mut self, processor_choice: ProcessorChoice) {
        self.plan.set_processor_choice(processor_choice);
    }

    /// How long work takes on this machine, to find where it is done sooner.
    pub fn set_prices(&mut self, prices: Prices) {
        self.plan.set_prices(prices);
    }

    /// Where the kernels which run on the CPU split their work up, see
    /// [`CpuExecutor::set_tasks`](oneiroi_core::engine::CpuExecutor::set_tasks).
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        self.plan.set_tasks(tasks);
    }

    /// How long the executor spent since the last call on uploading,
    /// recording passes, submitting, downloading, and running nodes on the
    /// CPU. The rest of its time goes to finding out sizes, making what
    /// the CPU makes, and making room in the store.
    pub fn take_phases(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        self.plan.phases.take()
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
    pub fn caps(&self) -> DeviceCaps {
        self.caps
    }

    /// Whether anything runs on the GPU at all, see [`FEATURES`].
    pub fn is_supported(&self) -> bool {
        self.bindless.is_some()
    }

    pub fn stats(&self) -> GpuStats {
        self.plan.stats
    }

    /// The levels of the work of the last run, in the order they ran: from
    /// the first work after things were handed over to the device until
    /// they were handed over again.
    pub fn levels(&self) -> &[LevelStats] {
        self.plan.levels()
    }

    /// The kernels which did not compile. Their nodes run on the CPU.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }
}

impl Device for GpuExecutor {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn plan_mut(&mut self) -> &mut Plan {
        &mut self.plan
    }

    fn limits(&self) -> Limits {
        let limits = &self.limits;
        Limits {
            value_bytes: limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size),
            groups: limits.max_compute_workgroups_per_dimension,
        }
    }

    fn ready(&mut self, node: &'static NodeDef) -> Option<Ready> {
        self.pipeline(node).map(|pipeline| Ready {
            kernel: pipeline.kernel,
            call_words: pipeline.call_words,
        })
    }

    fn reachable(&self, location: &Location) -> bool {
        self.page_reachable(location)
    }

    fn records(&self) -> bool {
        self.encoder.is_some()
    }

    fn upload(&mut self, store: &mut Store) {
        self.timed_upload(store);
    }

    fn bring_back(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.timed_download(store, keys);
    }

    fn record(&mut self) {
        self.record_level();
    }
}

impl Executor for GpuExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        device::execute(self, store, work);
    }

    fn submit(&mut self) {
        self.hand_over();
        self.plan.submitted();
    }

    fn gather_ranges(&mut self, store: &mut Store, ranges: &[GatherRange], output: ContentKey) {
        device::gather(self, store, ranges, output);
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.timed_download(store, keys);
    }
}
