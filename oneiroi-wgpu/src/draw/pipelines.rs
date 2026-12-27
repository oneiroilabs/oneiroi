//! The pipelines of the shaders of a type, and compiling them on another
//! thread.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use oneiroi_core::{
    background::Background,
    material::{Faces, MaterialSettings},
    node::{Drawable, Topology},
    wgsl::ShaderError,
};
use oneiroi_shaders::{
    DrawMaterial, IMAGE_SLOTS_BINDING, Images, LodColors, LodMethod, MATERIAL_BINDING,
    MATERIAL_PAGE_SLOTS, MATERIAL_PAGE_SLOTS_BINDING, OwnValues, QUAD_BINDING, draws_quads,
    lod_corners, lod_indices,
};

use super::{
    DrawStage,
    cull::CullPipelines,
    lod::{LodPipelines, Prepass, lod_entries, prepass_views},
    occlusion::OcclusionJob,
    prepare::Preparing,
    references::reference_entries,
    scatter::ScatterPipelines,
};
use crate::{background::PipelineCache, images::materials_layout};

/// Which of the shaders of a type something is drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Fixed,
    Lod(LodMethod),
    /// [`Kind::Lod`] with the back of everything drawn as well, for
    /// [`LodColors::Facing`].
    /// Compiled once it is asked for, never with a material.
    LodBothSides(LodMethod),
}

impl Kind {
    /// How it picks its own detail, if it does.
    pub(super) fn lod(self) -> Option<LodMethod> {
        match self {
            Self::Fixed => None,
            Self::Lod(method) | Self::LodBothSides(method) => Some(method),
        }
    }
}

/// The pipeline of the shader `kind` of `drawable`, or why it has none.
pub(super) fn compile(
    device: &wgpu::Device,
    target: Target,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
) -> Result<Pipeline, ShaderError> {
    let (wgsl, prepass) = match kind.lod() {
        None => oneiroi_shaders::draw(drawable).map(|shader| (shader.wgsl, None)),
        Some(method) => oneiroi_shaders::draw_lod(drawable, method).map(|shader| {
            let prepass = match prepass_views(device) {
                Some(_) => shader.prepass,
                None => shader.prepass_alone,
            };
            (shader.wgsl, Some(prepass))
        }),
    }?;
    try_build(
        device,
        target,
        cache,
        drawable,
        kind,
        &wgsl,
        Variant::Default(prepass.as_deref()),
        match kind {
            Kind::Lod(_) => Faces::Front,
            Kind::Fixed | Kind::LodBothSides(_) => Faces::Both,
        },
        None,
    )
    .map_err(|message| ShaderError::Invalid {
        node: drawable.ty.name,
        message,
    })
}

/// A pipeline which draws a type without a material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct DrawKey {
    /// The name of the type.
    pub(super) ty: &'static str,
    /// See [`Drawable::placed`].
    pub(super) placed: bool,
    pub(super) kind: Kind,
}

impl DrawKey {
    pub(super) fn new(drawable: &Drawable, kind: Kind) -> Self {
        Self {
            ty: drawable.ty.name,
            placed: drawable.placed,
            kind,
        }
    }
}

/// A pipeline which draws a type with a material. Materials of the same
/// structure share it, whatever their values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct MaterialKey {
    pub(super) draw: DrawKey,
    /// The [structure](oneiroi_core::material::Generated::structure) of
    /// the material, or [`OPAQUE_DEPTH`].
    pub(super) structure: u64,
    pub(super) pass: Pass,
    /// How images are got at, which changes the layout.
    pub(super) images: Images,
    /// What of the material each value has of its own, see
    /// [`Places::own_values`](super::Places::own_values): reading it costs every pixel more.
    pub(super) own_values: OwnValues,
    /// The [`HostLight::id`] of what lights it, 0 for nothing and for depth.
    pub(super) host: u64,
}

impl MaterialKey {
    /// Whether it reads values and images: all but the depth which every
    /// opaque material shares do.
    pub(super) fn reads_material(&self) -> bool {
        self.structure != OPAQUE_DEPTH
    }
}

