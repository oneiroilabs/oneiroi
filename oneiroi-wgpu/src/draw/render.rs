//! Drawing the views.

use std::ops::Range;

use oneiroi_core::shader::{LOD_BUCKETS, LOD_DRAW_ARGS, LOD_MESH_ARGS};

use super::{
    DrawStage,
    times::PassKind,
    view::{Draw, Prepared},
};
use crate::mesh::restrict;

/// Draws what was prepared for a view into a pass which is begun already,
/// with its material if that has a pipeline.
fn draw(pass: &mut wgpu::RenderPass<'_>, stage: &DrawStage, prepared: &Prepared) {
    // Drawn in slices: a draw for every batch, each with its own pipeline.
    if let Some(batches) = &prepared.batches {
        for batch in &batches.draws {
            match batch.material {
                Some(key) => {
                    let (Some(Some(pipeline)), Some(lighting)) =
                        (stage.materials.get(&key), stage.lighting_bind_group(false))
                    else {
                        continue;
                    };
                    pass.set_pipeline(&pipeline.pipeline);
                    pass.set_bind_group(1, lighting, &[]);
                }
                None => {
                    let Some(Some(pipeline)) = stage.pipelines.get(&prepared.key) else {
                        continue;
                    };
                    pass.set_pipeline(&pipeline.pipeline);
                }
            }
            pass.set_bind_group(0, &batch.bind_group, &[]);
            record(pass, &prepared.draw, batch.block);
        }
        return;
    }
    let material = prepared.material.as_ref().and_then(|material| {
        let pipeline = stage.materials.get(&material.key)?.as_ref()?;
        let lighting = stage.lighting_bind_group(false)?;
        Some((pipeline, &material.bind_group, lighting))
    });
    if let Some((pipeline, bind_group, lighting)) = material {
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_bind_group(1, lighting, &[]);
        record(pass, &prepared.draw, 0);
        return;
    }
    let Some(pipeline) = stage.pipelines.get(&prepared.key).and_then(Option::as_ref) else {
        return;
    };
    pass.set_pipeline(&pipeline.pipeline);
    pass.set_bind_group(0, &prepared.bind_group, &[]);
    record(pass, &prepared.draw, 0);
}

/// Draws the depth of what was prepared for a view of the shadow map, if
/// its pipeline is ready: until then it casts no shadow.
fn draw_depth(pass: &mut wgpu::RenderPass<'_>, stage: &DrawStage, prepared: &Prepared) {
    if let Some(batches) = &prepared.batches {
        for batch in &batches.draws {
            let Some(key) = batch.material else {
                continue;
            };
            let Some(Some(pipeline)) = stage.materials.get(&key) else {
                continue;
            };
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &batch.bind_group, &[]);
            if key.reads_material() {
                let Some(lighting) = stage.lighting_bind_group(true) else {
                    continue;
                };
                pass.set_bind_group(1, lighting, &[]);
            }
            record(pass, &prepared.draw, batch.block);
        }
        return;
    }
    let Some(material) = &prepared.material else {
        return;
    };
    let Some(Some(pipeline)) = stage.materials.get(&material.key) else {
        return;
    };
    pass.set_pipeline(&pipeline.pipeline);
    pass.set_bind_group(0, &material.bind_group, &[]);
    // A mask reads its images with the samplers of the lighting group.
    if material.key.reads_material() {
        let Some(lighting) = stage.lighting_bind_group(true) else {
            return;
        };
        pass.set_bind_group(1, lighting, &[]);
    }
    record(pass, &prepared.draw, 0);
}

/// The draw call of what was prepared, its pipeline and bind groups set,
/// of the batch whose state starts at byte `block`.
fn record(pass: &mut wgpu::RenderPass<'_>, draw: &Draw, block: u64) {
    match draw {
        Draw::Vertices {
            vertices,
            instances,
        } => pass.draw(0..*vertices, 0..*instances),
        Draw::Indirect { buffer } => pass.draw_indirect(buffer, 0),
        Draw::Tasks { state } => pass.draw_mesh_tasks_indirect(state, block + LOD_MESH_ARGS * 4),
        // Every bucket a draw of its own, most of them without anything in
        // it, handed over at once.
        Draw::Buckets { state, vertices } => {
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.multi_draw_indirect(state, block + LOD_DRAW_ARGS * 4, LOD_BUCKETS as u32);
        }
    }
}

