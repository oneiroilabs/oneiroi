//! Draws what instances show in the main pass of Bevy: into the same colour
//! and depth as its meshes, lit by the same lights.

use std::sync::Arc;

use bevy::{
    camera::{MainPassResolutionOverride, Viewport, visibility::RenderLayers},
    core_pipeline::{Core3d, Core3dSystems, core_3d::main_opaque_pass_3d},
    light::NotShadowCaster,
    pbr::{MeshPipeline, MeshViewBindGroup, ViewKeyCache},
    platform::collections::HashMap,
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        camera::ExtractedCamera,
        diagnostic::RecordDiagnostics,
        render_asset::RenderAssets,
        render_resource::{PipelineCache, RenderPassDescriptor, StoreOp, TextureFormat},
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        texture::GpuImage,
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};
use oneiroi::{
    glam as math,
    gpu::{
        AutoDetail, DrawStage, DrawView, Environment, HostLight, SharedMaterial, SharedPipelines,
        Sky, ViewMaterial, ViewSlice, images::ImageId, light::HDR_FORMAT,
    },
    material::{MaterialSettings, default_material, standard_material},
    node::{Drawable, Topology},
    shader::{HOST_LIGHT_GROUPS, LodColors},
};

use crate::{
    Oneiroi, OneiroiInstance,
    light::BevyLight,
    shown::Drawn,
    textures::{GpuTextures, StageTextures},
};

/// How many steps every piece of a line is drawn with.
const LINE_STEPS: u32 = 64;

/// A patch of a surface gets at most `2^MAX_LEVEL` steps along a side.
const MAX_LEVEL: u32 = 6;

/// What lines are drawn in.
const LINE_COLOR: math::Vec3 = math::Vec3::new(1.0, 0.75, 0.3);

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<Extracted>()
        .init_resource::<Stages>()
        .add_systems(ExtractSchedule, extract)
        .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
        // Before the meshes of Bevy: what they hide of the skybox is not
        // shaded, and their pass resolves the samples of both.
        .add_systems(
            Core3d,
            draw.in_set(Core3dSystems::MainPass)
                .before(main_opaque_pass_3d),
        );
}

/// What the render world draws this frame.
#[derive(Resource, Default)]
pub struct Extracted {
    pub instances: Vec<Placement>,
    /// See [`Oneiroi::error`].
    error: f32,
    /// Every type there is to draw, whose shaders a new camera compiles.
    pub drawables: Vec<Drawable>,
}

pub struct Placement {
    pub drawn: Arc<Drawn>,
    pub world: math::Affine3A,
    pub layers: RenderLayers,
    /// Whether it throws shadows.
    pub casts: bool,
}

#[expect(clippy::type_complexity, reason = "queries are")]
fn extract(
    mut extracted: ResMut<Extracted>,
    oneiroi: Extract<Res<Oneiroi>>,
    instances: Extract<
        Query<(
            &OneiroiInstance,
            &GlobalTransform,
            &InheritedVisibility,
            Option<&RenderLayers>,
            Has<NotShadowCaster>,
        )>,
    >,
) {
    let extracted = &mut *extracted;
    let instances = instances
        .iter()
        .filter_map(|(instance, at, seen, layers, spared)| {
            let drawn = instance.shown.drawn.as_ref().filter(|_| seen.get())?;
            Some(Placement {
                drawn: drawn.clone(),
                world: math::Affine3A::from_cols_array(&at.affine().to_cols_array()),
                layers: layers.cloned().unwrap_or_default(),
                casts: !spared,
            })
        });
    extracted.instances.clear();
    extracted.instances.extend(instances);

    extracted.error = oneiroi.error;
    let drawables = || oneiroi.registry().drawables();
    if drawables().count() != extracted.drawables.len() {
        extracted.drawables = drawables().copied().collect();
    }
}

/// What draws into each camera, by its entity in the main world.
#[derive(Resource, Default)]
pub struct Stages {
    cameras: HashMap<Entity, Stage>,
    /// What every shader is compiled into once for all cameras with the same
    /// target.
    shared: HashMap<Target, SharedPipelines>,
}

impl Stages {
    /// The shared pipelines of any camera, and what it draws into.
    pub fn any_shared(&self) -> Option<(Target, &SharedPipelines)> {
        let of = self.shared.iter().next()?;
        Some((*of.0, of.1))
    }
}

/// The format of what a camera draws into, and its samples.
pub type Target = (TextureFormat, u32);

struct Stage {
    stage: DrawStage,
    textures: StageTextures,
    /// What lights it, see [`HostLight::id`].
    light: u64,
    target: Target,
    /// How many of the errors of `stage` were logged.
    logged: usize,
}

