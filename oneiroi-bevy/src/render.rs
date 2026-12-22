//! Draws what instances show in the main pass of Bevy: into the same colour
//! and depth as its meshes, lit by the same sun.

use std::sync::Arc;

use bevy::{
    camera::{MainPassResolutionOverride, Viewport, visibility::RenderLayers},
    core_pipeline::{Core3d, Core3dSystems, core_3d::main_opaque_pass_3d},
    platform::collections::HashMap,
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        camera::ExtractedCamera,
        render_resource::{RenderPassDescriptor, StoreOp, TextureFormat},
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};
use oneiroi::{
    glam as math,
    gpu::{
        AutoDetail, DrawStage, DrawView, Environment, SharedMaterial, Sky, ViewMaterial, ViewSlice,
        images::ImageId, light::HDR_FORMAT,
    },
    material::{MaterialSettings, default_material, standard_material},
    node::{Drawable, Topology},
    shader::LodColors,
};

use crate::{Oneiroi, OneiroiInstance, shown::Drawn};

/// How many steps every piece of a line is drawn with.
const LINE_STEPS: u32 = 64;

/// A patch of a surface gets at most `2^MAX_LEVEL` steps along a side.
const MAX_LEVEL: u32 = 6;

/// How much of an ambient light Bevy has a surface scatter: it takes what a
/// surface with a roughness of 1 reflects for it, which is 0.424 times its
/// colour and 0.026 on top, here for a colour of about 0.7.
const AMBIENT_SCATTERED: f32 = 0.46;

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
struct Extracted {
    instances: Vec<Placement>,
    sun: Option<Sun>,
    ambient: Ambient,
    /// The cameras with an ambient light of their own.
    ambient_of: HashMap<Entity, Ambient>,
    /// See [`Oneiroi::error`].
    error: f32,
    /// Every type there is to draw, whose shaders a new camera compiles.
    drawables: Vec<Drawable>,
}

struct Placement {
    drawn: Arc<Drawn>,
    world: math::Affine3A,
    layers: RenderLayers,
}

#[derive(Clone, Copy)]
struct Sun {
    direction: math::Vec3,
    illuminance: f32,
    color: math::Vec3,
}

#[derive(Clone, Copy, Default)]
struct Ambient {
    color: math::Vec3,
    /// In cd/m².
    brightness: f32,
}

impl Ambient {
    fn new(color: Color, brightness: f32) -> Self {
        Self {
            color: linear(color),
            brightness,
        }
    }
}

fn linear(color: Color) -> math::Vec3 {
    let color = color.to_linear();
    math::Vec3::new(color.red, color.green, color.blue)
}

fn vec3(v: Vec3) -> math::Vec3 {
    math::Vec3::from_array(v.to_array())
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
        )>,
    >,
    suns: Extract<Query<(&DirectionalLight, &GlobalTransform, &InheritedVisibility)>>,
    ambient: Extract<Option<Res<GlobalAmbientLight>>>,
    ambient_of: Extract<Query<(Entity, &AmbientLight)>>,
) {
    let extracted = &mut *extracted;
    let instances = instances.iter().filter_map(|(instance, at, seen, layers)| {
        let drawn = instance.shown.drawn.as_ref().filter(|_| seen.get())?;
        Some(Placement {
            drawn: drawn.clone(),
            world: math::Affine3A::from_cols_array(&at.affine().to_cols_array()),
            layers: layers.cloned().unwrap_or_default(),
        })
    });
    extracted.instances.clear();
    extracted.instances.extend(instances);

    // There is one sun: the brightest light.
    extracted.sun = suns
        .iter()
        .filter(|(.., seen)| seen.get())
        .max_by(|(a, ..), (b, ..)| a.illuminance.total_cmp(&b.illuminance))
        .map(|(light, at, _)| Sun {
            direction: vec3(at.back().as_vec3()),
            illuminance: light.illuminance,
            color: linear(light.color),
        });
    extracted.ambient = match &*ambient {
        Some(light) => Ambient::new(light.color, light.brightness),
        None => Ambient::default(),
    };
    let ambient_of = ambient_of.iter();
    extracted.ambient_of.clear();
    extracted.ambient_of.extend(
        ambient_of.map(|(camera, light)| (camera, Ambient::new(light.color, light.brightness))),
    );
    extracted.error = oneiroi.error;
    let drawables = || oneiroi.registry().drawables();
    if drawables().count() != extracted.drawables.len() {
        extracted.drawables = drawables().copied().collect();
    }
}

/// What draws into each camera, by its entity in the main world.
#[derive(Resource, Default)]
struct Stages(HashMap<Entity, Stage>);

struct Stage {
    stage: DrawStage,
    environment: Environment,
    target: (TextureFormat, u32),
}

impl Stage {
    fn new(
        device: &RenderDevice,
        queue: &RenderQueue,
        drawables: &[Drawable],
        target @ (format, samples): (TextureFormat, u32),
    ) -> Self {
        let device = device.wgpu_device();
        let mut stage = DrawStage::new(device, format).in_host(samples);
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
            // White from everywhere: what an ambient light is, once it is
            // tinted. No light which changes prefilters anything again.
            environment: Environment::new(device, queue, &Sky::uniform(math::Vec3::ONE)),
            target,
        }
    }

    /// Lights what is drawn next the way Bevy lights its meshes.
    fn light(&mut self, sun: Option<Sun>, ambient: Ambient, exposure: f32) {
        let sun = sun.unwrap_or(Sun {
            direction: math::Vec3::Y,
            illuminance: 0.0,
            color: math::Vec3::ZERO,
        });
        self.environment.set_sun(&Sky {
            sun_direction: sun.direction,
            sun_illuminance: sun.illuminance,
            sun_color: sun.color,
            // The other way around than `Sky::exposure`.
            ev100: -(exposure * 1.2).log2(),
            ..Sky::default()
        });
        self.environment.set_intensity(ambient.brightness);
        self.environment.set_tint(ambient.color);
        self.environment.set_scattered(AMBIENT_SCATTERED);
        self.stage.use_environment(self.environment.clone());
    }
}