impl DrawStage {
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
        let Some(Some(_)) = self.pipelines.get(&prepared.key) else {
            return;
        };
        self.record_work(encoder, std::iter::once((index, view)));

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
            timestamp_writes: self.render_times(PassKind::Draw, "Oneiroi Draw Pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !restrict(&mut pass, &view.depth, bounds) {
            return;
        }

        draw(&mut pass, self, prepared);
    }

    /// Draws what was prepared for every view into `bounds` of `target`,
    /// in one pass with the depth of the first view: values seen from the
    /// same camera, which hide each other where they should. The views of
    /// the shadow map, see [`DrawStage::shadow_view`], are drawn into it
    /// before, in a pass of their own, unless it is kept, see
    /// [`DrawStage::keep_shadows`].
    pub fn render_all(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        let seen = || {
            self.views
                .iter()
                .enumerate()
                .filter(|(index, _)| !self.is_shadow_view(*index))
                .map(|(_, view)| view)
        };
        let Some(first) = seen().next() else {
            return;
        };
        // The work of all views at once, of the shadow map too unless it is
        // kept: views of the same type go through each step of the prepass
        // together.
        self.record_before(encoder);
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
            timestamp_writes: self.render_times(PassKind::Draw, "Oneiroi Draw All Pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !restrict(&mut pass, &first.depth, bounds) {
            return;
        }
        self.draw_in(&mut pass);
    }

    /// Records the compute work of every view, and the shadow map if it has
    /// to be drawn: what has to happen before [`DrawStage::draw_in`], in the
    /// same encoder, for a host with passes of its own.
    pub fn record_before(&self, encoder: &mut wgpu::CommandEncoder) {
        let kept = self.keeps_shadows();
        let views = self.views.iter().enumerate();
        self.record_work(
            encoder,
            views.filter(|(index, _)| !(kept && self.is_shadow_view(*index))),
        );
        if !kept {
            self.render_shadows(encoder);
        }
    }

    /// Draws every view into a pass a host began, with a colour attachment
    /// of the format and samples of the stage and a depth attachment of
    /// `Depth32Float`, reversed. The host sets the viewport. Pipelines and
    /// bind groups 0 and 1 are different after it. The light of a host, see
    /// [`DrawStage::use_host_light`], is bound before it.
    pub fn draw_in(&self, pass: &mut wgpu::RenderPass<'_>) {
        for (index, view) in self.views.iter().enumerate() {
            if self.is_shadow_view(index) {
                continue;
            }
            if let Some(prepared) = &view.prepared {
                draw(pass, self, prepared);
            }
        }
    }

    /// Draws the depth of those of `views` which are [shadow
    /// views](DrawStage::shadow_view) into a pass a host began for a shadow map
    /// of its own: with nothing but a depth attachment of `Depth32Float` and one
    /// sample, reversed. The host sets the viewport. As many maps as there are
    /// can be drawn from one stage, whose compute work
    /// [`DrawStage::record_before`] then records once for all of them.
    pub fn draw_depth_in(&self, pass: &mut wgpu::RenderPass<'_>, views: Range<usize>) {
        for index in views {
            let prepared = self
                .views
                .get(index)
                .and_then(|view| view.prepared.as_ref());
            if let Some(prepared) = prepared.filter(|_| self.is_shadow_view(index)) {
                draw_depth(pass, self, prepared);
            }
        }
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
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: environment.shadow_map(),
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: self.render_times(PassKind::Shadow, "Oneiroi Shadow Pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        for (index, view) in self.views.iter().enumerate() {
            if !self.is_shadow_view(index) {
                continue;
            }
            if let Some(prepared) = &view.prepared {
                draw_depth(&mut pass, self, prepared);
            }
        }
    }
}
