//! Runs nodes on the GPU.

use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    sync::Arc,
};

use oneiroi_core::{
    engine::{CpuExecutor, Executor, Phases, Piece, Work},
    node::{Caps, GpuKernel, Inputs, NodeDef},
    shader::{self, CALL_WINDOW, GATHER, GATHER_CALL_WORDS, ShaderError, WORKGROUP_SIZE},
    store::{ContentKey, Handle, KeyMap, Store},
    tasks::TaskPool,
};

use crate::background::{Background, PipelineCache};

/// The pipelines of the kernel `node` has for a device with `caps`, `None`
/// if it has none, or why the device refused them.
fn build_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    caps: Caps,
    cache: Option<&PipelineCache>,
    node: &'static NodeDef,
) -> Result<Option<Pipeline>, ShaderError> {
    let Some(kernel) = node.gpu_kernel(caps) else {
        return Ok(None);
    };
    let shader = shader::compute(node, kernel)?;
    let stages = kernel
        .stages
        .iter()
        .enumerate()
        .map(|(index, stage)| stage.words.is_none().then(|| shader::stage_entry(index)));
    let outputs = kernel
        .outputs
        .iter()
        .enumerate()
        .map(|(index, output)| output.words.is_none().then(|| format!("main_{index}")));
    let pipelines = stages
        .chain(outputs)
        .map(|entry| {
            entry
                .map(|entry| {
                    GpuExecutor::compute_pipeline(
                        device,
                        layout,
                        cache,
                        node.id,
                        &shader.wgsl,
                        &entry,
                    )
                })
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|message| ShaderError::Invalid {
            node: node.id,
            message,
        })?;
    Ok(Some(Pipeline {
        kernel,
        pipelines,
        call_words: shader.call_words,
    }))
}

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

/// How many words of calls the ring holds before work is handed over.
const RING_WORDS: u32 = 1 << 18;

struct Pipeline {
    kernel: &'static GpuKernel,
    /// One per pass: every stage, then every output, offsets included.
    /// `None` for what the CPU makes.
    pipelines: Vec<Option<wgpu::ComputePipeline>>,
    call_words: usize,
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

/// The dispatches of one level of the work, recorded once all of it is
/// known, so that everything which can run together shares a compute pass.
#[derive(Default)]
struct Level {
    /// In the order they were asked for.
    dispatches: Vec<Dispatch>,
    /// The calls of every dispatch, one after the other.
    calls: Vec<u32>,
}

struct Dispatch {
    /// Which pass of the level it runs in. A stage of a kernel has to be
    /// done before its next stage or its outputs read it, so stage `n`
    /// runs in pass `n`, and the outputs after the last stage. Kernels
    /// without stages run all in the first.
    step: u32,
    label: &'static str,
    pipeline: wgpu::ComputePipeline,
    /// Where its calls are in [`Level::calls`].
    calls: std::ops::Range<u32>,
    groups: (u32, u32),
}

impl Level {
    fn clear(&mut self) {
        self.dispatches.clear();
        self.calls.clear();
    }
}

/// Calls of one node to run on the GPU together, with what is known before
/// they do. Kept flat, so that a call costs no allocation of its own.
struct Batch<'a> {
    items: Vec<&'a Work>,
    /// The inputs of every call and the offsets of the grouped ones, one
    /// call after the other.
    inputs: Vec<Handle>,
    /// Where the inputs of each call start in `inputs`, and where the last
    /// ends.
    starts: Vec<usize>,
    /// How many elements each pass makes, `passes` for each call.
    elements: Vec<usize>,
    passes: usize,
}

impl<'a> Batch<'a> {
    fn new(passes: usize) -> Self {
        Self {
            items: Vec::new(),
            inputs: Vec::new(),
            starts: vec![0],
            elements: Vec::new(),
            passes,
        }
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn inputs(&self, call: usize) -> &[Handle] {
        &self.inputs[self.starts[call]..self.starts[call + 1]]
    }

    fn elements(&self, call: usize) -> &[usize] {
        &self.elements[call * self.passes..][..self.passes]
    }

    /// Takes back the inputs and the elements of a call which was looked
    /// at, and does not go into the batch.
    fn drop_last_inputs(&mut self) {
        let start = *self.starts.last().unwrap();
        self.inputs.truncate(start);
        self.elements.truncate(self.items.len() * self.passes);
    }

    fn clear(&mut self) {
        self.items.clear();
        self.inputs.clear();
        self.starts.truncate(1);
        self.elements.clear();
    }
}

/// What is needed to run anything at all, if the device can.
struct Bindless {
    layout: wgpu::BindGroupLayout,
    /// The calls, through the ring.
    calls: wgpu::BindGroup,
    pipeline_layout: wgpu::PipelineLayout,
    gather: wgpu::ComputePipeline,
    /// How many pages one bind group holds.
    max_pages: u32,
    /// Every page, made again when a page is added.
    bind_group: Option<wgpu::BindGroup>,
}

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
    /// Timestamps around every compute pass, while profiling.
    profiler: Option<Profiler>,
    phases: Phases,
    /// See [`GpuExecutor::set_small_on_cpu`].
    small_on_cpu: usize,
}

/// Measures how long the device works on compute passes, with a timestamp
/// at the start and at the end of each.
struct Profiler {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    read: wgpu::Buffer,
    /// Timestamps written since the last submit.
    used: u32,
    /// Nanoseconds per tick of a timestamp.
    period: f64,
    /// The time of all passes measured so far.
    nanoseconds: f64,
}

/// How many passes one submit can measure. More of them submit early.
const PROFILED_PASSES: u32 = 512;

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
            profiler: None,
            phases: Phases::default(),
            small_on_cpu: SMALL_ON_CPU,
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

    /// Starts measuring how long the device takes for the compute passes,
    /// see [`GpuExecutor::take_gpu_time`]. Every submit then waits for the
    /// device, so wall clock times measured meanwhile mean little. Returns
    /// whether the device can measure it.
    pub fn enable_profiling(&mut self) -> bool {
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return false;
        }
        if self.profiler.is_none() {
            let count = PROFILED_PASSES * 2;
            let bytes = count as u64 * 8;
            self.profiler = Some(Profiler {
                queries: self.device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("Oneiroi Passes"),
                    ty: wgpu::QueryType::Timestamp,
                    count,
                }),
                resolved: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Passes"),
                    size: bytes,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }),
                read: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Passes"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                used: 0,
                period: self.queue.get_timestamp_period() as f64,
                nanoseconds: 0.0,
            });
        }
        true
    }

    /// How long the device worked on compute passes since the last call,
    /// if profiling is on.
    pub fn take_gpu_time(&mut self) -> Option<std::time::Duration> {
        self.hand_over();
        let profiler = self.profiler.as_mut()?;
        let nanoseconds = std::mem::take(&mut profiler.nanoseconds);
        Some(std::time::Duration::from_nanos(nanoseconds as u64))
    }

    /// Hands over what was recorded and waits until the device is done
    /// with all of it.
    pub fn wait(&mut self) {
        self.hand_over();
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
    }

    fn bindless(device: &wgpu::Device, ring: &wgpu::Buffer) -> Option<Bindless> {
        let max_pages = device
            .limits()
            .max_binding_array_elements_per_shader_stage
            .min(MAX_PAGES);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Pages"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: NonZeroU32::new(max_pages),
            }],
        });
        let calls_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Calls"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let calls = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Calls"),
            layout: &calls_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: ring,
                    offset: 0,
                    size: wgpu::BufferSize::new(CALL_WINDOW as u64 * 4),
                }),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Pages"),
            bind_group_layouts: &[Some(&layout), Some(&calls_layout)],
            immediate_size: 0,
        });
        // Without it nothing runs on the device, since what is taken apart
        // there has to be put together there as well.
        let gather = Self::compute_pipeline(
            device,
            &pipeline_layout,
            None,
            "Oneiroi Gather",
            GATHER,
            "main",
        )
        .inspect_err(|error| eprintln!("oneiroi: no kernels on this device: {error}"))
        .ok()?;
        Some(Bindless {
            layout,
            calls,
            pipeline_layout,
            gather,
            max_pages,
            bind_group: None,
        })
    }

    /// A pipeline of one entry of `wgsl`, or the error the device gave.
    /// A shader can be fine for naga and still be refused by the compiler
    /// of the backend, which only shows here.
    fn compute_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        cache: Option<&PipelineCache>,
        label: &str,
        wgsl: &str,
        entry: &str,
    ) -> Result<wgpu::ComputePipeline, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: cache.map(|cache| cache.get((wgsl, entry))),
        });
        match pollster::block_on(scope.pop()) {
            Some(error) => Err(error.to_string()),
            None => Ok(pipeline),
        }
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

    /// The kernels which did not compile. Their nodes run on the CPU.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }

    fn pipeline(&mut self, node: &'static NodeDef) -> Option<&Pipeline> {
        self.receive_pipelines();
        if !self.pipelines.contains_key(node.id) {
            // The CPU runs it until the other thread has it ready, which
            // compiles it next.
            if let Some(background) = &self.background
                && background.is_pending(&node.id)
            {
                background.hurry(&node.id);
                return None;
            }
            let bindless = self.bindless.as_ref()?;
            let built = build_pipeline(
                &self.device,
                &bindless.pipeline_layout,
                self.caps,
                self.cache.as_ref(),
                node,
            );
            self.keep_pipeline(node.id, built);
        }
        self.pipelines[node.id].as_ref()
    }

    fn keep_pipeline(&mut self, id: &'static str, built: Result<Option<Pipeline>, ShaderError>) {
        let pipeline = built.unwrap_or_else(|error| {
            // The node runs on the CPU instead.
            eprintln!("oneiroi: {error}");
            self.errors.push(error);
            None
        });
        self.pipelines.insert(id, pipeline);
    }

    fn receive_pipelines(&mut self) {
        let Some(mut background) = self.background.take() else {
            return;
        };
        background.receive(|id, built| self.keep_pipeline(id, built));
        if !background.is_done() {
            self.background = Some(background);
        }
    }

    /// Uses `cache` for every pipeline made from now on. See
    /// [`GpuExecutor::compile_in_background`] for when it is saved.
    pub fn use_pipeline_cache(&mut self, cache: PipelineCache) {
        self.cache = Some(cache);
    }

    /// Starts compiling the kernel of every one of `nodes` that has one for
    /// this device on another thread, `registry.iter()` for all there are.
    /// Call it once there is a device, before any graph is loaded: a node
    /// whose pipeline is not ready yet runs on the CPU meanwhile, instead
    /// of the frame waiting for the driver. The pipeline cache, if there
    /// is one, is saved once all of them are done.
    pub fn compile_in_background(&mut self, nodes: impl IntoIterator<Item = &'static NodeDef>) {
        let Some(layout) = self
            .bindless
            .as_ref()
            .map(|bindless| bindless.pipeline_layout.clone())
        else {
            return;
        };
        self.receive_pipelines();
        let caps = self.caps;
        let mut ids = HashSet::new();
        let nodes: Vec<&'static NodeDef> = nodes
            .into_iter()
            .filter(|node| node.gpu_kernel(caps).is_some() && !self.pipelines.contains_key(node.id))
            .filter(|node| ids.insert(node.id))
            .filter(|node| {
                !self
                    .background
                    .as_ref()
                    .is_some_and(|background| background.is_pending(&node.id))
            })
            .collect();
        if nodes.is_empty() {
            return;
        }
        let by_id: HashMap<&'static str, &'static NodeDef> =
            nodes.iter().map(|node| (node.id, *node)).collect();
        let (device, cache) = (self.device.clone(), self.cache.clone());
        let saved = self.cache.clone();
        let started = Background::spawn(
            "oneiroi kernels",
            nodes.iter().map(|node| node.id).collect(),
            move |id| build_pipeline(&device, &layout, caps, cache.as_ref(), by_id[id]),
            move || {
                if let Some(cache) = saved {
                    cache.save_or_warn();
                }
            },
        );
        // What an earlier call still compiles is waited for first, so
        // nothing of it gets lost.
        if let Some(mut earlier) = self.background.take() {
            earlier.wait(|id, built| self.keep_pipeline(id, built));
        }
        self.background = Some(started);
    }

    /// Whether pipelines are still being compiled on another thread.
    pub fn compiling(&self) -> bool {
        self.background
            .as_ref()
            .is_some_and(|background| !background.is_done())
    }

    /// Waits until every pipeline being compiled on another thread is ready.
    pub fn wait_for_pipelines(&mut self) {
        if let Some(mut background) = self.background.take() {
            background.wait(|id, built| self.keep_pipeline(id, built));
        }
    }

    /// The buffer which mirrors a page of the store. Whoever draws a value
    /// binds the page its handle names. Call [`GpuExecutor::sync`] first.
    pub fn page(&self, index: u32) -> Option<&wgpu::Buffer> {
        self.pages.get(index as usize)
    }

    /// Brings the buffers up to date with what the CPU wrote into the
    /// store, and hands over all work which was recorded. Kernels do this
    /// themselves, anything else which reads the buffers has to ask for it.
    pub fn sync(&mut self, store: &mut Store) {
        self.upload(store);
        self.hand_over();
    }

    /// Brings the buffers up to date with the pages of the store.
    fn upload(&mut self, store: &mut Store) {
        let start = std::time::Instant::now();
        self.upload_untimed(store);
        self.phases.since("upload", start);
    }

    fn upload_untimed(&mut self, store: &mut Store) {
        let dirty = store.take_dirty();
        for (index, page) in store.pages().enumerate() {
            if index == self.pages.len() {
                self.pages
                    .push(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Oneiroi Page"),
                        size: page.len() as u64 * 4,
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_DST
                            | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    }));
                self.stats.buffers += 1;
                if let Some(bindless) = &mut self.bindless {
                    bindless.bind_group = None;
                }
            }
        }
        let pages: Vec<_> = store.pages().collect();
        for (page, range) in dirty {
            let words = &pages[page as usize][range.start as usize..range.end as usize];
            // The write happens before anything which is handed over after
            // it, including what is recorded already. That is fine: it goes
            // to memory nothing recorded touches, since nothing in the
            // store is ever written twice.
            self.queue.write_buffer(
                &self.pages[page as usize],
                range.start as u64 * 4,
                bytemuck::cast_slice(words),
            );
        }
    }

    /// Whether a value is somewhere every kernel can reach it.
    fn reachable(&self, handle: &Handle) -> bool {
        let Some(bindless) = &self.bindless else {
            return false;
        };
        let max_bytes = self.limits.max_storage_buffer_binding_size;
        handle.page < bindless.max_pages
            && self
                .pages
                .get(handle.page as usize)
                .is_none_or(|page| page.size() <= max_bytes)
    }

    #[expect(dead_code, reason = "not called yet")]
    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Oneiroi"),
                })
        })
    }

    /// Hands over all work which was recorded.
    fn hand_over(&mut self) {
        let start = std::time::Instant::now();
        self.submit_untimed();
        self.phases.since("submit", start);
    }

    fn submit_untimed(&mut self) {
        // Joins wait for whatever comes next, see `gather_pieces`.
        self.record_level();
        self.end_pass();
        if let Some(mut encoder) = self.encoder.take() {
            let measured = self.profiler.as_ref().map_or(0, |profiler| profiler.used);
            if let Some(profiler) = self.profiler.as_ref().filter(|_| measured > 0) {
                encoder.resolve_query_set(&profiler.queries, 0..measured, &profiler.resolved, 0);
                encoder.copy_buffer_to_buffer(
                    &profiler.resolved,
                    0,
                    &profiler.read,
                    0,
                    measured as u64 * 8,
                );
            }
            self.queue.submit([encoder.finish()]);
            self.stats.submits += 1;
            if measured > 0 {
                self.read_timestamps(measured);
            }
        }
        self.ring_cursor = 0;
    }

    /// Adds up the time between the timestamps of each pass. Waits for the
    /// device to get there.
    fn read_timestamps(&mut self, measured: u32) {
        let profiler = self.profiler.as_mut().expect("only called while profiling");
        let bytes = measured as u64 * 8;
        profiler
            .read
            .map_async(wgpu::MapMode::Read, ..bytes, |result| {
                result.expect("the timestamps are only read here")
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
        {
            let mapped = profiler
                .read
                .get_mapped_range(..bytes)
                .expect("the buffer was mapped right above");
            // Mapped memory is only as aligned as the driver placed the
            // buffer, which can be less than a tick needs.
            let ticks: Vec<u64> = bytemuck::pod_collect_to_vec(&mapped);
            for [start, end] in ticks.as_chunks::<2>().0 {
                profiler.nanoseconds += end.saturating_sub(*start) as f64 * profiler.period;
            }
        }
        profiler.read.unmap();
        profiler.used = 0;
    }

    /// Puts calls into the ring and returns the dynamic offset in bytes
    /// they are found at.
    fn push_calls(&mut self, calls: &[u32]) -> u32 {
        debug_assert!(calls.len() <= CALL_WINDOW as usize);
        let align = self.ring_alignment;
        let mut offset = self.ring_cursor.div_ceil(align) * align;
        if offset + CALL_WINDOW > RING_WORDS {
            // Full: what was recorded goes first, then the ring is free.
            self.hand_over();
            offset = 0;
        }
        self.queue
            .write_buffer(&self.ring, offset as u64 * 4, bytemuck::cast_slice(calls));
        self.ring_cursor = offset + calls.len() as u32;
        offset * 4
    }

    /// The bind group of every page.
    fn bind_group(&mut self) -> wgpu::BindGroup {
        let bindless = self.bindless.as_mut().expect("only used where it exists");
        if let Some(bind_group) = &bindless.bind_group {
            return bind_group.clone();
        }
        let pages: Vec<_> = self
            .pages
            .iter()
            .take(bindless.max_pages as usize)
            .map(|page| page.as_entire_buffer_binding())
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Pages"),
            layout: &bindless.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::BufferArray(&pages),
            }],
        });
        bindless.bind_group = Some(bind_group.clone());
        bind_group
    }

    /// Ends the compute pass being recorded, so that what is recorded
    /// after it sees everything recorded before.
    fn end_pass(&mut self) {
        self.pass = None;
        self.pass_pages = None;
    }

    /// Records everything the level dispatches, pass by pass.
    fn record_level(&mut self) {
        if self.level.dispatches.is_empty() {
            return;
        }
        let start = std::time::Instant::now();
        let submitted = self.phases.get("submit");
        let mut level = std::mem::take(&mut self.level);
        // Stable, so that each pass keeps the order the dispatches were
        // asked for in.
        level.dispatches.sort_by_key(|dispatch| dispatch.step);
        let mut step = level.dispatches[0].step;
        for dispatch in &level.dispatches {
            if dispatch.step != step {
                self.end_pass();
                step = dispatch.step;
            }
            let calls = &level.calls[dispatch.calls.start as usize..dispatch.calls.end as usize];
            self.record_untimed(dispatch.label, &dispatch.pipeline, calls, dispatch.groups);
        }
        // The next level reads what this one made.
        self.end_pass();
        level.clear();
        self.level = level;
        // A full ring is handed over on the way, which counts as submitting.
        let submitting = self.phases.get("submit") - submitted;
        self.phases
            .add("record", start.elapsed().saturating_sub(submitting));
    }

    /// Records a dispatch which runs `pipeline` for every call into the
    /// compute pass being recorded, which it begins if there is none.
    fn record_untimed(
        &mut self,
        label: &str,
        pipeline: &wgpu::ComputePipeline,
        calls: &[u32],
        groups: (u32, u32),
    ) {
        // Hands over what was recorded when the ring is full, which ends
        // the pass.
        let offset = self.push_calls(calls);
        let pages = self.bind_group();
        let calls = self.bindless.as_ref().unwrap().calls.clone();
        if self.pass.is_none() {
            self.begin_pass(label);
        }
        let pass = self.pass.as_mut().expect("begun right above");
        if self.pass_pages.as_ref() != Some(&pages) {
            pass.set_bind_group(0, &pages, &[]);
            self.pass_pages = Some(pages);
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, &calls, &[offset]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
        self.stats.dispatches += 1;
    }

    fn begin_pass(&mut self, label: &str) {
        if self
            .profiler
            .as_ref()
            .is_some_and(|profiler| profiler.used == PROFILED_PASSES * 2)
        {
            self.hand_over();
        }
        let encoder = self.encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Oneiroi"),
                })
        });
        let timestamp_writes = self.profiler.as_mut().map(|profiler| {
            let first = profiler.used;
            profiler.used += 2;
            wgpu::ComputePassTimestampWrites {
                query_set: &profiler.queries,
                beginning_of_pass_write_index: Some(first),
                end_of_pass_write_index: Some(first + 1),
            }
        });
        let pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes,
            })
            .forget_lifetime();
        self.pass = Some(pass);
        self.stats.passes += 1;
    }

    /// Runs every call of one node which is in `items`. The ones the device
    /// can not take are left to the CPU.
    fn run_node(&mut self, store: &mut Store, node: &'static NodeDef, items: &[&Work]) {
        let Some(pipeline) = self.pipeline(node) else {
            for item in items {
                self.run_on_cpu(store, item);
            }
            return;
        };
        let (kernel, call_words) = (pipeline.kernel, pipeline.call_words);
        let passes = passes(node, kernel);
        let limits = &self.limits;
        let max_bytes = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let max_groups = limits.max_compute_workgroups_per_dimension as usize;
        let max_rows = (CALL_WINDOW as usize / call_words).min(max_groups);

        // What the lengths depend on, for all calls at once.
        if !kernel.reads.is_empty() {
            let reads: Vec<ContentKey> = items
                .iter()
                .flat_map(|item| kernel.reads.iter().map(|index| item.inputs[*index]))
                .collect();
            self.download(store, &reads);
        }

        // All calls together, which on the device would be one dispatch
        // a pass.
        let inputs = items.iter().flat_map(|item| item.inputs.iter().copied());
        if self.cpu_has(store, inputs) {
            let mut words = 0;
            let mut handles = Vec::new();
            for item in items {
                handles.clear();
                handles.extend(item.inputs.iter().filter_map(|key| store.get(*key)));
                let view = Inputs::new(store, node, &handles);
                words += passes
                    .iter()
                    .filter(|pass| !pass.stage)
                    .map(|pass| (pass.len)(&view) * pass.words)
                    .sum::<usize>();
            }
            if words <= self.small_on_cpu {
                for item in items {
                    self.run_on_cpu(store, item);
                }
                return;
            }
        }

        let mut batch = Batch::new(passes.len());
        for item in items {
            let start = batch.inputs.len();
            batch.inputs.extend(item.inputs.iter().map(|key| {
                store
                    .get(*key)
                    .expect("planned inputs are stored before they are read")
            }));
            let view = Inputs::new(store, node, &batch.inputs[start..]);
            if kernel.accepts.is_some_and(|accepts| !accepts(&view)) {
                batch.drop_last_inputs();
                self.run_on_cpu(store, item);
                continue;
            }
            let first = batch.elements.len();
            batch
                .elements
                .extend(passes.iter().map(|pass| (pass.len)(&view)));
            let fits = batch.elements[first..]
                .iter()
                .zip(&passes)
                .all(|(elements, pass)| {
                    (*elements * pass.words) as u64 * 4 <= max_bytes
                        && elements.div_ceil(WORKGROUP_SIZE as usize) <= max_groups
                })
                && batch.inputs[start..]
                    .iter()
                    .all(|handle| self.reachable(handle));
            if !fits {
                batch.drop_last_inputs();
                self.run_on_cpu(store, item);
                continue;
            }
            if batch.len() == max_rows {
                // This call goes first into the next batch.
                let inputs = batch.inputs.split_off(start);
                let elements = batch.elements.split_off(first);
                self.dispatch(store, node, &batch);
                batch.clear();
                batch.inputs = inputs;
                batch.elements = elements;
            }
            batch.items.push(item);
            batch.starts.push(batch.inputs.len());
        }
        self.dispatch(store, node, &batch);
    }

    /// Plans a dispatch per stage and per output for all of `batch`, which
    /// are recorded with the rest of the level.
    fn dispatch(&mut self, store: &mut Store, node: &'static NodeDef, batch: &Batch<'_>) {
        if batch.len() == 0 {
            return;
        }
        let kernel = self.pipelines[node.id].as_ref().unwrap().kernel;
        let passes = passes(node, kernel);
        let count = passes.len();

        // Make room for what the passes make, all at once, or write what
        // the CPU knows already, then bring the device up to date with what
        // the CPU wrote and the new pages. A stage is kept in the store
        // under a key of its own, for every pass after it to read.
        let mut targets: Vec<Option<Handle>> = Vec::with_capacity(batch.len() * count);
        let mut wanted: Vec<(ContentKey, u32)> = Vec::with_capacity(batch.len() * count);
        let mut at: Vec<usize> = Vec::with_capacity(batch.len() * count);
        for call in 0..batch.len() {
            let item = batch.items[call];
            let elements = batch.elements(call);
            let mut output = 0;
            for (index, pass) in passes.iter().enumerate() {
                let key = match pass.stage {
                    true => ContentKey::derive("stage", index as u32, &[item.outputs[0]]),
                    false => {
                        output += 1;
                        item.outputs[output - 1]
                    }
                };
                match pass.words_of {
                    Some(make) => {
                        let values = make(&Inputs::new(store, node, batch.inputs(call)));
                        let handle = store.insert(key, &values);
                        targets.push(pass.stage.then_some(handle));
                    }
                    None => {
                        at.push(targets.len());
                        targets.push(None);
                        wanted.push((key, (elements[index] * pass.words) as u32));
                    }
                }
            }
        }
        let mut handles = Vec::with_capacity(wanted.len());
        store.reserve_many(&wanted, &mut handles);
        for (at, handle) in at.into_iter().zip(handles) {
            targets[at] = Some(handle);
        }
        self.upload(store);
        let reachable = targets
            .iter()
            .flatten()
            .all(|target| self.reachable(target));
        if !reachable {
            for item in &batch.items {
                self.run_on_cpu(store, item);
            }
            return;
        }

        let stages = passes.iter().filter(|pass| pass.stage).count();
        let pipelines = &self.pipelines[node.id].as_ref().unwrap().pipelines;
        let level = &mut self.level;
        for (index, pass) in passes.iter().enumerate() {
            if pass.words_of.is_some() {
                continue;
            }
            let start = level.calls.len();
            let mut most = 0;
            for call in 0..batch.len() {
                let targets = &targets[call * count..][..count];
                for input in batch.inputs(call) {
                    level.calls.extend([input.page, input.offset, input.len]);
                }
                for (stage, handle) in passes.iter().zip(targets).filter(|(pass, _)| pass.stage) {
                    let handle = handle.expect("every stage has a place");
                    debug_assert!(stage.stage);
                    level.calls.extend([handle.page, handle.offset, handle.len]);
                }
                let target = targets[index].unwrap();
                let elements = batch.elements(call)[index];
                most = most.max(elements);
                level
                    .calls
                    .extend([target.page, target.offset, elements as u32]);
            }
            if most == 0 {
                level.calls.truncate(start);
                continue;
            }
            level.dispatches.push(Dispatch {
                step: index.min(stages) as u32,
                label: node.id,
                pipeline: pipelines[index]
                    .clone()
                    .expect("passes made on the GPU have a pipeline"),
                calls: start as u32..level.calls.len() as u32,
                groups: (
                    most.div_ceil(WORKGROUP_SIZE as usize) as u32,
                    batch.len() as u32,
                ),
            });
        }
        self.stats.gpu += batch.len();
    }

    fn timed_download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        let start = std::time::Instant::now();
        let submitted = self.phases.get("submit");
        self.download_untimed(store, keys);
        // What was recorded is handed over first, which counts as submitting.
        let submitting = self.phases.get("submit") - submitted;
        self.phases
            .add("download", start.elapsed().saturating_sub(submitting));
    }

    fn download_untimed(&mut self, store: &mut Store, keys: &[ContentKey]) {
        let remote: Vec<_> = keys
            .iter()
            .filter(|key| !store.is_resident(**key))
            .filter_map(|key| Some((*key, store.get(*key)?)))
            .collect();
        let size: u64 = remote.iter().map(|(_, handle)| handle.len as u64 * 4).sum();
        if size == 0 {
            return;
        }

        // What is to be read may not even be computed yet.
        self.hand_over();
        if self
            .readback
            .as_ref()
            .is_none_or(|readback| readback.size() < size)
        {
            self.readback = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Readback"),
                size: size.next_power_of_two(),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
            self.stats.buffers += 1;
        }
        let readback = self.readback.as_ref().unwrap();

        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut offset = 0;
        for (_, handle) in &remote {
            let bytes = handle.len as u64 * 4;
            let page = &self.pages[handle.page as usize];
            encoder.copy_buffer_to_buffer(page, handle.offset as u64 * 4, readback, offset, bytes);
            offset += bytes;
        }
        self.queue.submit([encoder.finish()]);
        self.stats.submits += 1;

        readback.map_async(wgpu::MapMode::Read, ..size, |result| {
            result.expect("the readback buffer is only used here")
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
        {
            let bytes = readback
                .get_mapped_range(..size)
                .expect("the buffer was mapped right above");
            // Mapped memory is only as aligned as the driver placed the
            // buffer: copied where that is less than a word needs.
            let copied: Vec<u32>;
            let words: &[u32] = match bytemuck::try_cast_slice(&bytes) {
                Ok(words) => words,
                Err(_) => {
                    copied = bytemuck::pod_collect_to_vec(&bytes);
                    &copied
                }
            };

            let mut offset = 0;
            for (key, handle) in &remote {
                store.fill(*key, &words[offset..offset + handle.len as usize]);
                offset += handle.len as usize;
                self.stats.downloads += 1;
            }
        }
        readback.unmap();
    }

    fn run_on_cpu(&mut self, store: &mut Store, item: &Work) {
        // A node on the CPU reads all of its inputs.
        self.download(store, &item.inputs);
        let start = std::time::Instant::now();
        self.cpu.execute(store, std::slice::from_ref(item));
        self.phases.since("cpu", start);
        self.stats.cpu += 1;
    }
}

impl Executor for GpuExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        if work.is_empty() {
            return;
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

        for level in levels {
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
        }
        // Handed over once the engine is done, see `Executor::submit`: work
        // after a join goes to the device together with what came before.
    }

    fn submit(&mut self) {
        self.hand_over();
    }

    /// Copies the pieces together on the device. Nothing is brought over.
    fn gather_pieces(&mut self, store: &mut Store, pieces: &[Piece], output: ContentKey) {
        let handles: Vec<_> = pieces
            .iter()
            .filter_map(|piece| Some((piece, store.get(piece.key)?)))
            .collect();
        let len: u32 = handles.iter().map(|(piece, _)| piece.len).sum();
        if len == 0 {
            store.insert(output, &[]);
            return;
        }
        let small = len as usize <= self.small_on_cpu
            && self.cpu_has(store, pieces.iter().map(|piece| piece.key));
        let target = (!small).then(|| store.reserve(output, len));
        // Values the CPU made are only in the store so far.
        self.upload(store);

        let reachable = self.bindless.is_some()
            && target.is_some_and(|target| self.reachable(&target))
            && handles.iter().all(|(_, handle)| self.reachable(handle));
        if !reachable {
            let keys: Vec<_> = pieces.iter().map(|piece| piece.key).collect();
            self.download(store, &keys);
            let mut words = Vec::with_capacity(len as usize);
            for (piece, handle) in &handles {
                let from = &store.words(*handle)[piece.start as usize..][..piece.len as usize];
                words.extend(from.iter().map(|word| piece.rebase(*word)));
            }
            store.insert(output, &words);
            return;
        }

        // A piece longer than one dispatch can reach is copied in parts.
        let max_groups = self.limits.max_compute_workgroups_per_dimension;
        let longest = max_groups * 64;
        let mut calls = Vec::new();
        let target = target.expect("reachable only with a place");
        let mut offset = target.offset;
        for (piece, handle) in handles.iter().filter(|(piece, _)| piece.len > 0) {
            let mut start = 0;
            while start < piece.len {
                let len = (piece.len - start).min(longest);
                calls.push([
                    handle.page,
                    handle.offset + piece.start + start,
                    len,
                    target.page,
                    offset,
                    piece.add,
                    piece.clamp,
                ]);
                offset += len;
                start += len;
            }
        }
        let pipeline = self.bindless.as_ref().unwrap().gather.clone();
        let max_rows = (CALL_WINDOW as usize / GATHER_CALL_WORDS).min(max_groups as usize);
        let mut level = std::mem::take(&mut self.level);
        for chunk in calls.chunks(max_rows) {
            let most = chunk.iter().map(|call| call[2]).max().unwrap_or(0);
            let start = level.calls.len() as u32;
            level.calls.extend(chunk.iter().flatten());
            level.dispatches.push(Dispatch {
                step: 0,
                label: "Oneiroi Gather",
                pipeline: pipeline.clone(),
                calls: start..level.calls.len() as u32,
                groups: (most.div_ceil(64), chunk.len() as u32),
            });
        }
        self.level = level;
        // Recorded with the other joins until whatever reads them comes,
        // in one pass: they do not overlap and only read what is made.
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.timed_download(store, keys);
    }
}

