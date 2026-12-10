//! Draws values of the store as they are, without a mesh in between.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use glam::{Mat4, Vec3};
use oneiroi_core::{
    node::{Drawable, Topology},
    shader::{
        self, CULL_COUNT, CULL_DRAW, CULL_TASKS, CULL_WORDS, CullArgs, DrawArgs, FOLD,
        InstanceArgs, LodArgs, LodColors, LodMethod, LodShader, MAX_LOD_LEVEL, ShaderError,
    },
    store::Handle,
};

use crate::{
    background::{Background, PipelineCache},
    mesh::{depth_texture, restrict},
};

/// From where and how finely something is drawn.
/// What is drawn of instances besides the elements of their shape: the
/// rows, and the offsets of the groups of the shape, each in the buffer of
/// its page, and what is known of the shape.
#[derive(Debug, Clone, Copy)]
pub struct Instanced<'a> {
    pub rows: (&'a wgpu::Buffer, Handle),
    pub groups: (&'a wgpu::Buffer, Handle),
    /// A sphere around each group of the shape: center and radius, a
    /// negative radius for a group without anything in it.
    pub spheres: &'a [[f32; 4]],
    /// How many elements the shape has, and its longest group.
    pub elements: u32,
    pub slots: u32,
    /// Instances smaller than this many pixels across are left out.
    pub min_pixels: f32,
}

/// What is bound to the bindings of [`instanced_entries`].
fn instanced_bindings<'a>(
    rows: &'a wgpu::Buffer,
    groups: &'a wgpu::Buffer,
    args: &'a wgpu::Buffer,
    visible: &'a wgpu::Buffer,
) -> [wgpu::BindGroupEntry<'a>; 4] {
    [
        wgpu::BindGroupEntry {
            binding: 6,
            resource: visible.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: rows.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: groups.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: args.as_entire_binding(),
        },
    ]
}

/// The bindings a shader of instances has besides the others, see
/// [`shader::draw`].
fn instanced_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
) -> [wgpu::BindGroupLayoutEntry; 4] {
    [
        buffer(3, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(5, wgpu::BufferBindingType::Uniform),
        buffer(6, wgpu::BufferBindingType::Storage { read_only: true }),
    ]
}

/// Workgroups for `count` of something, `per` in each, as many in one
/// dimension as fit and the rest in the next: see [`FOLD`].
fn folded(count: u32, per: u32) -> (u32, u32) {
    let groups = count.div_ceil(per);
    (groups.min(FOLD), groups.div_ceil(FOLD))
}

/// The pipelines which find the instances worth drawing, see
/// [`shader::cull`]. The same for every type.
struct CullPipelines {
    layout: wgpu::BindGroupLayout,
    cull: wgpu::ComputePipeline,
    finish: wgpu::ComputePipeline,
}

impl CullPipelines {
    fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let wgsl = shader::cull().expect("the cull shader is valid, a test checks it");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Cull"),
            source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
        });
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Cull"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(1, wgpu::BufferBindingType::Uniform),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(3, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Cull"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&*wgsl, entry))),
            })
        };
        Self {
            cull: pipeline("cs_cull"),
            finish: pipeline("cs_finish"),
            layout,
        }
    }
}

/// What a view needs to cull instances: where the visible ones go, the
/// arguments of the draw after it, and the spheres around the shape.
struct Culling {
    uniform: wgpu::Buffer,
    spheres: wgpu::Buffer,
    visible: wgpu::Buffer,
    indirect: wgpu::Buffer,
}

