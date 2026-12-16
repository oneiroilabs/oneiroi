//! Draws values of the store as they are, without a mesh in between.

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use glam::{Mat4, Vec3};
use oneiroi_core::{
    node::{Drawable, Topology},
    shader::{
        self, CULL_DRAW, CULL_WORDS, CullArgs, DrawArgs, FOLD, InstanceArgs, LOD_BUCKETS,
        LOD_CLEARED, LOD_DRAW_ARGS, LOD_LOOK_ARGS, LOD_RECORD_WORDS, LOD_SCATTER_ARGS,
        LOD_SPLIT_ARGS, LOD_STATE_WORDS, LOD_TASK_ARGS, LOD_TRIANGLES, LOD_TURNED_AWAY,
        LOD_VIEWS_WORDS, LodArgs, LodColors, LodMethod, LodShader, MAX_LOD_LEVEL, ShaderError,
        eye_of, lod_bucket_vertices,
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

/// How many records the LOD prepass has for the pieces of patches which
/// are cut, besides the one every patch has.
const LOD_EXTRA_RECORDS: u32 = 1 << 16;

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
    /// What `spheres` holds, so they are only uploaded when they change.
    uploaded: Vec<[f32; 4]>,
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
            uploaded: Vec::new(),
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
            self.uploaded.clear();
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
    /// A piece of a patch never gets more than `2^max_level` steps along a
    /// side. Where a patch needs more and its type allows it, it is cut
    /// into pieces, see [`Drawable::split`].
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
    let (wgsl, prepass) = match kind {
        Kind::Fixed => shader::draw(drawable).map(|shader| (shader.wgsl, None)),
        Kind::Lod(method) => shader::draw_lod(drawable, method).map(|shader| {
            let prepass = match prepass_views(device) {
                Some(_) => shader.prepass,
                None => shader.prepass_alone,
            };
            (shader.wgsl, Some(prepass))
        }),
    }?;
    try_build(
        device,
        format,
        cache,
        drawable,
        kind,
        &wgsl,
        prepass.as_deref(),
    )
    .map_err(|message| ShaderError::Invalid {
        node: drawable.ty.name,
        message,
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
    prepass: Option<&str>,
) -> Result<Pipeline, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let pipeline = build(device, format, cache, drawable, kind, wgsl, prepass);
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
    prepass: Option<&str>,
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
    // What the prepass found, only read.
    if let Kind::Lod(_) = kind {
        entries.extend(lod_entries(buffer, true));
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
                buffers: match kind {
                    Kind::Lod(LodMethod::VertexPulling) => &BUCKET_VERTEX_LAYOUT,
                    _ => &[],
                },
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
    let lod = prepass.map(|prepass| LodPipelines {
        prepass: Prepass::new(device, cache, drawable, prepass),
    });
    Pipeline {
        pipeline,
        layout,
        lod,
    }
}

/// The bindings of what the LOD prepass finds, see [`LodShader`]: written
/// by the prepass, read by the draw.
fn lod_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
    read_only: bool,
) -> [wgpu::BindGroupLayoutEntry; 3] {
    let storage = wgpu::BufferBindingType::Storage { read_only };
    [buffer(7, storage), buffer(8, storage), buffer(9, storage)]
}

/// The pipelines of the LOD prepass of a type, see [`LodShader`].
struct Prepass {
    layout: wgpu::BindGroupLayout,
    /// How many views one dispatch goes over at most: the elements of
    /// each binding array, or `None` where there are none and it goes over
    /// one view at a time.
    views: Option<u32>,
    split_args: wgpu::ComputePipeline,
    split: wgpu::ComputePipeline,
    split_done: wgpu::ComputePipeline,
    look: wgpu::ComputePipeline,
    buckets: wgpu::ComputePipeline,
    scatter: wgpu::ComputePipeline,
}

impl Prepass {
    fn new(
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        drawable: &Drawable,
        wgsl: &str,
    ) -> Self {
        let views = prepass_views(device);
        let array = views.and_then(NonZeroU32::new);
        let entry = |binding, read_only, count| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                // Without binding arrays the arguments are uniforms, as in
                // the draw.
                ty: match (binding, array) {
                    (1 | 5, None) => wgpu::BufferBindingType::Uniform,
                    _ => wgpu::BufferBindingType::Storage { read_only },
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count,
        };
        let mut entries = vec![entry(0, true, None), entry(1, true, array)];
        if drawable.ty.prototype.is_some() {
            entries.extend([3, 4, 5, 6].map(|binding| entry(binding, true, array)));
        }
        entries.extend([7, 8, 9].map(|binding| entry(binding, false, array)));
        entries.push(entry(10, false, None));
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
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((wgsl, entry))),
            })
        };
        Self {
            views,
            split_args: pipeline("cs_split_args"),
            split: pipeline("cs_split"),
            split_done: pipeline("cs_split_done"),
            look: pipeline("cs_look"),
            buckets: pipeline("cs_buckets"),
            scatter: pipeline("cs_scatter"),
            layout,
        }
    }
}

