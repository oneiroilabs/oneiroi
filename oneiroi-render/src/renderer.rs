//! Our own look: what a [`DrawStage`] prepared, lit by one sun and an
//! environment, in passes of its own.

use glam::Mat4;
use oneiroi_shaders::{HOST_LIGHT_GROUPS, eye_of};
use oneiroi_wgpu::{DrawStage, HostLight, PassKind};

use crate::{
    light::{Environment, Sky, SunShadow, our_light},
    mesh::{depth_texture_for, restrict},
    shadows::ShadowPlan,
};

/// Draws what its [stage](Renderer::stage) prepared, lit by an [`Environment`]
/// and in the shadows of its sun, on top of what the target holds. It brings its
/// own depth buffer and expects reversed depth, like
/// [`MeshPreview`](crate::MeshPreview).
///
/// Each frame: [`Renderer::look_from`], then prepare the views of the stage, then
/// [`Renderer::render_all`].
pub struct Renderer {
    /// What is drawn, and with which materials.
    pub stage: DrawStage,
    pub(crate) environment: Option<Environment>,
    /// Where the sun's shadow map is seen from.
    pub(crate) shadow: Option<SunShadow>,
    /// Whether the shadow map is drawn this frame, see
    /// [`Renderer::keep_shadows`].
    pub(crate) shadow_plan: ShadowPlan,
    /// The bind group of the environment, and its [`Environment::id`].
    bound: Option<(u64, wgpu::BindGroup)>,
    /// The depth of what is drawn into, of its size.
    depth: Option<wgpu::TextureView>,
    /// See [`Renderer::use_occlusion_culling`].
    occlusion_culling: bool,
}

impl Renderer {
    /// Draws into targets of `format`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self::with_stage(DrawStage::new(device, format), our_light(device))
    }

    /// Draws what `stage` prepares, for a stage set up in a special way. Stages
    /// which share their pipelines have to share `light`, [`our_light`], too.
    pub fn with_stage(mut stage: DrawStage, light: HostLight) -> Self {
        stage.use_host_light(Some(light));
        Self {
            stage,
            environment: None,
            shadow: None,
            shadow_plan: ShadowPlan::default(),
            bound: None,
            depth: None,
            occlusion_culling: true,
        }
    }

    /// Lights materials with `environment` from the next
    /// [`Renderer::look_from`] on. Until this is called, they are lit by the
    /// default [`Sky`].
    pub fn use_environment(&mut self, environment: Environment) {
        self.environment = Some(environment);
    }

    /// Whether references are left out which are hidden behind something else, on devices
    /// which can, as long as that pays. The picture is the same without, so only who measures
    /// turns it off.
    pub fn use_occlusion_culling(&mut self, on: bool) {
        self.occlusion_culling = on;
    }

    /// Begins a frame which draws into a target of `size` as `view_projection`
    /// sees it, in the shadows the sun casts with `shadow`, if any. Nothing is
    /// drawn before this was called once.
    ///
    /// The views marked with [`DrawStage::shadow_view`] are drawn into the
    /// shadow map: they are prepared with [`SunShadow::view_projection`] and
    /// [`SHADOW_SIZE`](crate::light::SHADOW_SIZE). They are in every frame, unless
    /// [`Renderer::keep_shadows`] is called after this.
    pub fn look_from(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        view_projection: Mat4,
        shadow: Option<SunShadow>,
    ) {
        let environment = self
            .environment
            .get_or_insert_with(|| Environment::new(device, queue, &Sky::default()));
        environment.look_from(queue, eye_of(view_projection), shadow);
        let id = environment.id();
        if self.bound.as_ref().is_none_or(|(bound, _)| *bound != id) {
            self.bound = Some((id, environment.bind_group(device)));
        }
        self.shadow = shadow;
        self.redraw_shadows();
        let size = (size.0.max(1), size.1.max(1));
        let fits = self.depth.as_ref().is_some_and(|depth| {
            let texture = depth.texture();
            (texture.width(), texture.height()) == size
        });
        if !fits {
            let usage =
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            self.depth = Some(depth_texture_for(device, size, usage));
        }
        let depth = self.depth.as_ref().filter(|_| self.occlusion_culling);
        self.stage.cull_occluded(device, depth);
    }

    /// Draws what was prepared for every view into `bounds` (x, y, width,
    /// height in pixels) of `target`, or all of it, in one pass: values seen
    /// from the same camera, which hide each other where they should. The views
    /// of the shadow map are drawn into it before, in a pass of their own,
    /// unless it is kept, see [`Renderer::keep_shadows`].
    pub fn render_all(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        if !self.stage.has_prepared() {
            return;
        }
        // The work of all views at once, of the shadow map too unless it is
        // kept.
        let kept = self.keeps_shadows();
        // The depth buffer says nothing of what is beside `bounds`.
        let twice = bounds.is_none() && self.stage.culls_occluded();
        match twice {
            true => self.stage.record_first(encoder, !kept),
            false => self.stage.record_before(encoder, !kept),
        }
        if !kept {
            self.render_shadows(encoder);
        }
        let clear = wgpu::LoadOp::Clear(0.0);
        self.draw(encoder, target, bounds, clear, |stage, pass| {
            stage.draw_in(pass);
        });
        if bounds.is_none() && self.stage.record_again(encoder) {
            let load = wgpu::LoadOp::Load;
            self.draw(encoder, target, bounds, load, |stage, pass| {
                stage.draw_again_in(pass);
            });
        }
    }

    /// Draws only what was prepared for view `index`, without its shadows: see
    /// [`Renderer::render_all`].
    pub fn render_view(
        &self,
        index: usize,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        self.stage.record_view(index, encoder);
        let clear = wgpu::LoadOp::Clear(0.0);
        self.draw(encoder, target, bounds, clear, |stage, pass| {
            stage.draw_view_in(index, pass);
        });
    }

    /// A pass into `bounds` of `target` with the light bound, which `views`
    /// draws into. The depth buffer is as `depth_load` leaves it before.
    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
        depth_load: wgpu::LoadOp<f32>,
        views: impl FnOnce(&DrawStage, &mut wgpu::RenderPass<'_>),
    ) {
        let (Some((_, light)), Some(depth)) = (&self.bound, &self.depth) else {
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
            depth_stencil_attachment: Some(depth_attachment(depth, depth_load)),
            timestamp_writes: self.stage.render_times(PassKind::Draw, "Oneiroi Draw Pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !restrict(&mut pass, depth, bounds) {
            return;
        }
        pass.set_bind_group(HOST_LIGHT_GROUPS[0], light, &[]);
        views(&self.stage, &mut pass);
    }

    /// Draws the views of the shadow map into it, while the sun casts
    /// shadows. It is cleared even when there are none yet, so that
    /// nothing is shadowed by what was drawn before.
    fn render_shadows(&self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(_), Some(environment)) = (self.shadow, &self.environment) else {
            return;
        };
        *environment.shadow_content() = self.drawn_shadows();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Oneiroi Shadow Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(depth_attachment(
                environment.shadow_map(),
                wgpu::LoadOp::Clear(0.0),
            )),
            timestamp_writes: self
                .stage
                .render_times(PassKind::Shadow, "Oneiroi Shadow Pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.stage.draw_depth_in(&mut pass, 0..self.stage.views());
    }
}

/// `depth` as an attachment. 0 is as far away as it gets.
fn depth_attachment(
    depth: &wgpu::TextureView,
    load: wgpu::LoadOp<f32>,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view: depth,
        depth_ops: Some(wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        }),
        stencil_ops: None,
    }
}
