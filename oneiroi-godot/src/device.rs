//! Runs nodes on a `RenderingDevice` of Godot.

mod arena;
pub(crate) mod pipelines;
mod record;

use std::{collections::HashMap, sync::Arc};

use godot::{
    classes::{
        RdUniform, RenderingDevice,
        rendering_device::{Limit, UniformType},
    },
    prelude::*,
};
use oneiroi::{
    background::Background,
    cost::Prices,
    device::{self, Device, GpuStats, LevelStats, Limits, Plan, ProcessorChoice, Ready},
    engine::{Executor, GatherRange, Metrics, Work},
    node::NodeDef,
    store::{ContentKey, Location, Store},
    tasks::TaskPool,
    wgsl::ShaderError,
};

use self::{
    arena::Arena,
    pipelines::{Built, Pipeline},
    record::Recorded,
};

/// What every device with Vulkan can bind of a buffer. Godot does not tell what
/// this one can, so a value which is larger is left to the CPU.
const MAX_VALUE_BYTES: u64 = 1 << 27;

/// An [`Executor`] which runs every node that has a kernel as a compute shader
/// on a `RenderingDevice`, and all the others on the CPU.
///
/// All pages of the store are in one buffer, the arena, as Godot binds no arrays
/// of buffers. What was written since the last time is uploaded. All work of
/// one run becomes one compute list, with a barrier only between what reads and
/// what it reads.
///
/// Everything has to be called on the thread the device belongs to: for the one
/// of the `RenderingServer` that is the render thread.
pub struct GodotExecutor {
    rd: Gd<RenderingDevice>,
    /// Whether the device is one of our own, which nobody else submits.
    local: bool,
    plan: Plan,
    arena: Arena,
    recorded: Recorded,
    groups: u32,
    gather: Option<Pipeline>,
    /// By the id of the node. `None` for nodes which run on the CPU.
    pipelines: HashMap<&'static str, Option<Pipeline>>,
    /// The pipelines still being compiled on another thread.
    background: Option<Background<&'static str, Built>>,
    errors: Vec<ShaderError>,
}

impl GodotExecutor {
    /// On the device Godot draws with, which hands over what is recorded with
    /// its frame.
    pub fn new(rd: Gd<RenderingDevice>) -> Self {
        Self::on(rd, false)
    }

    /// On a device made with `create_local_rendering_device`, which is submitted
    /// and waited for right away: for tests and tools. Frees it in the end.
    pub fn local(rd: Gd<RenderingDevice>) -> Self {
        Self::on(rd, true)
    }

    fn on(mut rd: Gd<RenderingDevice>, local: bool) -> Self {
        let side = |limit| u32::try_from(rd.limit_get(limit)).unwrap_or(u32::MAX);
        let groups = side(Limit::MAX_COMPUTE_WORKGROUP_COUNT_X)
            .min(side(Limit::MAX_COMPUTE_WORKGROUP_COUNT_Y));
        let mut errors = Vec::new();
        // Without it nothing runs on the device, since what is taken apart
        // there has to be put together there as well.
        let gather = pipelines::gather(&mut rd)
            .inspect_err(|error| godot_error!("oneiroi: no kernels on this device: {error}"))
            .map_err(|error| errors.push(error))
            .ok();
        Self {
            rd,
            local,
            plan: Plan::default(),
            arena: Arena::default(),
            recorded: Recorded::default(),
            groups,
            gather,
            pipelines: HashMap::new(),
            background: None,
            errors,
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

    /// Where the kernels which run on the CPU split their work up.
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        self.plan.set_tasks(tasks);
    }

    /// What is measured from now on. The time of the device is not measured
    /// yet, so [`Metrics::Gpu`] is the same as [`Metrics::Cpu`].
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.plan.set_metrics(metrics);
    }

    pub fn stats(&self) -> GpuStats {
        self.plan.stats
    }

    /// The levels of the work of the last run, in the order they ran.
    pub fn levels(&self) -> &[LevelStats] {
        self.plan.levels()
    }

    /// The kernels which did not compile. Their nodes run on the CPU.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }

    /// Brings the device up to date with what the CPU wrote into the store, and
    /// hands over all work which was recorded. Kernels do this themselves,
    /// anything else which reads the arena has to ask for it.
    pub fn sync(&mut self, store: &mut Store) {
        self.upload(store);
        self.hand_over();
    }

    pub(crate) fn rendering_device(&self) -> Gd<RenderingDevice> {
        self.rd.clone()
    }

    /// How many words the arena has room for.
    pub(crate) fn arena_words(&self) -> u64 {
        self.arena.words()
    }

    /// The buffer with all pages of the store. Another one once it had to
    /// grow, so it has to be asked for each time.
    pub fn arena(&self) -> Rid {
        self.arena.buffer()
    }

    /// The word of the arena a value starts at.
    pub fn place(&self, location: &Location) -> Option<u32> {
        Some(self.arena.start(location.page)? + location.offset)
    }
}

/// What binds `resource` to `binding`.
pub(crate) fn uniform(kind: UniformType, binding: u32, resource: Rid) -> Gd<RdUniform> {
    let mut uniform = RdUniform::new_gd();
    uniform.set_uniform_type(kind);
    uniform.set_binding(binding as i32);
    uniform.add_id(resource);
    uniform
}

impl Device for GodotExecutor {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn plan_mut(&mut self) -> &mut Plan {
        &mut self.plan
    }

    fn limits(&self) -> Limits {
        Limits {
            value_bytes: MAX_VALUE_BYTES,
            groups: self.groups,
        }
    }

    fn ready(&mut self, node: &'static NodeDef) -> Option<Ready> {
        self.pipeline(node).map(|pipeline| Ready {
            kernel: pipeline.kernel.expect("made for a node"),
            call_words: pipeline.call_words,
        })
    }

    fn reachable(&self, location: &Location) -> bool {
        self.arena.reachable(location.page)
    }

    fn records(&self) -> bool {
        !self.recorded.is_empty()
    }

    fn upload(&mut self, store: &mut Store) {
        let start = self.plan.phases.start();
        self.upload_untimed(store);
        self.plan.phases.since("upload", start);
    }

    fn bring_back(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.bring_back_now(store, keys);
    }

    fn record(&mut self) {
        self.record_level();
    }
}

impl Executor for GodotExecutor {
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
        self.bring_back_now(store, keys);
    }
}

impl Drop for GodotExecutor {
    fn drop(&mut self) {
        // What is still being compiled would never be freed.
        self.wait_for_pipelines();
        let pipelines = self.pipelines.values().flatten().chain(&self.gather);
        let shaders = pipelines.flat_map(|pipeline| pipeline.passes.iter().flatten());
        // What is made of a shader or a buffer is freed with it.
        let shaders = shaders.map(|pass| pass.shader);
        let buffers = [self.arena.buffer(), self.recorded.buffer()];
        for rid in shaders.chain(buffers).filter(|rid| rid.is_valid()) {
            self.rd.free_rid(rid);
        }
        if self.local {
            self.rd.clone().free();
        }
    }
}