/// The structure of the depth pipeline every opaque material of a type
/// shares: it draws the type without a material.
pub(super) const OPAQUE_DEPTH: u64 = 0;

/// What a pipeline of a material draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Pass {
    /// Its colour, lit.
    Color,
    /// Only its depth, for a shadow map: with holes for a mask.
    Depth,
}

/// What lights materials, for them to look like everything else whoever draws
/// brings: see [`DrawStage::use_host_light`].
#[derive(Clone)]
pub struct HostLight {
    /// See [`HOST_LIGHT_GROUPS`](oneiroi_shaders::HOST_LIGHT_GROUPS).
    wgsl: Arc<str>,
    /// What it binds in those groups.
    layouts: Vec<wgpu::BindGroupLayout>,
    id: u64,
}

impl HostLight {
    /// The light `wgsl` computes from what is bound with `layouts`, see
    /// [`HOST_LIGHT_GROUPS`](oneiroi_shaders::HOST_LIGHT_GROUPS) for both: one layout
    /// for each of the groups it needs, from the first on.
    pub fn new(wgsl: Arc<str>, layouts: Vec<wgpu::BindGroupLayout>) -> Self {
        let mut hasher = DefaultHasher::new();
        debug_assert!(layouts.len() <= oneiroi_shaders::HOST_LIGHT_GROUPS.len());
        (&wgsl, &layouts).hash(&mut hasher);
        // 0 is no light.
        let id = hasher.finish().max(1);
        Self { wgsl, layouts, id }
    }