/// How many views one dispatch of the LOD prepass goes over at most, each
/// with an element of each of the 8 binding arrays. `None` where the
/// device has no binding arrays: then it goes over one at a time.
fn prepass_views(device: &wgpu::Device) -> Option<u32> {
    let views = device.limits().max_binding_array_elements_per_shader_stage / 8;
    (device.features().contains(crate::FEATURES) && views > 0).then_some(views.min(32))
}

/// What a surface which picks its own detail has besides its draw.
struct LodPipelines {
    prepass: Prepass,
}

/// What a view needs for the LOD prepass: the records, the sorted list,
/// the state, and where the workgroups which go over the records are
/// copied to.
struct LodBuffers {
    records: wgpu::Buffer,
    order: wgpu::Buffer,
    state: wgpu::Buffer,
}

impl LodBuffers {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            records: Self::storage(device, "Oneiroi Lod Records", 4 * LOD_RECORD_WORDS),
            order: Self::storage(device, "Oneiroi Lod Order", 4),
            state: buffer(
                "Oneiroi Lod State",
                4 * LOD_STATE_WORDS,
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
            ),
        }
    }

    fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }

    /// Makes the buffers large enough for `records`.
    fn fit(&mut self, device: &wgpu::Device, records: u32) {
        let records = (records.max(1) as u64).next_power_of_two();
        if self.order.size() < 4 * records {
            self.records = Self::storage(
                device,
                "Oneiroi Lod Records",
                4 * LOD_RECORD_WORDS * records,
            );
            self.order = Self::storage(device, "Oneiroi Lod Order", 4 * records);
        }
    }

    fn buffers(&self) -> [&wgpu::Buffer; 3] {
        [&self.records, &self.order, &self.state]
    }

    fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        [
            wgpu::BindGroupEntry {
                binding: 7,
                resource: self.records.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: self.order.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: self.state.as_entire_binding(),
            },
        ]
    }
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// What a surface which picks its own detail has besides.
    lod: Option<LodPipelines>,
}

enum Draw {
    Vertices {
        vertices: u32,
        instances: u32,
    },
    /// What the culling found worth drawing.
    Indirect {
        buffer: wgpu::Buffer,
    },
    /// What the LOD prepass sorted, drawn with task shaders.
    Tasks {
        state: wgpu::Buffer,
    },
    /// What the LOD prepass sorted, a multi draw of every bucket, which
    /// learn which bucket they are of from `vertices`, see
    /// [`lod_bucket_vertices`].
    Buckets {
        state: wgpu::Buffer,
        vertices: wgpu::Buffer,
    },
}