impl Culling {
    fn new(device: &wgpu::Device) -> Self {
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Cull Args"),
                size: size_of::<CullArgs>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            spheres: Self::storage(device, "Oneiroi Spheres", 16),
            visible: Self::storage(device, "Oneiroi Visible", 4),
            indirect: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Indirect"),
                size: CULL_WORDS * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            }),
        }
    }

    fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Makes the buffers large enough for `rows` instances and `spheres`.
    fn fit(&mut self, device: &wgpu::Device, rows: u32, spheres: usize) {
        let visible = 4 * (1 + rows as u64);
        if self.visible.size() < visible {
            self.visible = Self::storage(device, "Oneiroi Visible", visible.next_power_of_two());
        }
        let spheres = 16 * spheres.max(1) as u64;
        if self.spheres.size() < spheres {
            self.spheres = Self::storage(device, "Oneiroi Spheres", spheres.next_power_of_two());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawView {
    pub view_projection: Mat4,
    /// Points from what is drawn towards the light.
    pub light: Vec3,
    pub color: Vec3,
    /// Steps along every element.
    pub rings: u32,
    /// Steps across every patch of a surface.
    pub sides: u32,
    /// Lets a surface choose its own steps by how large it appears. `rings`
    /// and `sides` are then only for what can not do that, like a line.
    pub auto: Option<AutoDetail>,
}

/// As much detail as there is to see: every patch of a surface gets steps
/// of about `pixels` on screen, and more of them as it comes closer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoDetail {
    /// How long a step should be on screen, in pixels.
    pub pixels: f32,
    /// A patch never gets more than `2^max_level` steps along a side.
    pub max_level: u32,
    /// The size in pixels of the area which is drawn into.
    pub viewport: (f32, f32),
    /// How the surfaces are coloured: by how fine they are drawn, or by
    /// what they are drawn in.
    pub colors: LodColors,
    /// Counts the triangles this makes, see [`DrawStage::triangles`].
    pub count: bool,
}

/// Which of the shaders of a type something is drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Fixed,
    Lod(LodMethod),
}

/// The pipeline of the shader `kind` of `drawable`, or why it has none.
fn compile(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
) -> Result<Pipeline, ShaderError> {
    let wgsl = match kind {
        Kind::Fixed => shader::draw(drawable).map(|shader| shader.wgsl),
        Kind::Lod(method) => shader::draw_lod(drawable, method).map(|shader| shader.wgsl),
    }?;
    try_build(device, format, cache, drawable, kind, &wgsl).map_err(|message| {
        ShaderError::Invalid {
            node: drawable.ty.name,
            message,
        }
    })
}

/// What [`DrawStage::compile_in_background`] compiles: a shader of a type,
/// or the culling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Job {
    Draw(&'static str, Kind),
    Cull,
}

enum Built {
    Draw(Result<Pipeline, ShaderError>),
    Cull(CullPipelines),
}

/// [`build`], or what the backend said when it refused the
/// shader. naga can be fine with a shader which the compiler of the
/// backend then refuses, which only shows here.
fn try_build(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
    wgsl: &str,
) -> Result<Pipeline, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let pipeline = build(device, format, cache, drawable, kind, wgsl);
    let errors = [
        pollster::block_on(validation.pop()),
        pollster::block_on(internal.pop()),
    ];
    match errors.into_iter().flatten().next() {
        Some(error) => Err(error.to_string()),
        None => Ok(pipeline),
    }
}

fn build(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
    wgsl: &str,
) -> Pipeline {
    let mesh = kind == Kind::Lod(LodMethod::MeshShader);
    let visibility = match mesh {
        true => wgpu::ShaderStages::TASK | wgpu::ShaderStages::MESH | wgpu::ShaderStages::FRAGMENT,
        false => wgpu::ShaderStages::VERTEX_FRAGMENT,
    };
    let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let mut entries = vec![
        buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(1, wgpu::BufferBindingType::Uniform),
    ];
    if drawable.ty.prototype.is_some() {
        entries.extend(instanced_entries(buffer));
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(drawable.ty.name),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(drawable.ty.name),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(drawable.ty.name),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let targets = [Some(wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let fragment = Some(wgpu::FragmentState {
        module: &module,
        entry_point: Some("fs_main"),
        targets: &targets,
        compilation_options: Default::default(),
    });
    let primitive = wgpu::PrimitiveState {
        topology: match drawable.topology {
            Topology::Surface => wgpu::PrimitiveTopology::TriangleList,
            Topology::Line => wgpu::PrimitiveTopology::LineList,
        },
        cull_mode: None,
        ..Default::default()
    };
    let depth_stencil = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Greater),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });

    // naga zeroes workgroup memory with an index of the invocation of
    // its own. In SPIR-V a mesh shader then has two of them, which is
    // invalid and makes some drivers lose the device. In HLSL it is the
    // other way round: without the zeroing the task shader uses the
    // index without declaring it. The shaders write all of the memory
    // before they read it, so it only has to be right for the backend.
    let unzeroed = wgpu::PipelineCompilationOptions {
        zero_initialize_workgroup_memory: device.adapter_info().backend != wgpu::Backend::Vulkan,
        ..Default::default()
    };
    let pipeline = if mesh {
        device.create_mesh_pipeline(&wgpu::MeshPipelineDescriptor {
            label: Some(drawable.ty.name),
            layout: Some(&pipeline_layout),
            task: Some(wgpu::TaskState {
                module: &module,
                entry_point: Some("ts_main"),
                compilation_options: unzeroed.clone(),
            }),
            mesh: wgpu::MeshState {
                module: &module,
                entry_point: Some("ms_main"),
                compilation_options: unzeroed,
            },
            fragment,
            primitive,
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: cache.map(|cache| cache.get((wgsl, format, "ms_main"))),
        })
    } else {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(drawable.ty.name),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment,
            primitive,
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: cache.map(|cache| cache.get((wgsl, format, "vs_main"))),
        })
    };
    let count = match kind {
        Kind::Lod(_) => Some(build_count(device, cache, drawable, &module)),
        Kind::Fixed => None,
    };
    Pipeline {
        pipeline,
        layout,
        count,
    }
}