    /// The same for the same light.
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// What a pipeline of a material is compiled from.
#[derive(Clone)]
pub(super) struct MaterialJob {
    pub(super) key: MaterialKey,
    pub(super) drawable: Drawable,
    pub(super) wgsl: std::sync::Arc<str>,
    pub(super) settings: MaterialSettings,
    /// How many values and images it reads.
    pub(super) values: u32,
    pub(super) textures: u32,
    pub(super) images: Images,
    /// What lights it, `None` for its own colour.
    pub(super) host: Option<HostLight>,
}

impl PartialEq for MaterialJob {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for MaterialJob {}

impl std::hash::Hash for MaterialJob {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

/// The pipeline `job` asks for. It has no prepass of its own: what it
/// draws is sorted by the prepass of the pipeline of its type without a
/// material, which only knows the material by the faces it has.
pub(super) fn compile_material(
    device: &wgpu::Device,
    target: Target,
    cache: Option<&PipelineCache>,
    job: &MaterialJob,
) -> Result<Pipeline, ShaderError> {
    let MaterialKey {
        draw: DrawKey { kind, .. },
        structure,
        pass,
        ..
    } = job.key;
    let material = DrawMaterial {
        wgsl: &job.wgsl,
        settings: job.settings,
        values: job.values,
        textures: job.textures,
        images: job.images,
        own_values: job.key.own_values,
        host: job.host.as_ref().map(|host| &*host.wgsl),
    };
    // Images bound with every draw are bindings of their own.
    let slots = match job.images {
        Images::Bindless => 0,
        Images::Slots => job.textures,
    };
    let variant = match (pass, structure) {
        (Pass::Color, _) => Variant::Material(job.images, slots),
        (Pass::Depth, OPAQUE_DEPTH) => Variant::OpaqueDepth,
        (Pass::Depth, _) => Variant::MaskDepth(job.images, slots),
    };
    let wgsl = match (kind.lod(), variant) {
        (None, Variant::OpaqueDepth) => {
            oneiroi_shaders::draw(&job.drawable).map(|shader| shader.wgsl)
        }
        (Some(method), Variant::OpaqueDepth) => {
            oneiroi_shaders::draw_lod(&job.drawable, method).map(|shader| shader.wgsl)
        }
        (None, _) => {
            oneiroi_shaders::draw_with(&job.drawable, Some(material)).map(|shader| shader.wgsl)
        }
        (Some(method), _) => oneiroi_shaders::draw_lod_with(&job.drawable, method, material),
    }?;
    // The depth of opaque materials is shared by those of either faces.
    let faces = match (kind, variant) {
        (Kind::Fixed | Kind::LodBothSides(_), _) | (_, Variant::OpaqueDepth) => Faces::Both,
        (Kind::Lod(_), _) => job.settings.faces,
    };
    try_build(
        device,
        target,
        cache,
        &job.drawable,
        kind,
        &wgsl,
        variant,
        faces,
        job.host.as_ref(),
    )
    .map_err(|message| ShaderError::Invalid {
        node: job.drawable.ty.name,
        message,
    })
}

/// Pipelines which every [`DrawStage`] made with them shares, so that each
/// is compiled once however many stages draw with it, like the previews
/// of several windows. Only for stages on one device which draw into the
/// same format.
///
/// A pipeline is also what a driver compiles further when it first runs,
/// and some do that again for every new pipeline of the same shader, WARP
/// for one, at up to a minute each for the largest shaders.
#[derive(Clone, Default)]
pub struct SharedPipelines(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// What the stages draw into, set by the first which compiles.
    target: OnceLock<Target>,
    draw: Once<DrawKey, Result<Pipeline, ShaderError>>,
    materials: Once<MaterialKey, Result<Pipeline, ShaderError>>,
    cull: OnceLock<CullPipelines>,
    scatter: Once<&'static str, Result<ScatterPipelines, ShaderError>>,
}

impl SharedPipelines {
    fn of(&self, target: Target) -> &Shared {
        let used = *self.0.target.get_or_init(|| target);
        assert_eq!(
            used, target,
            "stages which share their pipelines draw into the same format"
        );
        &self.0
    }
}

/// What is made once for each key, on whichever thread asks for it first.
struct Once<K, T>(Mutex<HashMap<K, Arc<OnceLock<T>>>>);

impl<K, T> Default for Once<K, T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Eq + Hash, T: Clone> Once<K, T> {
    /// What there is for `key`, made with `make` if nobody did yet. Only who
    /// asks for the same key waits for that: different ones are made at the
    /// same time, by as many threads as ask.
    fn get(&self, key: K, make: impl FnOnce() -> T) -> T {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let one = all.entry(key).or_default().clone();
        // Not held while it is made.
        drop(all);
        one.get_or_init(make).clone()
    }
}

/// Where a stage gets its pipelines: its own, or [`SharedPipelines`].
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) target: Target,
    pub(super) cache: Option<&'a PipelineCache>,
    pub(super) shared: Option<&'a SharedPipelines>,
}

impl Source<'_> {
    /// [`compile`], or what was compiled for another stage.
    pub(super) fn draw(
        self,
        device: &wgpu::Device,
        drawable: &Drawable,
        kind: Kind,
    ) -> Result<Pipeline, ShaderError> {
        let Some(shared) = self.shared else {
            return compile(device, self.target, self.cache, drawable, kind);
        };
        let make = || compile(device, self.target, self.cache, drawable, kind);
        let shared = shared.of(self.target);
        shared.draw.get(DrawKey::new(drawable, kind), make)
    }

    /// [`compile_material`], or what was compiled for another stage.
    pub(super) fn material(
        self,
        device: &wgpu::Device,
        job: &MaterialJob,
    ) -> Result<Pipeline, ShaderError> {
        let Some(shared) = self.shared else {
            return compile_material(device, self.target, self.cache, job);
        };
        let make = || compile_material(device, self.target, self.cache, job);
        shared.of(self.target).materials.get(job.key, make)
    }

    pub(super) fn cull(self, device: &wgpu::Device) -> CullPipelines {
        let Some(shared) = self.shared else {
            return CullPipelines::new(device, self.cache);
        };
        let make = || CullPipelines::new(device, self.cache);
        shared.of(self.target).cull.get_or_init(make).clone()
    }

    pub(super) fn scatter(
        self,
        device: &wgpu::Device,
        source: &Drawable,
    ) -> Result<ScatterPipelines, ShaderError> {
        let Some(shared) = self.shared else {
            return ScatterPipelines::new(device, self.cache, source);
        };
        let make = || ScatterPipelines::new(device, self.cache, source);
        shared.of(self.target).scatter.get(source.ty.name, make)
    }
}

/// What a stage draws into, which its pipelines are made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Target {
    pub(super) format: wgpu::TextureFormat,
    /// How many samples a pixel has.
    pub(super) samples: u32,
}

