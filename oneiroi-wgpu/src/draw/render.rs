//! Drawing the views.

use std::ops::Range;

use oneiroi_shaders::{LOD_DRAW_ARGS, LOD_DRAWS, LOD_MESH_ARGS, OcclusionTest};

use super::{
    DrawStage,
    view::{Draw, Prepared, View},
};

/// Draws what was prepared for a view into a pass which is begun already,
/// with its material if that has a pipeline.
fn draw(pass: &mut wgpu::RenderPass<'_>, stage: &DrawStage, prepared: &Prepared) {
    // Drawn in slices: a draw for every draw batch, each with its own pipeline.
    if let Some(draw_batches) = &prepared.draw_batches {
        for batch in &draw_batches.draws {
            match batch.material {
                Some(key) => {
                    let (Some(Some(pipeline)), Some(materials)) =
                        (stage.materials.get(&key), stage.materials_bind_group())
                    else {
                        continue;
                    };
                    pass.set_pipeline(&pipeline.pipeline);
                    pass.set_bind_group(1, materials, &[]);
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
        let materials = stage.materials_bind_group()?;
        Some((pipeline, &material.bind_group, materials))
    });
    if let Some((pipeline, bind_group, materials)) = material {
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_bind_group(1, materials, &[]);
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
    if let Some(draw_batches) = &prepared.draw_batches {
        for batch in &draw_batches.draws {
            let Some(key) = batch.material else {
                continue;
            };
            let Some(Some(pipeline)) = stage.materials.get(&key) else {
                continue;
            };
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &batch.bind_group, &[]);
            if key.reads_material() {
                let Some(materials) = stage.materials_bind_group() else {
                    continue;
                };
                pass.set_bind_group(1, materials, &[]);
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
    // A mask reads its images with the samplers of all materials.
    if material.key.reads_material() {
        let Some(materials) = stage.materials_bind_group() else {
            return;
        };
        pass.set_bind_group(1, materials, &[]);
    }
    record(pass, &prepared.draw, 0);
}

/// The draw call of what was prepared, its pipeline and bind groups set,
/// of the draw batch whose state starts at byte `block`.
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
        Draw::Buckets { state, grid } => {
            pass.set_vertex_buffer(0, grid.corners.slice(..));
            pass.set_index_buffer(grid.indices.slice(..), wgpu::IndexFormat::Uint16);
            pass.multi_draw_indexed_indirect(state, block + LOD_DRAW_ARGS * 4, LOD_DRAWS as u32);
        }
    }
}

impl DrawStage {
    /// Records the compute work of every view, without that of [shadow
    /// views](DrawStage::shadow_view) unless `shadows`, if their maps stay as
    /// they are: what has to happen before [`DrawStage::draw_in`] and
    /// [`DrawStage::draw_depth_in`], in the same encoder. Views of the same type
    /// go through each step of the prepass together.
    pub fn record_before(&self, encoder: &mut wgpu::CommandEncoder, shadows: bool) {
        self.record_for(encoder, shadows, OcclusionTest::Off);
    }

    fn record_for(&self, encoder: &mut wgpu::CommandEncoder, shadows: bool, test: OcclusionTest) {
        let views = self.views.iter().enumerate();
        self.record_work(
            encoder,
            views.filter(|(index, _)| shadows || !self.is_shadow_view(*index)),
            test,
        );
    }

    /// Whether anything prepared leaves out what is hidden, see [`DrawStage::cull_occluded`].
    pub fn culls_occluded(&self) -> bool {
        self.occlusion.is_some() && self.views.iter().any(View::culls_occluded)
    }

    /// [`DrawStage::record_before`], but what was hidden in the last frame is left out.
    /// [`DrawStage::record_again`] has to follow after the draw, or things may be missing.
    pub fn record_first(&self, encoder: &mut wgpu::CommandEncoder, shadows: bool) {
        if let Some(occlusion) = &self.occlusion {
            occlusion.begin();
        }
        self.record_for(encoder, shadows, OcclusionTest::Last);
    }

    /// Finds what [`DrawStage::record_first`] left out though it is seen, once all else is drawn
    /// into the depth buffer of [`DrawStage::cull_occluded`]. [`DrawStage::draw_again_in`]
    /// draws it, on top of what is there.
    pub fn record_again(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(occlusion) = &self.occlusion else {
            return;
        };
        occlusion.record_mips(self, encoder);
        let views = self.views.iter().enumerate();
        let views = views.filter(|(_, view)| view.culls_occluded());
        self.record_work(encoder, views, OcclusionTest::Now);
    }

    /// Draws what [`DrawStage::record_again`] found, like [`DrawStage::draw_in`].
    pub fn draw_again_in(&self, pass: &mut wgpu::RenderPass<'_>) {
        for view in self.views.iter().filter(|view| view.culls_occluded()) {
            if let Some(prepared) = &view.prepared {
                draw(pass, self, prepared);
            }
        }
    }

    /// [`DrawStage::record_before`] for view `index` alone.
    pub fn record_view(&self, index: usize, encoder: &mut wgpu::CommandEncoder) {
        let view = self.views.get(index).map(|view| (index, view));
        self.record_work(encoder, view.into_iter(), OcclusionTest::Off);
    }

    /// Draws every view into a pass a host began, with a colour attachment
    /// of the format and samples of the stage and a depth attachment of
    /// `Depth32Float`, reversed. The host sets the viewport. Pipelines and
    /// bind groups 0 and 1 are different after it. The light, see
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

    /// Draws view `index` alone, see [`DrawStage::draw_in`].
    pub fn draw_view_in(&self, index: usize, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(prepared) = self
            .views
            .get(index)
            .and_then(|view| view.prepared.as_ref())
        {
            draw(pass, self, prepared);
        }
    }

    /// How many views there are, the ones with nothing to draw too.
    pub fn views(&self) -> usize {
        self.views.len()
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
}
