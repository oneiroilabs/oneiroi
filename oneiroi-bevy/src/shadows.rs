//! Draws what instances show into the shadow maps of Bevy, next to its meshes:
//! every light which throws shadows of those throws them of ours too.

use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

use bevy::{
    camera::visibility::RenderLayers,
    core_pipeline::{Core3d, Core3dSystems},
    pbr::{
        LATE_SHADOW_PASS, ShadowView, ViewLightEntities, per_view_shadow_pass, shared_shadow_pass,
    },
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        diagnostic::RecordDiagnostics,
        render_asset::RenderAssets,
        render_resource::{RenderPassDescriptor, StoreOp},
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        texture::GpuImage,
        view::ExtractedView,
    },
};
use oneiroi::{
    glam as math,
    gpu::{DrawStage, DrawView, Environment, Sky},
};

use crate::{
    render::{self, Extracted, Stages, ViewKind},
    textures::{GpuTextures, StageTextures},
};

/// How far a surface may be off in a shadow map, in its texels: more than on
/// screen, since a shadow is blurred over a few anyway.
const ERROR: f32 = 1.0;

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<Shadows>()
        .add_systems(
            Render,
            // Whose pipelines it shares.
            prepare
                .in_set(RenderSystems::PrepareResources)
                .after(render::prepare),
        )
        // After Bevy's own, which clear the maps.
        .add_systems(
            Core3d,
            (
                draw_shared
                    .after(shared_shadow_pass::<LATE_SHADOW_PASS>)
                    .before(Core3dSystems::MainPass),
                draw_per_view
                    .after(per_view_shadow_pass::<LATE_SHADOW_PASS>)
                    .before(Core3dSystems::MainPass),
            ),
        );
}

/// What draws into every shadow map there is.
#[derive(Resource, Default)]
pub struct Shadows {
    /// One for all maps, so that their compute work shares its passes.
    stage: Option<DrawStage>,
    textures: StageTextures,
    /// The views of the stage for each map, by the entity of Bevy's view.
    maps: Vec<(Entity, Range<usize>)>,
    /// Whether the compute work of this frame is recorded.
    recorded: AtomicBool,
}

impl Shadows {
    /// Whether it still waits for shaders.
    #[cfg(test)]
    pub fn compiling(&self) -> bool {
        self.stage.as_ref().is_some_and(DrawStage::compiling)
    }
}

fn prepare(
    mut shadows: ResMut<Shadows>,
    stages: Res<Stages>,
    extracted: Res<Extracted>,
    (mut textures, loaded): (ResMut<GpuTextures>, Res<RenderAssets<GpuImage>>),
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    lights: Query<(Entity, &ExtractedView, Option<&RenderLayers>), With<ShadowView>>,
) {
    let _time = crate::PrepareTime::start(&crate::SHADOW_NS);
    let shadows = &mut *shadows;
    shadows.maps.clear();
    *shadows.recorded.get_mut() = false;
    if let Some(stage) = &mut shadows.stage {
        stage.clear();
    }
    let casters = || extracted.instances.iter().filter(|instance| instance.casts);
    if lights.is_empty() || casters().next().is_none() {
        return;
    }
    if shadows.stage.is_none() {
        // Any camera will do: a shadow map has no colour.
        let Some((target, shared)) = stages.any_shared() else {
            return;
        };
        let device = device.wgpu_device();
        let mut stage = DrawStage::new(device, target.0)
            .in_host(target.1)
            .sharing_pipelines(shared);
        let dark = Sky::uniform(math::Vec3::ZERO);
        stage.use_environment(Environment::new(device, &queue, &dark));
        stage.compile_in_background(device, &extracted.drawables);
        shadows.stage = Some(stage);
    }
    let Some(stage) = &mut shadows.stage else {
        return;
    };
    let known = &mut shadows.textures;
    let mut image = |stage: &mut DrawStage, image: Option<AssetId<Image>>| {
        let images = stage.images(device.wgpu_device(), &queue);
        known.id(image, images, &mut textures, &loaded, (&device, &queue))
    };
    let seen_by = |layers: Option<&RenderLayers>| {
        let layers = layers.cloned().unwrap_or_default();
        casters().filter(move |instance| instance.layers.intersects(&layers))
    };
    let views = lights
        .iter()
        .flat_map(|(.., layers)| seen_by(layers))
        .map(|instance| instance.drawn.views.len())
        .sum::<usize>();
    stage.share_split_room(views as u32);

    let mut index = 0;
    for (light, view, layers) in &lights {
        let first = index;
        let from = render::seen_from(view, view.viewport.zw(), ERROR);
        for instance in seen_by(layers) {
            let from = DrawView {
                world: instance.world,
                ..from
            };
            render::prepare_views(
                stage,
                &mut index,
                (&device, &queue),
                &instance.drawn,
                &from,
                ViewKind::Shadow,
                &mut image,
            );
        }
        if index > first {
            shadows.maps.push((light, first..index));
        }
    }
    known.drop_unused(stage.images(device.wgpu_device(), &queue));
}

impl Shadows {
    /// Draws what is prepared for the map of `light` into it.
    fn draw(
        &self,
        light: Entity,
        (shadow, view): (&ShadowView, &ExtractedView),
        context: &mut RenderContext,
    ) {
        let map = self.maps.iter().find(|(of, _)| *of == light);
        let (Some(stage), Some((_, views))) = (&self.stage, map) else {
            return;
        };
        if !stage.has_prepared() {
            return;
        }
        let diagnostics = context.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();
        if !self.recorded.swap(true, Ordering::Relaxed) {
            let span = diagnostics.time_span(context.command_encoder(), "oneiroi_shadow_compute");
            stage.record_before(context.command_encoder());
            span.end(context.command_encoder());
        }
        let span = diagnostics.time_span(context.command_encoder(), shadow_span(light));
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("Oneiroi Shadow Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(shadow.depth_attachment.get_attachment(StoreOp::Store)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let size = view.viewport.zw().as_vec2();
        pass.set_viewport(0.0, 0.0, size.x, size.y, 0.0, 1.0);
        stage.draw_depth_in(pass.wgpu_pass(), views.clone());
        drop(pass);
        span.end(context.command_encoder());
    }
}

fn shadow_span(light: Entity) -> String {
    format!("oneiroi_shadow_map_{light}")
}

/// The maps all cameras share, of point and spot lights: each is a view of its
/// own to Bevy.
fn draw_shared(
    view: ViewQuery<(Entity, &ShadowView, &ExtractedView)>,
    shadows: Res<Shadows>,
    mut context: RenderContext,
) {
    let (light, shadow, view) = view.into_inner();
    shadows.draw(light, (shadow, view), &mut context);
}

/// The maps of a camera, of suns.
fn draw_per_view(
    view: ViewQuery<&ViewLightEntities>,
    lights: Query<(&ShadowView, &ExtractedView)>,
    shadows: Res<Shadows>,
    mut context: RenderContext,
) {
    for &light in &view.into_inner().lights {
        if let Ok(light_view) = lights.get(light) {
            shadows.draw(light, light_view, &mut context);
        }
    }
}
