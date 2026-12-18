//! Drawing the views.

use oneiroi_core::shader::{CULL_DRAW, LOD_BUCKETS, LOD_DRAW_ARGS, LOD_MESH_ARGS};

use super::{
    DrawStage,
    view::{Draw, Prepared},
};
use crate::mesh::restrict;

/// Draws what was prepared for a view into a pass which is begun already,
/// with its material if that has a pipeline.
fn draw(pass: &mut wgpu::RenderPass<'_>, stage: &DrawStage, prepared: &Prepared) {
    let material = prepared.material.as_ref().and_then(|material| {
        let pipeline = stage.materials.get(&material.key)?.as_ref()?;
        let environment = stage.environment.as_ref()?;
        Some((pipeline, &material.bind_group, environment))
    });
    if let Some((pipeline, bind_group, environment)) = material {
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_bind_group(1, environment.bind_group(), &[]);
        record(pass, prepared);
        return;
    }
    let Some(pipeline) = stage.pipelines.get(&prepared.key).and_then(Option::as_ref) else {
        return;
    };
    pass.set_pipeline(&pipeline.pipeline);
    pass.set_bind_group(0, &prepared.bind_group, &[]);
    record(pass, prepared);
}

/// The draw call of what was prepared, its pipeline and bind groups set.
fn record(pass: &mut wgpu::RenderPass<'_>, prepared: &Prepared) {
    match &prepared.draw {
        Draw::Vertices {
            vertices,
            instances,
        } => pass.draw(0..*vertices, 0..*instances),
        Draw::Indirect { buffer } => pass.draw_indirect(buffer, CULL_DRAW * 4),
        Draw::Tasks { state } => pass.draw_mesh_tasks_indirect(state, LOD_MESH_ARGS * 4),
        // Every bucket a draw of its own, most of them without anything in
        // it, handed over at once.
        Draw::Buckets { state, vertices } => {
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.multi_draw_indirect(state, LOD_DRAW_ARGS * 4, LOD_BUCKETS as u32);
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
            timestamp_writes: self.render_times("Oneiroi Draw Pass"),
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
        self.record_work(encoder, self.views.iter().enumerate());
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
            timestamp_writes: self.render_times("Oneiroi Draw All Pass"),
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
            draw(&mut pass, self, prepared);
        }
    }
}