struct Prepared {
    key: (&'static str, Kind),
    bind_group: wgpu::BindGroup,
    draw: Draw,
    /// Compute work handed over right before the draw.
    work: Work,
}

/// What a view computes before it is drawn: the culling of instances
/// and the LOD prepass. It is handed over for all views together, once a
/// frame, right before the draw, see [`DrawStage::submit_work`].
struct Work {
    /// The bind group of the culling and how many instances it goes over.
    cull: Option<(wgpu::BindGroup, u32)>,
    /// What the LOD prepass of the view binds.
    prepass: Option<ViewPrepass>,
    /// Whether the counts of the prepass are copied for the CPU this frame.
    count: bool,
}

/// What the LOD prepass of a view binds, see [`LodShader`]: the page,
/// which all views of a dispatch share, and an element of each binding
/// array. Those are its [`LodArgs`], for instances the page of the rows,
/// the one of the offsets of the groups, the [`InstanceArgs`] and where
/// the visible ones are, and then the records, the sorted list and the
/// state.
struct ViewPrepass {
    page: wgpu::Buffer,
    buffers: Vec<wgpu::Buffer>,
}

/// The views of a type which go through the LOD prepass together, each
/// step of all of them a single dispatch, and what they share. Kept from
/// one frame to the next while the same views go through it.
struct PrepassGroup {
    key: (&'static str, Kind),
    page: wgpu::Buffer,
    /// What each of the views binds, see [`ViewPrepass`].
    views: Vec<Vec<wgpu::Buffer>>,
    bind_group: wgpu::BindGroup,
    /// How many workgroups each step takes, [`LOD_VIEWS_WORDS`].
    args: wgpu::Buffer,
    /// The same, copied before each step which is dispatched from it: one
    /// buffer can not be written by a dispatch and say how large it is at
    /// the same time.
    dispatch: wgpu::Buffer,
}

impl PrepassGroup {
    fn new(
        device: &wgpu::Device,
        prepass: &Prepass,
        key: (&'static str, Kind),
        page: &wgpu::Buffer,
        views: &[&ViewPrepass],
    ) -> Self {
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 4 * LOD_VIEWS_WORDS,
                usage,
                mapped_at_creation: false,
            })
        };
        let args = buffer(
            "Oneiroi Lod Views",
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let dispatch = buffer(
            "Oneiroi Lod Dispatch",
            wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
        );
        // The bindings of the arrays, in the order of `ViewPrepass::buffers`.
        let bindings: &[u32] = match views[0].buffers.len() {
            4 => &[1, 7, 8, 9],
            _ => &[1, 3, 4, 5, 6, 7, 8, 9],
        };
        let arrays: Vec<Vec<wgpu::BufferBinding>> = (0..bindings.len())
            .map(|at| {
                views
                    .iter()
                    .map(|view| view.buffers[at].as_entire_buffer_binding())
                    .collect()
            })
            .collect();
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: page.as_entire_binding(),
        }];
        entries.extend(bindings.iter().zip(&arrays).map(|(&binding, array)| {
            wgpu::BindGroupEntry {
                binding,
                resource: match prepass.views {
                    Some(_) => wgpu::BindingResource::BufferArray(array),
                    None => wgpu::BindingResource::Buffer(array[0].clone()),
                },
            }
        }));
        entries.push(wgpu::BindGroupEntry {
            binding: 10,
            resource: args.as_entire_binding(),
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Lod Prepass"),
            layout: &prepass.layout,
            entries: &entries,
        });
        Self {
            key,
            page: page.clone(),
            views: views.iter().map(|view| view.buffers.clone()).collect(),
            bind_group,
            args,
            dispatch,
        }
    }

    fn is_for(
        &self,
        key: (&'static str, Kind),
        page: &wgpu::Buffer,
        views: &[&ViewPrepass],
    ) -> bool {
        self.key == key
            && self.page == *page
            && self.views.len() == views.len()
            && self.views.iter().zip(views).all(|(a, b)| *a == b.buffers)
    }
}

/// Brings what the prepass of every view counted over from the device,
/// without waiting for it: what is read is what an earlier frame made. One
/// buffer for all views, mapped at most once at a time.
struct Counts {
    /// [`COUNTED_WORDS`] for every view, by its index.
    readback: wgpu::Buffer,
    /// Set by the device once `readback` can be read.
    ready: Arc<AtomicBool>,
    /// Set when a draw copied into `readback`, so the next frame maps it.
    copied: AtomicBool,
    /// Whether `readback` is mapped or on its way, so it can not be used.
    pending: bool,
    /// The views which copy into `readback`, by their index.
    marked: Vec<bool>,
    /// What was last read, by the index of the view.
    last: Vec<Option<Counted>>,
}

