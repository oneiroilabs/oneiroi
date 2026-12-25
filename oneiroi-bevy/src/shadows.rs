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
use oneiroi::gpu::DrawStage;

use crate::{
    bakes::Bakes,
    render::{self, Extracted, Placement, Seen, Stages, ViewKind},
    sight::Complete,
    textures::{GpuTextures, ImageOf, StageTextures},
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
    complete: Complete,
    /// The views of the stage for each map, by the entity of Bevy's view.
    maps: Vec<(Entity, Range<usize>)>,
    /// Whether the compute work of this frame is recorded.
    recorded: AtomicBool,
}

impl Shadows {
    /// What draws into the maps, once there are any.
    pub fn stage(&mut self) -> Option<&mut DrawStage> {
        self.stage.as_mut()
    }

    /// Whether it still waits for shaders.
    #[cfg(test)]
    pub fn compiling(&self) -> bool {
        self.stage.as_ref().is_some_and(DrawStage::compiling)
    }

    /// How many views are drawn into each map into which there are any.
    #[cfg(test)]
    pub fn views(&self) -> Vec<usize> {
        let prepared = |index: &usize| {
            let stage = self.stage.as_ref();
            stage.is_some_and(|stage| stage.is_prepared(*index))
        };
        let maps = self.maps.iter().map(|(_, views)| views.clone());
        maps.map(|views| views.filter(prepared).count()).collect()
    }
}

fn prepare(
    mut shadows: ResMut<Shadows>,
    stages: Res<Stages>,
    (extracted, bakes): (Res<Extracted>, Res<Bakes>),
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
    if lights.is_empty() || !extracted.instances.iter().any(|instance| instance.casts) {
        return;
    }
    if shadows.stage.is_none() {
        // Any camera will do: a shadow map has no colour.
        let Some((target, shared)) = stages.any_shared() else {
            return;
        };
        let device = device.wgpu_device();
        let mut stage = DrawStage::new(device, target.0)
            .with_samples(target.1)
            .sharing_pipelines(shared);
        stage.compile_in_background(device, &render::shaders_for(&extracted.drawables));
        shadows.stage = Some(stage);
    }
    let Some(stage) = &mut shadows.stage else {
        return;
    };
    let known = &mut shadows.textures;
    let mut image = |stage: &mut DrawStage, image: ImageOf| {
        let images = stage.images(device.wgpu_device(), &queue);
        let from = (&mut *textures, &*loaded, Some(&*bakes));
        known.id(image, images, from, (&device, &queue))
    };
    let lights: Vec<_> = lights
        .iter()
        .map(|(light, view, layers)| (light, view, layers.cloned().unwrap_or_default()))
        .collect();
    let views = lights.iter().map(|(.., layers)| {
        let seen = |instance: &Placement| instance.casts && instance.layers.intersects(layers);
        extracted.views(&seen)
    });
    stage.share_split_room(views.sum());

    let mut index = 0;
    let complete = &mut shadows.complete;
    complete.drop_unused();
    let on = (&*device, &*queue);
    for (light, view, layers) in &lights {
        let first = index;
        let from = render::seen_from(view, view.viewport.zw().as_vec2().into(), ERROR);
        let seen = |instance: &Placement| instance.casts && instance.layers.intersects(layers);
        let from = Seen {
            from: &from,
            kind: ViewKind::Shadow,
            bakes: &bakes,
            sight: render::sight_of(&from, view.viewport.zw()),
        };
        let views = (&mut index, &mut *complete);
        extracted.prepare(stage, views, on, &seen, from, &mut image);
        if (first..index).any(|index| stage.is_prepared(index)) {
            shadows.maps.push((*light, first..index));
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
            stage.record_before(context.command_encoder(), true);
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