/// An [`Executor`] for when the graphics device only turns up later, as it
/// does inside a user interface which owns it.
///
/// Until a device is [attached](DeferredExecutor::attach) everything runs
/// on the CPU. Nothing is lost by that: what the CPU computed is uploaded
/// once the device is there.
#[derive(Default)]
pub struct DeferredExecutor {
    gpu: Option<GpuExecutor>,
    cpu: CpuExecutor,
}

impl DeferredExecutor {
    pub fn attach(&mut self, device: wgpu::Device, queue: wgpu::Queue) {
        let mut gpu = GpuExecutor::new(device, queue);
        gpu.set_tasks(self.cpu.tasks().clone());
        self.gpu = Some(gpu);
    }

    /// Where the CPU kernels split their work up, see [`CpuExecutor::set_tasks`].
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        if let Some(gpu) = &mut self.gpu {
            gpu.set_tasks(tasks.clone());
        }
        self.cpu.set_tasks(tasks);
    }

    pub fn gpu(&self) -> Option<&GpuExecutor> {
        self.gpu.as_ref()
    }

    pub fn gpu_mut(&mut self) -> Option<&mut GpuExecutor> {
        self.gpu.as_mut()
    }

    /// See [`GpuExecutor::take_phases`] and [`CpuExecutor::take_phases`].
    pub fn take_phases(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        match &mut self.gpu {
            Some(gpu) => gpu.take_phases(),
            None => self.cpu.take_phases(),
        }
    }
}

impl Executor for DeferredExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        match &mut self.gpu {
            Some(gpu) => gpu.execute(store, work),
            None => self.cpu.execute(store, work),
        }
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        if let Some(gpu) = &mut self.gpu {
            gpu.download(store, keys);
        }
    }

    fn submit(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            gpu.submit();
        }
    }

    fn gather_pieces(&mut self, store: &mut Store, pieces: &[Piece], output: ContentKey) {
        match &mut self.gpu {
            Some(gpu) => gpu.gather_pieces(store, pieces, output),
            None => self.cpu.gather_pieces(store, pieces, output),
        }
    }
}