fn build_count(
    device: &wgpu::Device,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    module: &wgpu::ShaderModule,
) -> (wgpu::ComputePipeline, wgpu::BindGroupLayout) {
    let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let mut entries = vec![
        buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(1, wgpu::BufferBindingType::Uniform),
        buffer(2, wgpu::BufferBindingType::Storage { read_only: false }),
    ];
    if drawable.ty.prototype.is_some() {
        entries.extend(instanced_entries(buffer));
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(drawable.ty.name),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(drawable.ty.name),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(drawable.ty.name),
        layout: Some(&pipeline_layout),
        module,
        entry_point: Some("cs_count"),
        compilation_options: Default::default(),
        // Its source is the one of the pipeline it counts for, whose key
        // already changes with it.
        cache: cache.map(|cache| cache.get((drawable.ty.name, "cs_count"))),
    });
    (pipeline, layout)
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// What counts the triangles of a surface which picks its own detail.
    count: Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>,
}

enum Draw {
    Vertices {
        vertices: u32,
        instances: u32,
    },
    /// One task shader for every few patches, folded.
    Tasks {
        groups: (u32, u32),
    },
    /// What the culling found worth drawing, with task shaders or without.
    Indirect {
        buffer: wgpu::Buffer,
        tasks: bool,
    },
}

/// How many patches counting goes over.
enum Counted<'a> {
    Patches(u32),
    /// As many as the culling found, from its indirect buffer.
    Culled(&'a wgpu::Buffer),
}

struct Prepared {
    key: (&'static str, Kind),
    bind_group: wgpu::BindGroup,
    draw: Draw,
}

/// Brings the number of triangles over from the device, without waiting
/// for it: what is read is what an earlier frame made.
struct Counter {
    buffer: wgpu::Buffer,
    readback: wgpu::Buffer,
    /// Set once `readback` can be read.
    ready: Arc<AtomicBool>,
    /// Whether `readback` is on its way, so it can not be used now.
    pending: bool,
    last: Option<u32>,
}

impl Counter {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 4,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            buffer: buffer(
                "Oneiroi Triangles",
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
            ),
            readback: buffer(
                "Oneiroi Triangles Readback",
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            ),
            ready: Arc::new(AtomicBool::new(false)),
            pending: false,
            last: None,
        }
    }

    /// Takes over what arrived since the last time.
    fn poll(&mut self, device: &wgpu::Device) -> Option<u32> {
        if self.pending {
            let _ = device.poll(wgpu::PollType::Poll);
            if self.ready.swap(false, Ordering::AcqRel) {
                if let Ok(bytes) = self.readback.get_mapped_range(..) {
                    self.last = Some(bytemuck::pod_read_unaligned(&bytes[..4]));
                }
                self.readback.unmap();
                self.pending = false;
            }
        }
        self.last
    }
}

/// What is drawn into one view.
struct View {
    uniform: wgpu::Buffer,
    lod_uniform: wgpu::Buffer,
    depth: wgpu::TextureView,
    prepared: Option<Prepared>,
    counter: Counter,
    /// The bind group of the last frame, and what it was made for. Pages
    /// and uniforms stay, so it can almost always be used again.
    bound: Option<(BindKey, wgpu::BindGroup)>,
    instance_uniform: wgpu::Buffer,
    culling: Option<Culling>,
}