/// Whether a stage can draw into a target of `format`: light, or what the
/// hardware encodes for the screen.
fn can_draw_into(format: TextureFormat) -> bool {
    format == HDR_FORMAT || format.is_srgb()
}

fn prepare(
    mut stages: ResMut<Stages>,
    extracted: Res<Extracted>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cameras: Query<
        (
            &ExtractedCamera,
            &ExtractedView,
            &Msaa,
            Option<&RenderLayers>,
            Option<&MainPassResolutionOverride>,
        ),
        With<Camera3d>,
    >,
) {
    let mains = || cameras.iter().map(|(_, view, ..)| main_entity(view));
    stages
        .0
        .retain(|camera, _| mains().any(|main| main == *camera));
    for (camera, view, msaa, layers, resolution) in &cameras {
        let main = main_entity(view);
        let layers = layers.cloned().unwrap_or_default();
        let seen = || {
            let instances = extracted.instances.iter();
            instances.filter(|instance| instance.layers.intersects(&layers))
        };
        if seen().next().is_none() {
            if let Some(stage) = stages.0.get_mut(&main) {
                stage.stage.clear();
            }
            continue;
        }
        if !can_draw_into(view.target_format) {
            warn_once!("oneiroi does not draw into {:?}", view.target_format);
            stages.0.remove(&main);
            continue;
        }
        if !camera.hdr {
            warn_once!(
                "oneiroi draws light, which only cameras with `Hdr` tonemap: \
                 surfaces look too bright and flat in the others"
            );
        }
        let target = (view.target_format, msaa.samples());
        let stage = stages
            .0
            .entry(main)
            .and_modify(|stage| {
                if stage.target != target {
                    *stage = Stage::new(&device, &queue, &extracted.drawables, target);
                }
            })
            .or_insert_with(|| Stage::new(&device, &queue, &extracted.drawables, target));
        let ambient = extracted.ambient_of.get(&main).copied();
        stage.light(
            extracted.sun,
            ambient.unwrap_or(extracted.ambient),
            camera.exposure,
        );

        let size = match resolution {
            Some(resolution) => resolution.0,
            None => view.viewport.zw(),
        };
        let clip_from_world = view
            .clip_from_world
            .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let from = DrawView {
            view_projection: math::Mat4::from_cols_array(&clip_from_world.to_cols_array()),
            world: math::Affine3A::IDENTITY,
            light: extracted.sun.map_or(math::Vec3::Y, |sun| sun.direction),
            color: LINE_COLOR,
            rings: LINE_STEPS,
            sides: 1,
            auto: Some(AutoDetail {
                error: extracted.error,
                max_level: MAX_LEVEL,
                viewport: (size.x as f32, size.y as f32),
                colors: LodColors::Shaded,
                count: false,
            }),
        };
        let stage = &mut stage.stage;
        stage.clear();
        let views: usize = seen().map(|instance| instance.drawn.views.len()).sum();
        stage.share_split_room(views as u32);
        let mut index = 0;
        for instance in seen() {
            let from = DrawView {
                world: instance.world,
                ..from
            };
            prepare_views(stage, &mut index, &device, &queue, &instance.drawn, &from);
        }
    }
}

/// Prepares every view of `drawn` from `index` on.
fn prepare_views(
    stage: &mut DrawStage,
    index: &mut usize,
    device: &RenderDevice,
    queue: &RenderQueue,
    drawn: &Drawn,
    from: &DrawView,
) {
    let constants = drawn.constants.iter();
    let constants: Vec<_> = constants.map(|(page, at)| (page, *at)).collect();
    // No image is loaded here yet, so all of them are the checker.
    let most = drawn.materials.iter().flatten().map(|of| of.images).max();
    let images = vec![ImageId::CHECKER; most.unwrap_or(0)];
    let default = default_material();
    for view in &drawn.views {
        let material = |material: &Option<u32>| {
            if view.placed.drawable.topology != Topology::Surface {
                return None;
            }
            let of = material.and_then(|material| drawn.materials[material as usize].as_ref());
            Some(match of {
                Some(of) => ViewMaterial {
                    wgsl: &of.wgsl,
                    structure: of.structure,
                    settings: of.settings,
                    constants: &constants[of.constants.clone()],
                    images: &images[..of.images],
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
        Option<&MainPassResolutionOverride>,
    )>,
    stages: Res<Stages>,
    mut context: RenderContext,
) {
    let (camera, view, target, depth, resolution) = view.into_inner();
    let Some(Stage { stage, .. }) = stages.0.get(&main_entity(view)) else {
        return;
    };
    if !stage.has_prepared() {
        return;
    }
    stage.record_before(context.command_encoder());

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
    let viewport = camera.viewport.as_ref();
    if let Some(viewport) = Viewport::from_viewport_and_override(viewport, resolution) {
        pass.set_camera_viewport(&viewport);
    }
    stage.draw_in(pass.wgpu_pass());
}

/// Whether a camera still waits for shaders.
#[cfg(test)]
pub fn compiling(app: &App) -> bool {
    let Some(app) = app.get_sub_app(RenderApp) else {
        return false;
    };
    let stages = app.world().resource::<Stages>();
    stages.0.values().any(|stage| stage.stage.compiling())
}