/// What the prepass counted, see [`DrawStage::triangles`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counted {
    triangles: u32,
    turned_away: u32,
}

/// The words of the state from [`LOD_TRIANGLES`] to [`LOD_TURNED_AWAY`],
/// which [`Counts`] reads back.
const COUNTED_WORDS: u64 = LOD_TURNED_AWAY - LOD_TRIANGLES + 1;

impl Counts {
    fn new(device: &wgpu::Device, views: usize) -> Self {
        Self {
            readback: Self::readback(device, views),
            ready: Arc::new(AtomicBool::new(false)),
            copied: AtomicBool::new(false),
            pending: false,
            marked: Vec::new(),
            last: Vec::new(),
        }
    }

    fn readback(device: &wgpu::Device, views: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Counts Readback"),
            size: COUNTED_WORDS * 4 * views.max(1) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// How many views fit into `readback`.
    fn views(&self) -> usize {
        (self.readback.size() / (COUNTED_WORDS * 4)) as usize
    }

    /// Whether a draw may copy into `readback` now.
    fn free(&self) -> bool {
        !self.pending && !self.copied.load(Ordering::Acquire)
    }

    /// Maps what the last frame copied and takes over what arrived. The
    /// device calls back when a frame is handed over, so this never polls.
    fn receive(&mut self) {
        if self.copied.swap(false, Ordering::AcqRel) {
            let ready = self.ready.clone();
            self.readback
                .map_async(wgpu::MapMode::Read, .., move |result| {
                    ready.store(result.is_ok(), Ordering::Release);
                });
            self.pending = true;
        }
        if self.pending && self.ready.swap(false, Ordering::AcqRel) {
            if let Ok(bytes) = self.readback.get_mapped_range(..) {
                let words: &[u32] = bytemuck::cast_slice(&bytes[..]);
                let (counted, _) = words.as_chunks::<{ COUNTED_WORDS as usize }>();
                self.last.resize(self.marked.len(), None);
                for ((last, marked), counted) in self.last.iter_mut().zip(&self.marked).zip(counted)
                {
                    if *marked {
                        *last = Some(Counted {
                            triangles: counted[0],
                            turned_away: counted[(LOD_TURNED_AWAY - LOD_TRIANGLES) as usize],
                        });
                    }
                }
            }
            self.readback.unmap();
            self.pending = false;
            self.marked.fill(false);
        }
    }

    /// Makes room for `views`, once nothing is on its way.
    fn fit(&mut self, device: &wgpu::Device, views: usize) {
        if self.free() && self.views() < views {
            self.readback = Self::readback(device, views.next_power_of_two());
        }
    }

    /// Whether view `index` copies what it counts this frame, and marks it
    /// if so.
    fn mark(&mut self, index: usize) -> bool {
        if !self.free() || index >= self.views() {
            return false;
        }
        if self.marked.len() <= index {
            self.marked.resize(index + 1, false);
        }
        self.marked[index] = true;
        true
    }

    fn last(&self, index: usize) -> Option<Counted> {
        self.last.get(index).copied().flatten()
    }
}

/// What is drawn into one view.
struct View {
    uniform: wgpu::Buffer,
    lod_uniform: wgpu::Buffer,
    /// Shared with every view of the same size: each pass clears it first.
    depth: wgpu::TextureView,
    prepared: Option<Prepared>,
    /// The bind group of the culling of the last frame, and the buffers
    /// it was made for: the page of the rows, the spheres and where the
    /// visible ones go.
    cull_bound: Option<([wgpu::Buffer; 3], wgpu::BindGroup)>,
    /// The bind group of the last frame, and what it was made for. Pages
    /// and uniforms stay, so it can almost always be used again.
    bound: Option<(BindKey, wgpu::BindGroup)>,
    instance_uniform: wgpu::Buffer,
    culling: Option<Culling>,
    lod: Option<LodBuffers>,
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
    /// The records of the prepass, which are made anew with the sorted
    /// list when they grow.
    records: Option<wgpu::Buffer>,
}

impl View {
    fn new(device: &wgpu::Device, depth: wgpu::TextureView) -> Self {
        // The LOD prepass reads the uniforms as storage buffers, out of a
        // binding array of all views, see [`LodShader`].
        let uniform = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            uniform: uniform("Oneiroi Draw Args", size_of::<DrawArgs>() as u64),
            lod_uniform: uniform("Oneiroi Lod Args", size_of::<LodArgs>() as u64),
            instance_uniform: uniform("Oneiroi Instance Args", size_of::<InstanceArgs>() as u64),
            depth,
            prepared: None,
            cull_bound: None,
            bound: None,
            culling: None,
            lod: None,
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
    /// The depth buffers of the views, by their size.
    depths: Vec<((u32, u32), wgpu::TextureView)>,
    /// What the prepass of every view counted.
    counts: Counts,
    bind_groups: usize,
    cull: Option<CullPipelines>,
    /// The shaders still being compiled on another thread.
    background: Option<Background<Job, Built>>,
    cache: Option<PipelineCache>,
    /// The vertex buffer of every multi draw of buckets, made once.
    bucket_vertices: Option<wgpu::Buffer>,
    /// The device and queue views are prepared with, which the work of
    /// the views is handed over to.
    gpu: Option<(wgpu::Device, wgpu::Queue)>,
    /// The views which went through the LOD prepass together last time.
    prepass_groups: Mutex<Vec<PrepassGroup>>,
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
            depths: Vec::new(),
            counts: Counts::new(device, 1),
            bind_groups: 0,
            cull: None,
            background: None,
            cache: None,
            bucket_vertices: None,
            gpu: None,
            prepass_groups: Mutex::new(Vec::new()),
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

    /// Compiles `job` next, if it was not started yet.
    fn hurry(&self, job: Job) {
        if let Some(background) = &self.background {
            background.hurry(&job);
        }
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
        if self.gpu.is_none() {
            self.gpu = Some((device.clone(), queue.clone()));
        }
        self.counts.receive();
        self.counts.fit(device, index + 1);
        let size = (target_size.0.max(1), target_size.1.max(1));
        while self.views.len() <= index {
            let depth = self.depth(device, size);
            self.views.push(View::new(device, depth));
        }
        self.views[index].prepared = None;
        let texture = self.views[index].depth.texture();
        if (texture.width(), texture.height()) != size {
            self.views[index].depth = self.depth(device, size);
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
                // What is on screen is compiled before everything else: the
                // shader of fixed steps, then the one which picks its own
                // detail.
                self.hurry(Job::Draw(key.0, kind));
                self.hurry(Job::Draw(key.0, Kind::Fixed));
                // While the shader which picks its own detail compiles, the
                // one of fixed steps draws. Until that one is there as well,
                // nothing is drawn.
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
                self.hurry(Job::Cull);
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

        // How many patches there can be, each with a record of its own.
        let capacity = instanced.map_or(instances, |instanced| instances * instanced.slots);
        let (uniform, mut draw, vertices, count) = match (kind, auto) {
            (Kind::Lod(method), Some(auto)) => {
                // What one task workgroup asks of mesh shaders has to fit
                // into its payload.
                let max_level = auto.max_level.min(match method {
                    LodMethod::MeshShader => LodShader::MESH_MAX_LEVEL,
                    LodMethod::VertexPulling => MAX_LOD_LEVEL,
                });
                // Room for the pieces of patches which are cut: a patch
                // which has none left stays whole.
                let (extra, max_split) = match drawable.split {
                    true => (LOD_EXTRA_RECORDS, LodShader::MAX_SPLIT),
                    false => (0, 1),
                };
                let args = LodArgs {
                    view_projection,
                    light,
                    color,
                    eye: eye_of(view.view_projection),
                    viewport: [auto.viewport.0.max(1.0), auto.viewport.1.max(1.0)],
                    pixels: auto.pixels,
                    offset: handle.offset,
                    max_level,
                    debug: auto.colors.word(),
                    patches: instances,
                    capacity,
                    extra,
                    max_split,
                    _padding: [0; 2],
                };
                queue.write_buffer(&slot.lod_uniform, 0, bytemuck::bytes_of(&args));
                let buffers = slot.lod.get_or_insert_with(|| LodBuffers::new(device));
                buffers.fit(device, capacity + extra);
                let state = buffers.state.clone();
                let draw = match method {
                    LodMethod::MeshShader => Draw::Tasks { state },
                    LodMethod::VertexPulling => Draw::Buckets {
                        state,
                        vertices: self
                            .bucket_vertices
                            .get_or_insert_with(|| bucket_vertices(device))
                            .clone(),
                    },
                };
                (&slot.lod_uniform, draw, 0, auto.count)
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
        let mut cull = None;
        if let (Some(instanced), Some(culling), Some(pipelines)) =
            (instanced, &mut slot.culling, &self.cull)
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
            // The shape of instances seldom changes while they are drawn.
            if !instanced.spheres.is_empty() && culling.uploaded != instanced.spheres {
                queue.write_buffer(&culling.spheres, 0, bytemuck::cast_slice(instanced.spheres));
                culling.uploaded.clear();
                culling.uploaded.extend_from_slice(instanced.spheres);
            }
            let key = [
                instanced.rows.0.clone(),
                culling.spheres.clone(),
                culling.visible.clone(),
            ];
            let bind_group = match &slot.cull_bound {
                Some((bound, bind_group)) if *bound == key => bind_group.clone(),
                _ => {
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Oneiroi Cull"),
                        layout: &pipelines.layout,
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
                    self.bind_groups += 1;
                    slot.cull_bound = Some((key, bind_group.clone()));
                    bind_group
                }
            };
            cull = Some((bind_group, instances));
            if let Draw::Vertices { .. } = draw {
                draw = Draw::Indirect {
                    buffer: culling.indirect.clone(),
                };
            }
        }

        let lod = pipeline.lod.as_ref().zip(slot.lod.as_ref());
        let bind_key = BindKey {
            pipeline: key,
            page: page.clone(),
            lod: std::ptr::eq(uniform, &slot.lod_uniform),
            instanced: extra.clone(),
            records: lod.map(|(_, buffers)| buffers.records.clone()),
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
                if let Some((_, buffers)) = lod {
                    entries.extend(buffers.entries());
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

        // Which pieces every patch is cut into, how fine each is drawn and
        // which are seen, sorted into buckets: recorded with the draw.
        let prepass = lod.map(|(_, buffers)| {
            let mut bound = vec![slot.lod_uniform.clone()];
            if let Some((rows, groups, visible)) = &extra {
                bound.extend([
                    rows.clone(),
                    groups.clone(),
                    slot.instance_uniform.clone(),
                    visible.clone(),
                ]);
            }
            bound.extend(buffers.buffers().map(Clone::clone));
            ViewPrepass {
                page: page.clone(),
                buffers: bound,
            }
        });
        let count = prepass.is_some() && count && self.counts.mark(index);
        self.views[index].prepared = Some(Prepared {
            key,
            bind_group,
            draw,
            work: Work {
                cull,
                prepass,
                count,
            },
        });
    }

    /// A depth buffer of `size`, the same for every view of that size.
    fn depth(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        if let Some((_, depth)) = self.depths.iter().find(|(of, _)| *of == size) {
            return depth.clone();
        }
        // Sizes no view has anymore are let go.
        let views = &self.views;
        self.depths.retain(|(of, _)| {
            views.iter().any(|view| {
                let texture = view.depth.texture();
                (texture.width(), texture.height()) == *of
            })
        });
        let depth = depth_texture(device, size);
        self.depths.push((size, depth.clone()));
        depth
    }

    /// Hands over what views compute before they are drawn, in a command
    /// buffer of its own, before the draw is recorded: the culling of all
    /// of them in one pass, then the steps of their LOD prepass, each step
    /// of all of them in one pass, and the copies of what they counted.
    ///
    /// Not into the encoder of the draw: on an RX 7800 XT (Vulkan, AMD
    /// driver) task and mesh shaders in the same command buffer as the
    /// prepass sometimes saw it unfinished, and whole values went missing
    /// for a frame. Barriers which name the task and mesh stages did not
    /// help, a submission of its own does.
    fn submit_work<'a>(&self, views: impl Iterator<Item = (usize, &'a View)> + Clone) {
        let Some((device, queue)) = &self.gpu else {
            return;
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Oneiroi Views Work"),
        });
        if self.record_work(&mut encoder, views) {
            queue.submit([encoder.finish()]);
        }
    }

    /// Records the work of [`DrawStage::submit_work`], and whether there
    /// was any.
    fn record_work<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        views: impl Iterator<Item = (usize, &'a View)> + Clone,
    ) -> bool {
        let work = views.filter_map(|(index, view)| {
            let prepared = view.prepared.as_ref()?;
            let pipeline = self.pipelines.get(&prepared.key)?.as_ref()?;
            Some((index, view, prepared, pipeline))
        });
        let culled = work.clone().filter_map(|(_, view, prepared, _)| {
            let (bind_group, instances) = prepared.work.cull.as_ref()?;
            Some((view.culling.as_ref()?, bind_group, *instances))
        });
        let mut recorded = false;
        if let Some(pipelines) = &self.cull
            && culled.clone().next().is_some()
        {
            recorded = true;
            for (culling, _, _) in culled.clone() {
                encoder.clear_buffer(&culling.visible, 0, Some(4));
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Cull"),
                timestamp_writes: None,
            });
            for (_, bind_group, instances) in culled {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&pipelines.cull);
                let (x, y) = folded(instances, 64);
                pass.dispatch_workgroups(x, y, 1);
                pass.set_pipeline(&pipelines.finish);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }

        let prepasses = work.filter_map(|(index, view, prepared, pipeline)| {
            let bound = prepared.work.prepass.as_ref()?;
            let buffers = view.lod.as_ref()?;
            let prepass = &pipeline.lod.as_ref()?.prepass;
            Some((index, prepared, prepass, buffers, bound))
        });
        if prepasses.clone().next().is_none() {
            return recorded;
        }
        // The views of a type which read the same page go through each
        // step together, as many as the binding arrays hold at a time.
        let mut together: Vec<((&'static str, Kind), &Prepass, Vec<&ViewPrepass>)> = Vec::new();
        for (_, prepared, prepass, _, bound) in prepasses.clone() {
            match together.iter_mut().find(|(key, prepass, views)| {
                *key == prepared.key
                    && views[0].page == bound.page
                    && (views.len() as u32) < prepass.views.unwrap_or(1)
            }) {
                Some((_, _, views)) => views.push(bound),
                None => together.push((prepared.key, prepass, vec![bound])),
            }
        }
        let groups = {
            let Some((device, _)) = &self.gpu else {
                return recorded;
            };
            let mut cached = self
                .prepass_groups
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut kept = Vec::with_capacity(together.len());
            for (key, prepass, views) in &together {
                let page = &views[0].page;
                let group = match cached
                    .iter()
                    .position(|group| group.is_for(*key, page, views))
                {
                    Some(at) => cached.swap_remove(at),
                    None => PrepassGroup::new(device, prepass, *key, page, views),
                };
                kept.push((
                    *prepass,
                    views.len() as u32,
                    group.bind_group.clone(),
                    group.args.clone(),
                    group.dispatch.clone(),
                ));
                cached.push(group);
            }
            // What no view went through this time is let go.
            let first = cached.len() - kept.len();
            cached.drain(..first);
            kept
        };

        for (_, _, _, buffers, _) in prepasses.clone() {
            encoder.clear_buffer(
                &buffers.state,
                LOD_CLEARED.start * 4,
                Some((LOD_CLEARED.end - LOD_CLEARED.start) * 4),
            );
        }
        for (_, _, _, args, _) in &groups {
            encoder.clear_buffer(args, 0, None);
        }
        let copy_args = |encoder: &mut wgpu::CommandEncoder| {
            for (_, _, _, args, dispatch) in &groups {
                encoder.copy_buffer_to_buffer(args, 0, dispatch, 0, LOD_VIEWS_WORDS * 4);
            }
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split Args"),
                timestamp_writes: None,
            });
            for (prepass, views, bind_group, _, _) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.split_args);
                pass.dispatch_workgroups(1, 1, *views);
            }
        }
        copy_args(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split"),
                timestamp_writes: None,
            });
            for (prepass, views, bind_group, _, dispatch) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.split);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SPLIT_ARGS * 4);
                pass.set_pipeline(&prepass.split_done);
                pass.dispatch_workgroups(1, 1, *views);
            }
        }
        copy_args(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Look"),
                timestamp_writes: None,
            });
            for (prepass, views, bind_group, _, dispatch) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.look);
                pass.dispatch_workgroups_indirect(dispatch, LOD_LOOK_ARGS * 4);
                pass.set_pipeline(&prepass.buckets);
                pass.dispatch_workgroups(1, 1, *views);
                pass.set_pipeline(&prepass.scatter);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SCATTER_ARGS * 4);
            }
        }
        let mut copied = false;
        for (index, prepared, _, buffers, _) in prepasses {
            if prepared.work.count && index < self.counts.views() {
                encoder.copy_buffer_to_buffer(
                    &buffers.state,
                    LOD_TRIANGLES * 4,
                    &self.counts.readback,
                    index as u64 * COUNTED_WORDS * 4,
                    COUNTED_WORDS * 4,
                );
                copied = true;
            }
        }
        if copied {
            self.counts.copied.store(true, Ordering::Release);
        }
        true
    }

    /// Maps what the last frame counted and takes over what arrived since.
    /// Preparing a view does this as well.
    pub fn receive_counts(&mut self) {
        self.counts.receive();
    }

    /// Whether what was counted is still on its way to the CPU: once this
    /// is false after [`DrawStage::receive_counts`], [`DrawStage::triangles`]
    /// tells what the last frame counted.
    pub fn counting(&self) -> bool {
        !self.counts.free()
    }

    /// How many triangles a view got the last time they were counted.
    /// They are counted when a view is prepared with [`AutoDetail::count`],
    /// and arrive some frames later without anybody waiting for them.
    pub fn triangles(&self, index: usize) -> Option<u32> {
        Some(self.counts.last(index)?.triangles)
    }

    /// How many triangles the pieces in view of a view would have had
    /// which face away from it, counted with [`DrawStage::triangles`].
    /// They are not drawn, and not among those, unless the colours are
    /// [`LodColors::Facing`].
    pub fn turned_away(&self, index: usize) -> Option<u32> {
        Some(self.counts.last(index)?.turned_away)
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
        self.submit_work(std::iter::once((index, view)));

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
        self.submit_work(self.views.iter().enumerate());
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

/// Which bucket a vertex of a multi draw of buckets is of, and which of its
/// vertices, see [`lod_bucket_vertices`].
const BUCKET_VERTEX_LAYOUT: [Option<wgpu::VertexBufferLayout<'static>>; 1] =
    [Some(wgpu::VertexBufferLayout {
        array_stride: 4,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 0,
            shader_location: 0,
        }],
    })];

/// The buffer of [`lod_bucket_vertices`].
fn bucket_vertices(device: &wgpu::Device) -> wgpu::Buffer {
    let vertices = lod_bucket_vertices();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Oneiroi Lod Bucket Vertices"),
        size: (vertices.len() * 4) as u64,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: true,
    });
    buffer
        .slice(..)
        .get_mapped_range_mut()
        .expect("it is mapped at creation")
        .copy_from_slice(bytemuck::cast_slice(&vertices));
    buffer.unmap();
    buffer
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
        Draw::Indirect { buffer } => pass.draw_indirect(buffer, CULL_DRAW * 4),
        Draw::Tasks { state } => pass.draw_mesh_tasks_indirect(state, LOD_TASK_ARGS * 4),
        // Every bucket a draw of its own, most of them without anything in
        // it, handed over at once.
        Draw::Buckets { state, vertices } => {
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.multi_draw_indirect(state, LOD_DRAW_ARGS * 4, LOD_BUCKETS as u32);
        }
    }
}