/// What [`DrawStage::compile_in_background`] compiles: a shader of a type,
/// or the culling. What leaves out what is hidden is compiled once something needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Job {
    Draw(DrawKey),
    Cull,
    Occlusion(OcclusionJob),
}

pub(super) enum Built {
    Draw(Result<Pipeline, ShaderError>),
    Cull(CullPipelines),
    /// It is with the culling already.
    Occlusion,
}

/// Which pipeline of a type [`build`] makes.
#[derive(Clone, Copy)]
enum Variant<'a> {
    /// The one without a material, and the prepass of those which pick
    /// their own detail.
    Default(Option<&'a str>),
    /// One of a material, with its values besides: how it gets at its
    /// images, and how many it binds with every draw.
    Material(Images, u32),
    /// Only the depth of a type, for every material which is no mask.
    OpaqueDepth,
    /// Only the depth of a mask, with its holes: its values, images and
    /// `fs_depth`.
    MaskDepth(Images, u32),
}

/// [`build`], or what the backend said when it refused the
/// shader. naga can be fine with a shader which the compiler of the
/// backend then refuses, which only shows here.
fn try_build(
    device: &wgpu::Device,
    target: Target,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
    wgsl: &str,
    variant: Variant<'_>,
    faces: Faces,
    host: Option<&HostLight>,
) -> Result<Pipeline, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let pipeline = build(
        device, target, cache, drawable, kind, wgsl, variant, faces, host,
    );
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
    target: Target,
    cache: Option<&PipelineCache>,
    drawable: &Drawable,
    kind: Kind,
    wgsl: &str,
    variant: Variant<'_>,
    faces: Faces,
    host: Option<&HostLight>,
) -> Pipeline {
    let mesh = kind.lod() == Some(LodMethod::MeshShader);
    let visibility = match mesh {
        true => wgpu::ShaderStages::TASK | wgpu::ShaderStages::MESH | wgpu::ShaderStages::FRAGMENT,
        false => wgpu::ShaderStages::VERTEX_FRAGMENT,
    };
    // Storage buffers of the shape are read where it is drawn, never by
    // fragments: a device has as few as 8 for each stage, and fragments
    // need theirs for the material and its light.
    let shape = visibility - wgpu::ShaderStages::FRAGMENT;
    let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: match ty {
            wgpu::BufferBindingType::Uniform => visibility,
            wgpu::BufferBindingType::Storage { .. } => shape,
        },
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
        entries.extend(reference_entries(buffer));
    }
    // What the prepass found, only read.
    if kind.lod().is_some() {
        entries.extend(lod_entries(buffer, true));
    }
    if kind
        .lod()
        .is_some_and(|method| draws_quads(drawable, method))
    {
        entries.push(wgpu::BindGroupLayoutEntry {
            visibility: shape,
            ..buffer(QUAD_BINDING, wgpu::BufferBindingType::Uniform)
        });
    }
    // The values and images of the material, only for its fragments.
    if let Variant::Material(access, slots) | Variant::MaskDepth(access, slots) = variant {
        entries.push(wgpu::BindGroupLayoutEntry {
            visibility: wgpu::ShaderStages::FRAGMENT,
            ..buffer(
                MATERIAL_BINDING,
                wgpu::BufferBindingType::Storage { read_only: true },
            )
        });
        // The pages its values are in, unless they are all in the group
        // of all materials.
        if access == Images::Slots {
            entries.extend(
                (0..MATERIAL_PAGE_SLOTS).map(|slot| wgpu::BindGroupLayoutEntry {
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ..buffer(
                        MATERIAL_PAGE_SLOTS_BINDING + slot,
                        wgpu::BufferBindingType::Storage { read_only: true },
                    )
                }),
            );
        }
        entries.extend((0..slots).map(|slot| wgpu::BindGroupLayoutEntry {
            binding: IMAGE_SLOTS_BINDING + slot,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }));
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(drawable.ty.name),
        entries: &entries,
    });
    // A material reads its images with the samplers there, also for its holes.
    let materials = match variant {
        Variant::Material(access, _) | Variant::MaskDepth(access, _) => {
            Some(materials_layout(device, access))
        }
        Variant::Default(_) | Variant::OpaqueDepth => None,
    };
    let mut groups = vec![Some(&layout), materials.as_ref()];
    if let Some(host) = host {
        groups.extend(host.layouts.iter().map(Some));
    }
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(drawable.ty.name),
        bind_group_layouts: &groups,
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(drawable.ty.name),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let targets = [Some(wgpu::ColorTargetState {
        format: target.format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let (entry, targets): (_, &[_]) = match variant {
        Variant::Default(_) | Variant::Material(..) => (Some("fs_main"), &targets),
        Variant::OpaqueDepth => (None, &[]),
        Variant::MaskDepth(..) => (Some("fs_depth"), &[]),
    };
    let fragment = entry.map(|entry| wgpu::FragmentState {
        module: &module,
        entry_point: Some(entry),
        targets,
        compilation_options: Default::default(),
    });
    // What only draws depth draws it for a shadow map: pushed a little
    // farther from the sun, more so where the surface is steep to it, so
    // that a surface does not shadow itself.
    let (bias, tag) = match variant {
        Variant::Default(_) | Variant::Material(..) => (wgpu::DepthBiasState::default(), "color"),
        Variant::OpaqueDepth | Variant::MaskDepth(..) => (
            wgpu::DepthBiasState {
                constant: -2,
                slope_scale: -2.0,
                clamp: 0.0,
            },
            "depth",
        ),
    };
    let primitive = wgpu::PrimitiveState {
        topology: match drawable.topology {
            Topology::Surface => wgpu::PrimitiveTopology::TriangleList,
            Topology::Line => wgpu::PrimitiveTopology::LineList,
        },
        // What picks its own detail draws triangles which go around
        // against the clock where their front is seen, see `lod_mirrored`.
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: match faces {
            Faces::Front => Some(wgpu::Face::Back),
            Faces::Both => None,
        },
        // What is between a sun and what its shadow map covers casts a shadow
        // into it all the same.
        unclipped_depth: tag == "depth"
            && device
                .features()
                .contains(wgpu::Features::DEPTH_CLIP_CONTROL),
        ..Default::default()
    };
    let depth_stencil = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Greater),
        stencil: wgpu::StencilState::default(),
        bias,
    });

    // The shadow map has a sample for each texel, whatever the target has.
    let multisample = wgpu::MultisampleState {
        count: match targets.is_empty() {
            true => 1,
            false => target.samples,
        },
        ..Default::default()
    };

    // naga zeroes workgroup memory with an index of the invocation of
    // its own. In SPIR-V a mesh shader then has two of them, which is
    // invalid and makes some drivers lose the device. In HLSL it is the
    // other way round: without the zeroing the shader uses the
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
            // The prepass already lays out what every mesh shader draws.
            task: None,
            mesh: wgpu::MeshState {
                module: &module,
                entry_point: Some("ms_main"),
                compilation_options: unzeroed,
            },
            fragment,
            primitive,
            depth_stencil,
            multisample,
            multiview: None,
            cache: cache.map(|cache| cache.get((wgsl, target, "ms_main", tag, faces))),
        })
    } else {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(drawable.ty.name),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: match kind {
                    Kind::Lod(LodMethod::VertexPulling)
                    | Kind::LodBothSides(LodMethod::VertexPulling) => &CORNER_LAYOUT,
                    _ => &[],
                },
                compilation_options: Default::default(),
            },
            fragment,
            primitive,
            depth_stencil,
            multisample,
            multiview_mask: None,
            cache: cache.map(|cache| cache.get((wgsl, target, "vs_main", tag, faces))),
        })
    };
    let lod = match variant {
        Variant::Default(Some(prepass)) => Some(LodPipelines {
            prepass: Prepass::new(device, cache, drawable, prepass),
        }),
        Variant::Default(None)
        | Variant::Material(..)
        | Variant::OpaqueDepth
        | Variant::MaskDepth(..) => None,
    };
    Pipeline {
        pipeline,
        layout,
        lod,
    }
}