impl Stage {
    fn new(
        device: &RenderDevice,
        queue: &RenderQueue,
        drawables: &[Drawable],
        target @ (format, samples): Target,
        light: &HostLight,
        shared: &SharedPipelines,
    ) -> Self {
        let device = device.wgpu_device();
        let mut stage = DrawStage::new(device, format)
            .in_host(samples)
            .sharing_pipelines(shared);
        // The shaders with a material need it for where the camera is, and none
        // of its light.
        stage.use_environment(Environment::new(
            device,
            queue,
            &Sky::uniform(math::Vec3::ZERO),
        ));
        match own_light() {
            true => {
                let sky = Sky::default();
                stage.use_environment(Environment::new(device, queue, &sky));
            }
            false => stage.use_host_light(Some(light.clone())),
        }
        stage.compile_in_background(device, drawables);
        let (default, settings) = (default_material(), MaterialSettings::default());
        stage.compile_materials_in_background(
            device,
            drawables,
            &[
                SharedMaterial {
                    wgsl: default.wgsl.clone(),
                    structure: default.structure,
                    settings: default.settings,
                    constants: 0,
                    textures: 0,
                },
                SharedMaterial::new(&standard_material(&settings), settings),
            ],
        );
        Self {
            stage,
            textures: StageTextures::default(),
            light: light.id(),
            target,
            logged: 0,
        }
    }

    /// Logs every shader which did not compile, once.
    fn log_errors(&mut self) {
        let errors = self.stage.errors();
        for error in &errors[self.logged..] {
            error!("{error}");
        }
        self.logged = errors.len();
    }
}

/// Whether a stage can draw into a target of `format`: light, or what the
/// hardware encodes for the screen.
fn can_draw_into(format: TextureFormat) -> bool {
    format == HDR_FORMAT || format.is_srgb()
}

pub fn prepare(
    mut stages: ResMut<Stages>,
    mut light: ResMut<BevyLight>,
    (mut textures, loaded): (ResMut<GpuTextures>, Res<RenderAssets<GpuImage>>),
    extracted: Res<Extracted>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    (keys, meshes, layouts): (Res<ViewKeyCache>, Res<MeshPipeline>, Res<PipelineCache>),
    cameras: Query<
        (
            &ExtractedView,
            &Msaa,
            Option<&RenderLayers>,
            Option<&MainPassResolutionOverride>,
        ),
        With<Camera3d>,
    >,
) {
    let mains = || cameras.iter().map(|(view, ..)| main_entity(view));
    let _time = crate::PrepareTime::start(&crate::CAMERA_NS);
    let Stages {
        cameras: stages,
        shared,
    } = &mut *stages;
    stages.retain(|camera, _| mains().any(|main| main == *camera));
    for (view, msaa, layers, resolution) in &cameras {
        let main = main_entity(view);
        let layers = layers.cloned().unwrap_or_default();
        let seen = || {
            let instances = extracted.instances.iter();
            instances.filter(|instance| instance.layers.intersects(&layers))
        };
        if seen().next().is_none() {
            if let Some(stage) = stages.get_mut(&main) {
                stage.stage.clear();
            }
            continue;
        }
        if !can_draw_into(view.target_format) {
            warn_once!("oneiroi does not draw into {:?}", view.target_format);
            stages.remove(&main);
            continue;
        }
        let Some(light) = light.of(view, &keys, &meshes, &layouts, &device) else {
            if let Some(stage) = stages.get_mut(&main) {
                stage.stage.clear();
            }
            continue;
        };
        let target = (view.target_format, msaa.samples());
        let shared = shared.entry(target).or_default();
        let drawables = &extracted.drawables;
        let new = || Stage::new(&device, &queue, drawables, target, &light, shared);
        let stage = stages.entry(main).or_insert_with(new);
        if stage.target != target {
            *stage = new();
        }
        if stage.light != light.id() && !own_light() {
            stage.light = light.id();
            stage.stage.use_host_light(Some(light));
        }

        stage.log_errors();
        let size = match resolution {
            Some(resolution) => resolution.0,
            None => view.viewport.zw(),
        };
        let from = seen_from(view, size, extracted.error);
        let Stage {
            stage,
            textures: known,
            ..
        } = stage;
        let mut image = |stage: &mut DrawStage, image: Option<AssetId<Image>>| {
            let images = stage.images(device.wgpu_device(), &queue);
            known.id(image, images, &mut textures, &loaded, (&device, &queue))
        };
        stage.clear();
        let views: usize = seen().map(|instance| instance.drawn.views.len()).sum();
        stage.share_split_room(views as u32);
        let mut index = 0;
        for instance in seen() {
            let from = DrawView {
                world: instance.world,
                ..from
            };
            let drawn = &instance.drawn;
            let kind = ViewKind::Camera;
            let on = (&*device, &*queue);
            prepare_views(stage, &mut index, on, drawn, &from, kind, &mut image);
        }
        known.drop_unused(stage.images(device.wgpu_device(), &queue));
    }
}

/// What is seen from `view`, which has `size` pixels, `error` of them off what
/// it is.
pub fn seen_from(view: &ExtractedView, size: UVec2, error: f32) -> DrawView {
    let clip_from_world = view
        .clip_from_world
        .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
    DrawView {
        view_projection: math::Mat4::from_cols_array(&clip_from_world.to_cols_array()),
        world: math::Affine3A::IDENTITY,
        // Only until the shader of a material is there.
        light: math::Vec3::Y,
        color: LINE_COLOR,
        rings: LINE_STEPS,
        sides: 1,
        auto: Some(AutoDetail {
            error,
            max_level: MAX_LEVEL,
            viewport: (size.x as f32, size.y as f32),
            colors: LodColors::Shaded,
            count: false,
        }),
    }
}