/// What a bind group of a view is made of: the pipeline it is for, the
/// page it reads, and which of the two uniforms.
#[derive(Clone, PartialEq)]
struct BindKey {
    pipeline: (&'static str, Kind),
    page: wgpu::Buffer,
    lod: bool,
    /// The pages of the rows and of the offsets of instances, and where
    /// the visible ones are.
    instanced: Option<(wgpu::Buffer, wgpu::Buffer, wgpu::Buffer)>,
}

impl View {
    fn new(device: &wgpu::Device) -> Self {
        let uniform = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            uniform: uniform("Oneiroi Draw Args", size_of::<DrawArgs>() as u64),
            lod_uniform: uniform("Oneiroi Lod Args", size_of::<LodArgs>() as u64),
            instance_uniform: uniform("Oneiroi Instance Args", size_of::<InstanceArgs>() as u64),
            depth: depth_texture(device, (1, 1)),
            prepared: None,
            counter: Counter::new(device),
            bound: None,
            culling: None,
        }
    }
}

/// Draws the elements of a [`Drawable`] type straight out of the page they
/// are stored in. Every vertex is computed in the shader from the element
/// and the index it is drawn with, so nothing but the elements themselves
/// is ever stored or uploaded.
///
/// It can draw into several views, like a camera and the light of a
/// shadow. Every view reads the same elements, so what is drawn is made
/// once however many views look at it.
///
/// Like [`MeshPreview`](crate::MeshPreview) it draws on top of whatever
/// the target holds, brings its own depth buffer and expects reversed
/// depth.
pub struct DrawStage {
    format: wgpu::TextureFormat,
    /// By the name of the data type and the kind of shader. `None` when
    /// the shader is broken.
    pipelines: HashMap<(&'static str, Kind), Option<Pipeline>>,
    errors: Vec<ShaderError>,
    /// Whether the device can run task and mesh shaders.
    mesh_shaders: bool,
    views: Vec<View>,
    bind_groups: usize,
    cull: Option<CullPipelines>,
    /// The shaders still being compiled on another thread.
    background: Option<Background<Job, Built>>,
    cache: Option<PipelineCache>,
}

impl DrawStage {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        Self {
            format: surface_format.add_srgb_suffix(),
            pipelines: HashMap::new(),
            errors: Vec::new(),
            // `ONEIROI_MESH_SHADERS=off` draws with vertex shaders anyway.
            mesh_shaders: device
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER)
                && !std::env::var("ONEIROI_MESH_SHADERS")
                    .is_ok_and(|value| value.eq_ignore_ascii_case("off")),
            views: Vec::new(),
            bind_groups: 0,
            cull: None,
            background: None,
            cache: None,
        }
    }

    /// How many bind groups were made. While the same value is drawn from
    /// the same view, this does not grow.
    pub fn bind_groups(&self) -> usize {
        self.bind_groups
    }

    /// The types whose shader did not compile. They are not drawn.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }

    /// Whether surfaces which choose their own detail are drawn with task
    /// and mesh shaders. That is the case when the device has them.
    pub fn uses_mesh_shaders(&self) -> bool {
        self.mesh_shaders
    }

    /// Draws with vertex shaders only, also where there are mesh shaders.
    pub fn without_mesh_shaders(mut self) -> Self {
        self.mesh_shaders = false;
        self
    }

    /// Uses `cache` for every pipeline made from now on. See
    /// [`DrawStage::compile_in_background`] for when it is saved.
    pub fn use_pipeline_cache(&mut self, cache: PipelineCache) {
        self.cache = Some(cache);
    }

    /// Starts compiling the shaders of every one of `drawables` on another
    /// thread, `registry.drawables()` for all there are: first the culling
    /// and the ones of fixed steps, then the ones which pick their own
    /// detail. Call it once there is a device, before anything is drawn.
    /// Until a shader is ready a value is drawn with fixed steps instead,
    /// or not at all yet, but a frame never waits for the driver. The
    /// pipeline cache, if there is one, is saved once all are done.
    pub fn compile_in_background<'a>(
        &mut self,
        device: &wgpu::Device,
        drawables: impl IntoIterator<Item = &'a Drawable>,
    ) {
        self.wait_for_pipelines();
        let drawables: HashMap<&'static str, Drawable> = drawables
            .into_iter()
            .map(|drawable| (drawable.ty.name, *drawable))
            .collect();
        let lod = Kind::Lod(match self.mesh_shaders {
            true => LodMethod::MeshShader,
            false => LodMethod::VertexPulling,
        });
        let mut names: Vec<&'static str> = drawables.keys().copied().collect();
        names.sort_unstable();
        let surfaces = names
            .iter()
            .filter(|name| drawables[*name].topology == Topology::Surface);
        let jobs: Vec<Job> = (self.cull.is_none().then_some(Job::Cull).into_iter())
            .chain(names.iter().map(|name| Job::Draw(name, Kind::Fixed)))
            .chain(surfaces.map(|name| Job::Draw(name, lod)))
            .filter(|job| match job {
                Job::Draw(name, kind) => !self.pipelines.contains_key(&(*name, *kind)),
                Job::Cull => true,
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let (device, format, cache) = (device.clone(), self.format, self.cache.clone());
        let saved = self.cache.clone();
        self.background = Some(Background::spawn(
            "oneiroi shaders",
            jobs,
            move |job| match *job {
                Job::Draw(name, kind) => Built::Draw(compile(
                    &device,
                    format,
                    cache.as_ref(),
                    &drawables[name],
                    kind,
                )),
                Job::Cull => Built::Cull(CullPipelines::new(&device, cache.as_ref())),
            },
            move || {
                if let Some(cache) = saved {
                    cache.save_or_warn();
                }
            },
        ));
    }

    /// Whether shaders are still being compiled on another thread.
    pub fn compiling(&self) -> bool {
        self.background
            .as_ref()
            .is_some_and(|background| !background.is_done())
    }

    /// Waits until every shader being compiled on another thread is ready.
    pub fn wait_for_pipelines(&mut self) {
        if let Some(mut background) = self.background.take() {
            background.wait(|job, built| self.keep(job, built));
        }
    }

    fn is_pending(&self, job: Job) -> bool {
        self.background
            .as_ref()
            .is_some_and(|background| background.is_pending(&job))
    }

    fn receive_pipelines(&mut self) {
        let Some(mut background) = self.background.take() else {
            return;
        };
        background.receive(|job, built| self.keep(job, built));
        if !background.is_done() {
            self.background = Some(background);
        }
    }

    fn keep(&mut self, job: Job, built: Built) {
        match (job, built) {
            (Job::Draw(name, kind), Built::Draw(Ok(pipeline))) => {
                self.pipelines.insert((name, kind), Some(pipeline));
            }
            (Job::Draw(_, Kind::Lod(LodMethod::MeshShader)), Built::Draw(Err(error))) => {
                // Drawn with vertex shaders instead, which are compiled
                // where they are needed.
                eprintln!("oneiroi: drawing without mesh shaders: {error}");
                self.errors.push(error);
                self.mesh_shaders = false;
            }
            (Job::Draw(name, kind), Built::Draw(Err(error))) => {
                self.errors.push(error);
                self.pipelines.insert((name, kind), None);
            }
            (_, Built::Cull(cull)) => self.cull = Some(cull),
            (Job::Cull, Built::Draw(_)) => {
                unreachable!("the job of the culling builds the culling")
            }
        }
    }

    /// Draws nothing into any view until something is prepared again.
    pub fn clear(&mut self) {
        for view in &mut self.views {
            view.prepared = None;
        }
    }

    /// [`DrawStage::prepare_view`] for the first view.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        view: &DrawView,
    ) {
        self.prepare_view(0, device, queue, target_size, drawable, page, handle, view);
    }

    /// Call once per frame before [`DrawStage::render_view`], with the
    /// value to draw: `handle` says where its elements are inside `page`,
    /// the buffer which mirrors that page of the store. `target_size` is
    /// the size of the whole target in pixels. Views are numbered from 0.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        view: &DrawView,
    ) {
        self.prepare_any(
            index,
            device,
            queue,
            target_size,
            drawable,
            page,
            handle,
            None,
            view,
        );
    }

    /// [`DrawStage::prepare_view`] for instances, whose `drawable` is the
    /// one of their type: `page` and `handle` are where the elements of
    /// their shape are, `instanced` where the rows and the groups of the
    /// shape are. Every instance is drawn where it is, with the detail it
    /// needs there.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_instances_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        instanced: Instanced<'_>,
        view: &DrawView,
    ) {
        self.prepare_any(
            index,
            device,
            queue,
            target_size,
            drawable,
            page,
            handle,
            Some(instanced),
            view,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_any(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        instanced: Option<Instanced<'_>>,
        view: &DrawView,
    ) {
        self.receive_pipelines();
        while self.views.len() <= index {
            self.views.push(View::new(device));
        }
        let slot = &mut self.views[index];
        slot.prepared = None;
        let texture = slot.depth.texture();
        if (texture.width(), texture.height()) != (target_size.0.max(1), target_size.1.max(1)) {
            slot.depth = depth_texture(device, target_size);
        }

        // A surface picks its own detail if it is asked to, with mesh
        // shaders where the device has them.
        let auto = view.auto.filter(|_| drawable.topology == Topology::Surface);
        let kind = loop {
            let kind = match auto {
                Some(_) if self.mesh_shaders => Kind::Lod(LodMethod::MeshShader),
                Some(_) => Kind::Lod(LodMethod::VertexPulling),
                None => Kind::Fixed,
            };
            let key = (drawable.ty.name, kind);
            if self.pipelines.contains_key(&key) {
                break kind;
            }
            if self.is_pending(Job::Draw(key.0, kind)) {
                // While the shader which picks its own detail compiles, the
                // one of fixed steps draws, which is compiled first. Until
                // that one is there as well, nothing is drawn.
                if kind != Kind::Fixed && self.pipelines.contains_key(&(key.0, Kind::Fixed)) {
                    break Kind::Fixed;
                }
                return;
            }
            match compile(device, self.format, self.cache.as_ref(), drawable, kind) {
                Ok(pipeline) => {
                    self.pipelines.insert(key, Some(pipeline));
                    break kind;
                }
                // Where the backend can not take the mesh shaders, every
                // surface is drawn with vertex shaders instead.
                Err(error) if kind == Kind::Lod(LodMethod::MeshShader) => {
                    eprintln!("oneiroi: drawing without mesh shaders: {error}");
                    self.errors.push(error);
                    self.mesh_shaders = false;
                }
                Err(error) => {
                    self.errors.push(error);
                    self.pipelines.insert(key, None);
                    break kind;
                }
            }
        };
        if instanced.is_some() && self.cull.is_none() {
            if self.is_pending(Job::Cull) {
                return;
            }
            self.cull = Some(CullPipelines::new(device, self.cache.as_ref()));
        }
        let key = (drawable.ty.name, kind);
        let Some(pipeline) = &self.pipelines[&key] else {
            return;
        };
        let slot = &mut self.views[index];

        let instances = match &instanced {
            Some(instanced) => match instanced.slots {
                0 => 0,
                _ => instanced.rows.1.len / drawable.ty.words,
            },
            None => handle.len / drawable.ty.words,
        };
        if instances == 0 {
            return;
        }
        // Where the rows of instances and the groups of their shape are,
        // and where the culling puts the visible ones.
        let extra = instanced.map(|instanced| {
            let args = InstanceArgs {
                rows_offset: instanced.rows.1.offset,
                rows: instances,
                groups_offset: instanced.groups.1.offset,
                groups: instanced.groups.1.len,
                elements: instanced.elements,
                slots: instanced.slots,
                _padding: [0; 2],
            };
            queue.write_buffer(&slot.instance_uniform, 0, bytemuck::bytes_of(&args));
            let culling = slot.culling.get_or_insert_with(|| Culling::new(device));
            culling.fit(device, instances, instanced.spheres.len());
            (
                instanced.rows.0.clone(),
                instanced.groups.0.clone(),
                culling.visible.clone(),
            )
        });
        let view_projection = view.view_projection.to_cols_array_2d();
        let light = view.light.extend(0.0).to_array();
        let color = view.color.extend(1.0).to_array();

        let (uniform, mut draw, vertices, count) = match (kind, auto) {
            (Kind::Lod(method), Some(auto)) => {
                // Drawing the finest grid for every patch gets expensive
                // quickly, a mesh shader only makes what is needed.
                let max_level = auto.max_level.min(match method {
                    LodMethod::MeshShader => LodShader::MESH_MAX_LEVEL,
                    LodMethod::VertexPulling => MAX_LOD_LEVEL - 1,
                });
                let args = LodArgs {
                    view_projection,
                    light,
                    color,
                    viewport: [auto.viewport.0.max(1.0), auto.viewport.1.max(1.0)],
                    pixels: auto.pixels,
                    offset: handle.offset,
                    max_level,
                    debug: auto.colors.word(),
                    patches: instances,
                    _padding: 0,
                };
                queue.write_buffer(&slot.lod_uniform, 0, bytemuck::bytes_of(&args));
                let vertices = LodShader::vertices(max_level);
                let draw = match method {
                    LodMethod::MeshShader => Draw::Tasks {
                        groups: folded(instances, LodShader::TASK_GROUP),
                    },
                    LodMethod::VertexPulling => Draw::Vertices {
                        vertices,
                        instances,
                    },
                };
                (&slot.lod_uniform, draw, vertices, auto.count)
            }
            _ => {
                let (rings, sides) = (view.rings.max(1), view.sides.max(1));
                let args = DrawArgs {
                    view_projection,
                    light,
                    color,
                    offset: handle.offset,
                    rings,
                    sides,
                    _padding: 0,
                };
                queue.write_buffer(&slot.uniform, 0, bytemuck::bytes_of(&args));
                let vertices = match drawable.topology {
                    Topology::Surface => rings * sides * 6,
                    Topology::Line => rings * 2,
                };
                (
                    &slot.uniform,
                    Draw::Vertices {
                        vertices,
                        instances,
                    },
                    vertices,
                    false,
                )
            }
        };

        // Instances are culled first, and then drawn as many as are left.
        if let (Some(instanced), Some(culling), Some(cull)) = (instanced, &slot.culling, &self.cull)
        {
            let viewport = view
                .auto
                .map_or((target_size.0 as f32, target_size.1 as f32), |auto| {
                    auto.viewport
                });
            let args = CullArgs {
                view_projection,
                viewport: [viewport.0.max(1.0), viewport.1.max(1.0)],
                min_pixels: instanced.min_pixels,
                rows_offset: instanced.rows.1.offset,
                rows: instances,
                slots: instanced.slots,
                vertices,
                _padding: 0,
            };
            queue.write_buffer(&culling.uniform, 0, bytemuck::bytes_of(&args));
            if !instanced.spheres.is_empty() {
                queue.write_buffer(&culling.spheres, 0, bytemuck::cast_slice(instanced.spheres));
            }
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Cull"),
                layout: &cull.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: instanced.rows.0.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: culling.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: culling.spheres.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: culling.visible.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: culling.indirect.as_entire_binding(),
                    },
                ],
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Oneiroi Cull"),
            });
            encoder.clear_buffer(&culling.visible, 0, Some(4));
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Oneiroi Cull"),
                    timestamp_writes: None,
                });
                pass.set_bind_group(0, &bind_group, &[]);
                pass.set_pipeline(&cull.cull);
                let (x, y) = folded(instances, 64);
                pass.dispatch_workgroups(x, y, 1);
                pass.set_pipeline(&cull.finish);
                pass.dispatch_workgroups(1, 1, 1);
            }
            queue.submit([encoder.finish()]);
            draw = Draw::Indirect {
                buffer: culling.indirect.clone(),
                tasks: matches!(draw, Draw::Tasks { .. }),
            };
        }

        let counter = &mut slot.counter;
        if count
            && !counter.pending
            && let Some((pipeline, layout)) = &pipeline.count
        {
            let counted = match &slot.culling {
                Some(culling) if instanced.is_some() => Counted::Culled(&culling.indirect),
                _ => Counted::Patches(instances),
            };
            let extra = extra
                .as_ref()
                .map(|(rows, groups, visible)| (rows, groups, &slot.instance_uniform, visible));
            Self::count(
                device,
                queue,
                counter,
                pipeline,
                layout,
                page,
                &slot.lod_uniform,
                extra,
                counted,
            );
        }

        let bind_key = BindKey {
            pipeline: key,
            page: page.clone(),
            lod: std::ptr::eq(uniform, &slot.lod_uniform),
            instanced: extra.clone(),
        };
        let bind_group = match &slot.bound {
            Some((bound, bind_group)) if *bound == bind_key => bind_group.clone(),
            _ => {
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: page.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                ];
                if let Some((rows, groups, visible)) = &extra {
                    entries.extend(instanced_bindings(
                        rows,
                        groups,
                        &slot.instance_uniform,
                        visible,
                    ));
                }
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(key.0),
                    layout: &pipeline.layout,
                    entries: &entries,
                });
                self.bind_groups += 1;
                slot.bound = Some((bind_key, bind_group.clone()));
                bind_group
            }
        };
        slot.prepared = Some(Prepared {
            key,
            bind_group,
            draw,
        });
    }

    /// Counts the triangles of what is prepared, on the device.
    #[allow(clippy::too_many_arguments)]
    fn count(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        counter: &mut Counter,
        pipeline: &wgpu::ComputePipeline,
        layout: &wgpu::BindGroupLayout,
        page: &wgpu::Buffer,
        uniform: &wgpu::Buffer,
        instanced: Option<(&wgpu::Buffer, &wgpu::Buffer, &wgpu::Buffer, &wgpu::Buffer)>,
        counted: Counted<'_>,
    ) {
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: page.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: counter.buffer.as_entire_binding(),
            },
        ];
        if let Some((rows, groups, args, visible)) = instanced {
            entries.extend(instanced_bindings(rows, groups, args, visible));
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Count"),
            layout,
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&counter.buffer, 0, None);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Count"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            match counted {
                Counted::Patches(patches) => {
                    let (x, y) = folded(patches, LodShader::COUNT_GROUP);
                    pass.dispatch_workgroups(x, y, 1);
                }
                Counted::Culled(indirect) => {
                    pass.dispatch_workgroups_indirect(indirect, CULL_COUNT * 4)
                }
            }
        }
        encoder.copy_buffer_to_buffer(&counter.buffer, 0, &counter.readback, 0, 4);
        queue.submit([encoder.finish()]);

        let ready = counter.ready.clone();
        counter
            .readback
            .map_async(wgpu::MapMode::Read, .., move |result| {
                ready.store(result.is_ok(), Ordering::Release);
            });
        counter.pending = true;
    }

    /// How many triangles a view got the last time they were counted.
    /// They are counted when a view is prepared with [`AutoDetail::count`],
    /// and arrive some frames later without anybody waiting for them.
    pub fn triangles(&mut self, device: &wgpu::Device, index: usize) -> Option<u32> {
        self.views.get_mut(index)?.counter.poll(device)
    }

    /// [`DrawStage::render_view`] for the first view.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        self.render_view(0, encoder, target, bounds);
    }

    /// Draws what was prepared for a view into `bounds` (x, y, width,
    /// height in pixels) of `target`, or all of it.
    pub fn render_view(
        &self,
        index: usize,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        let Some(view) = self.views.get(index) else {
            return;
        };
        let Some(prepared) = &view.prepared else {
            return;
        };
        let Some(Some(pipeline)) = self.pipelines.get(&prepared.key) else {
            return;
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Oneiroi Draw Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !restrict(&mut pass, &view.depth, bounds) {
            return;
        }

        draw(&mut pass, pipeline, prepared);
    }

    /// Draws what was prepared for every view into `bounds` of `target`,
    /// in one pass with the depth of the first view: values seen from the
    /// same camera, which hide each other where they should.
    pub fn render_all(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        let Some(first) = self.views.first() else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Oneiroi Draw All Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &first.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !restrict(&mut pass, &first.depth, bounds) {
            return;
        }
        for view in &self.views {
            let Some(prepared) = &view.prepared else {
                continue;
            };
            if let Some(Some(pipeline)) = self.pipelines.get(&prepared.key) {
                draw(&mut pass, pipeline, prepared);
            }
        }
    }
}

/// Draws what was prepared for a view into a pass which is begun already.
fn draw(pass: &mut wgpu::RenderPass<'_>, pipeline: &Pipeline, prepared: &Prepared) {
    pass.set_pipeline(&pipeline.pipeline);
    pass.set_bind_group(0, &prepared.bind_group, &[]);
    match &prepared.draw {
        Draw::Vertices {
            vertices,
            instances,
        } => pass.draw(0..*vertices, 0..*instances),
        Draw::Tasks { groups } => pass.draw_mesh_tasks(groups.0, groups.1, 1),
        Draw::Indirect {
            buffer,
            tasks: true,
        } => pass.draw_mesh_tasks_indirect(buffer, CULL_TASKS * 4),
        Draw::Indirect {
            buffer,
            tasks: false,
        } => pass.draw_indirect(buffer, CULL_DRAW * 4),
    }
}