#[derive(Clone)]
pub(super) struct Pipeline {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) layout: wgpu::BindGroupLayout,
    /// What a surface which picks its own detail has besides.
    pub(super) lod: Option<LodPipelines>,
}

/// Which draw a vertex of a multi draw of buckets is of, and which corner of its
/// cells, see [`lod_corners`].
const CORNER_LAYOUT: [Option<wgpu::VertexBufferLayout<'static>>; 1] =
    [Some(wgpu::VertexBufferLayout {
        array_stride: 4,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 0,
            shader_location: 0,
        }],
    })];

/// The corners and triangles of every multi draw of buckets, see [`lod_corners`]
/// and [`lod_indices`].
#[derive(Clone)]
pub(super) struct GridBuffers {
    pub(super) corners: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
}

impl GridBuffers {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let buffer = |label, contents: &[u8], usage| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: contents.len() as u64,
                usage,
                mapped_at_creation: true,
            });
            buffer
                .slice(..)
                .get_mapped_range_mut()
                .expect("it is mapped at creation")
                .copy_from_slice(contents);
            buffer.unmap();
            buffer
        };
        let (corners, indices) = (lod_corners(), lod_indices());
        Self {
            corners: buffer(
                "Oneiroi Lod Corners",
                bytemuck::cast_slice(&corners),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: buffer(
                "Oneiroi Lod Indices",
                bytemuck::cast_slice(&indices),
                wgpu::BufferUsages::INDEX,
            ),
        }
    }
}