/// What a view of a stage draws into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    Camera,
    /// A shadow map, which has only surfaces. The generator of copies on points
    /// makes them for one camera and leaves out what is small to it, so those
    /// throw no shadow yet.
    Shadow,
}

impl ViewKind {
    fn draws(self, drawable: &Drawable) -> bool {
        match self {
            Self::Camera => true,
            Self::Shadow => drawable.topology == Topology::Surface && drawable.scatter.is_none(),
        }
    }
}

/// Prepares every view of `drawn` from `index` on.
pub fn prepare_views(
    stage: &mut DrawStage,
    index: &mut usize,
    (device, queue): (&RenderDevice, &RenderQueue),
    drawn: &Drawn,
    from: &DrawView,
    kind: ViewKind,
    image: &mut impl FnMut(&mut DrawStage, Option<AssetId<Image>>) -> ImageId,
) {
    let constants = drawn.constants.iter();
    let constants: Vec<_> = constants.map(|(page, at)| (page, *at)).collect();
    let materials = drawn.materials.iter().map(|of| {
        let images = of.iter().flat_map(|of| &of.images);
        images
            .map(|of| image(stage, of.as_ref().map(Handle::id)))
            .collect()
    });
    // Of each material.
    let images: Vec<Vec<ImageId>> = materials.collect();
    let default = default_material();
    for view in &drawn.views {
        if !kind.draws(&view.placed.drawable) {
            continue;
        }
        let material = |material: &Option<u32>| {
            if view.placed.drawable.topology != Topology::Surface {
                return None;
            }
            let of = material.and_then(|material| {
                let at = material as usize;
                Some((drawn.materials[at].as_ref()?, &images[at]))
            });
            Some(match of {
                Some((of, images)) => ViewMaterial {
                    wgsl: &of.wgsl,
                    structure: of.structure,
                    settings: of.settings,
                    constants: &constants[of.constants.clone()],
                    images,
                },
                None => ViewMaterial {
                    wgsl: &default.wgsl,
                    structure: default.structure,
                    settings: default.settings,
                    constants: &[],
                    images: &[],
                },
            })
        };
        let slices = view.placed.slices.iter().zip(&view.materials);
        let slices: Vec<ViewSlice> = slices
            .map(|(&first, of)| ViewSlice {
                first,
                material: material(of),
            })
            .collect();
        stage.shadow_view(*index, kind == ViewKind::Shadow);
        stage.use_slices(*index, &slices);
        stage.prepare_view(
            *index,
            device.wgpu_device(),
            queue,
            // The depth is the one of Bevy.
            (1, 1),
            &view.placed.drawable,
            view.placed.source(),
            from,
        );
        *index += 1;
    }
}

fn main_entity(view: &ExtractedView) -> Entity {
    view.retained_view_entity.main_entity.id()
}

fn draw(
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &MeshViewBindGroup,
        Option<&MainPassResolutionOverride>,
    )>,
    stages: Res<Stages>,
    mut context: RenderContext,
) {
    let (camera, view, target, depth, light, resolution) = view.into_inner();
    let Some(Stage { stage, .. }) = stages.cameras.get(&main_entity(view)) else {
        return;
    };
    if !stage.has_prepared() {
        return;
    }
    let diagnostics = context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(context.command_encoder(), "oneiroi_compute");
    stage.record_before(context.command_encoder());
    span.end(context.command_encoder());

    let mut color = target.get_color_attachment();
    // The pass of Bevy's meshes comes right after and resolves both.
    color.resolve_target = None;
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("Oneiroi Main Pass"),
        color_attachments: &[Some(color)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "oneiroi_main");
    let viewport = camera.viewport.as_ref();
    if let Some(viewport) = Viewport::from_viewport_and_override(viewport, resolution) {
        pass.set_camera_viewport(&viewport);
    }
    let [view, arrays] = HOST_LIGHT_GROUPS.map(|group| group as usize);
    pass.set_bind_group(view, &light.main, &light.main_offsets);
    pass.set_bind_group(arrays, &light.binding_array, &[]);
    stage.draw_in(pass.wgpu_pass());
    span.end(&mut pass);
}

/// Whether anything still waits for shaders.
#[cfg(test)]
pub fn compiling(app: &App) -> bool {
    let Some(app) = app.get_sub_app(RenderApp) else {
        return false;
    };
    let stages = app.world().resource::<Stages>();
    let light = app.world().resource::<BevyLight>();
    let shadows = app.world().resource::<crate::shadows::Shadows>();
    light.joining()
        || shadows.compiling()
        || stages.cameras.values().any(|stage| stage.stage.compiling())
}

/// For the benchmark: lit by our own light instead of Bevy's.
fn own_light() -> bool {
    std::env::var_os("ONEIROI_OWN_LIGHT").is_some()
}