impl DrawStage {
    /// Which shader a view is drawn with: one which picks its own detail if
    /// it is asked to, with mesh shaders where the device has them. While
    /// that one compiles, the one of fixed steps draws, and until that is
    /// there as well, `None` does.
    pub(super) fn pick_kind(&mut self, preparing: &Preparing<'_>) -> Option<Kind> {
        let (device, drawable) = (preparing.device, &preparing.drawable);
        let colors = preparing.auto().map(|auto| auto.colors);
        loop {
            let method = self.lod_method(drawable.ty.prototype.is_some());
            let kind = match colors {
                Some(LodColors::Facing) => Kind::LodBothSides(method),
                Some(LodColors::Shaded | LodColors::Detail | LodColors::Meshlets) => {
                    Kind::Lod(method)
                }
                None => Kind::Fixed,
            };
            let key = DrawKey::new(drawable, kind);
            if self.pipelines.contains_key(&key) {
                return Some(kind);
            }
            if self.is_pending(Job::Draw(key)) {
                // What is on screen is compiled before everything else: the
                // shader of fixed steps, then the one which picks its own
                // detail.
                let fixed = DrawKey {
                    kind: Kind::Fixed,
                    ..key
                };
                self.hurry(Job::Draw(key));
                self.hurry(Job::Draw(fixed));
                // So is its material, at the same time and not only once these
                // are there.
                if !self.has_slices(preparing.index)
                    && let Some(pass) = self.material_pass(preparing, kind)
                {
                    self.material_pipeline(preparing, kind, pass);
                }
                // While the shader which picks its own detail compiles, the
                // one of fixed steps draws. Until that one is there as well,
                // nothing is drawn.
                if kind != Kind::Fixed && self.pipelines.contains_key(&fixed) {
                    return Some(Kind::Fixed);
                }
                return None;
            }
            // What was not known to be drawn when the others were compiled is not
            // waited for either.
            if self.drawables.contains_key(key.ty) && kind != Kind::LodBothSides(method) {
                let fixed = DrawKey {
                    kind: Kind::Fixed,
                    ..key
                };
                let missing = [fixed, key].into_iter();
                let missing = missing.filter(|key| !self.pipelines.contains_key(key));
                self.queue_draws(device, missing.map(Job::Draw).collect());
                continue;
            }
            match self.source().draw(device, drawable, kind) {
                Ok(pipeline) => {
                    self.pipelines.insert(key, Some(pipeline));
                    return Some(kind);
                }
                // Where the backend can not take the mesh shaders, every
                // surface is drawn with vertex shaders instead.
                Err(error) if kind.lod() == Some(LodMethod::MeshShader) => {
                    eprintln!("oneiroi: drawing without mesh shaders: {error}");
                    self.errors.push(error);
                    self.mesh_shaders = false;
                }
                Err(error) => {
                    self.errors.push(error);
                    self.pipelines.insert(key, None);
                    return Some(kind);
                }
            }
        }
    }

    /// Shares the pipelines this makes from now on with every other stage
    /// made with `shared`, see [`SharedPipelines`]. They have to be on the
    /// same device and draw into the same format.
    pub fn sharing_pipelines(mut self, shared: &SharedPipelines) -> Self {
        self.shared = Some(shared.clone());
        self
    }

    /// Lights materials with `host` from now on. Until this is called, or with
    /// `None`, they are drawn in their own colour. Whoever draws binds what the
    /// light needs to [`HOST_LIGHT_GROUPS`](oneiroi_shaders::HOST_LIGHT_GROUPS) before
    /// [`DrawStage::draw_in`]. Every light has shaders of its own, and until one
    /// is compiled what it is on is drawn without a material.
    pub fn use_host_light(&mut self, host: Option<HostLight>) {
        self.host = host;
    }

    /// Where this gets its pipelines.
    pub(super) fn source(&self) -> Source<'_> {
        Source {
            target: self.target,
            cache: self.cache.as_ref(),
            shared: self.shared.as_ref(),
        }
    }

    /// Uses `cache` for every pipeline made from now on. See
    /// [`DrawStage::compile_in_background`] for when it is saved.
    pub fn use_pipeline_cache(&mut self, cache: PipelineCache) {
        self.cache = Some(cache);
    }

    /// Calls `wake` whenever a shader is compiled, on the thread which did,
    /// for a host which draws only when it is woken: the next frame draws
    /// with it. Counts for what is compiled in the background from now on.
    pub fn wake_when_compiled(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.wake = Some(Arc::new(wake));
    }

    /// Wakes the host, if it asked for that.
    pub(super) fn woken(&self) -> impl Fn() + Send + 'static + use<> {
        let wake = self.wake.clone();
        move || {
            if let Some(wake) = &wake {
                wake();
            }
        }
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
        // References on points are drawn as instances of their shape, which are
        // among the drawables themselves.
        let mut keys: Vec<(&'static str, bool, Topology)> = Vec::new();
        for drawable in drawables {
            if drawable.scatter.is_none() {
                keys.push((drawable.ty.name, drawable.placed, drawable.topology));
                Arc::make_mut(&mut self.drawables).insert(drawable.ty.name, *drawable);
            }
        }
        keys.sort_unstable_by_key(|&(ty, placed, _)| (ty, placed));
        keys.dedup();
        let surfaces = keys.iter().filter(|key| key.2 == Topology::Surface);
        let lod = |ty| {
            let references = self
                .drawables
                .get(ty)
                .is_some_and(|drawable| drawable.ty.prototype.is_some());
            Kind::Lod(self.lod_method(references))
        };
        let draw = |&(ty, placed, _): &(&'static str, bool, Topology), kind| {
            Job::Draw(DrawKey { ty, placed, kind })
        };
        let jobs: Vec<Job> = (self.cull.is_none().then_some(Job::Cull).into_iter())
            .chain(keys.iter().map(|key| draw(key, Kind::Fixed)))
            .chain(surfaces.map(|key| draw(key, lod(key.0))))
            .filter(|job| match job {
                Job::Draw(key) => !self.pipelines.contains_key(key),
                Job::Cull | Job::Occlusion(_) => true,
            })
            .collect();
        self.queue_draws(device, jobs);
    }

    /// Compiles `jobs` on the thread of the shaders of types, started anew if it
    /// has finished.
    pub(super) fn queue_draws(&mut self, device: &wgpu::Device, jobs: Vec<Job>) {
        let mut rest = Vec::new();
        for job in jobs {
            match &mut self.background {
                Some(background) if background.is_pending(&job) => {}
                Some(background) => rest.extend(background.push(job).err()),
                None => rest.push(job),
            }
        }
        if rest.is_empty() {
            return;
        }
        // Everything the last thread compiled is taken before it is replaced.
        self.receive_draws();
        let (device, target, cache) = (device.clone(), self.target, self.cache.clone());
        let (shared, drawables) = (self.shared.clone(), self.drawables.clone());
        let (saved, cull) = (self.cache.clone(), self.cull.clone());
        self.background = Some(Background::spawn(
            "oneiroi shaders",
            rest,
            move |job| {
                let source = Source {
                    target,
                    cache: cache.as_ref(),
                    shared: shared.as_ref(),
                };
                match *job {
                    Job::Draw(DrawKey { ty, placed, kind }) => {
                        let drawable = Drawable {
                            placed,
                            ..drawables[ty]
                        };
                        Built::Draw(source.draw(&device, &drawable, kind))
                    }
                    Job::Cull => Built::Cull(source.cull(&device)),
                    Job::Occlusion(job) => {
                        let cull = cull.as_ref().expect("only asked for with the culling");
                        cull.compile(&device, source.cache, job);
                        Built::Occlusion
                    }
                }
            },
            self.woken(),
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
            || self
                .material_background
                .as_ref()
                .is_some_and(|background| !background.is_done())
    }

    /// Waits until every shader being compiled on another thread is ready.
    pub fn wait_for_pipelines(&mut self) {
        if let Some(mut background) = self.background.take() {
            background.wait(|job, built| self.keep(job, built));
        }
        self.wait_for_materials();
    }

    pub(super) fn is_pending(&self, job: Job) -> bool {
        self.background
            .as_ref()
            .is_some_and(|background| background.is_pending(&job))
    }

    /// Compiles `job` next, if it was not started yet.
    pub(super) fn hurry(&self, job: Job) {
        if let Some(background) = &self.background {
            background.hurry(&job);
        }
    }

    pub(super) fn receive_pipelines(&mut self) {
        self.receive_materials();
        self.receive_draws();
    }

    fn receive_draws(&mut self) {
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
            (Job::Draw(key), Built::Draw(Ok(pipeline))) => {
                self.pipelines.insert(key, Some(pipeline));
            }
            (Job::Draw(key), Built::Draw(Err(error)))
                if key.kind.lod() == Some(LodMethod::MeshShader) =>
            {
                // Drawn with vertex shaders instead, which are compiled
                // where they are needed.
                eprintln!("oneiroi: drawing without mesh shaders: {error}");
                self.errors.push(error);
                self.mesh_shaders = false;
            }
            (Job::Draw(key), Built::Draw(Err(error))) => {
                self.errors.push(error);
                self.pipelines.insert(key, None);
            }
            (_, Built::Cull(cull)) => self.cull = Some(cull),
            (_, Built::Occlusion) => {}
            (Job::Cull | Job::Occlusion(_), Built::Draw(_)) => {
                unreachable!("only the job of a draw builds one")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    /// Two pipelines are compiled at the same time, or the driver would be used
    /// by one thread at a time and what is on screen would wait for the rest.
    #[test]
    fn different_keys_are_made_at_the_same_time() {
        let once = Once::default();
        let ((left, from_left), (right, from_right)) = (mpsc::channel(), mpsc::channel());
        // Each is only done once the other was started.
        let meet = |mine: mpsc::Sender<()>, other: mpsc::Receiver<()>| {
            mine.send(()).unwrap();
            other.recv_timeout(Duration::from_secs(10)).is_ok()
        };
        let once = &once;
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(move || once.get(0, || meet(left, from_right)));
            let right = scope.spawn(move || once.get(1, || meet(right, from_left)));
            (left.join().unwrap(), right.join().unwrap())
        });
        assert!(left && right);
    }

    /// Who asks for what another thread is making waits for it, and does not
    /// make it again.
    #[test]
    fn the_same_key_is_made_once() {
        let once = &Once::default();
        let (started, wait_started) = mpsc::channel();
        let (go, wait_go) = mpsc::channel::<()>();
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                once.get(0, || {
                    started.send(()).unwrap();
                    wait_go.recv().unwrap();
                    1
                })
            });
            wait_started.recv().unwrap();
            let second = scope.spawn(move || once.get(0, || 2));
            go.send(()).unwrap();
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_eq!((first, second), (1, 1));
    }
}
