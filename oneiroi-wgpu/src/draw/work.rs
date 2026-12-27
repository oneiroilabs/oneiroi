//! The compute work of the views, recorded right before the draw.

use oneiroi_shaders::{
    LOD_CLEARED, LOD_DRAW_BATCH_WORDS, LOD_LOOK_ARGS, LOD_QUAD_ARGS, LOD_SORT_ARGS, LOD_SPLIT_ARGS,
    LOD_TRIANGLES, LOD_VIEWS_WORDS, OcclusionTest, SCATTER_CELLS_ARGS, SCATTER_CLEARED,
    SCATTER_TILES_ARGS, VISIBLE_HEADER, WORKGROUPS_PER_ROW,
};

use super::{
    DrawStage,
    blocks::{BlockPipelines, BlockStep},
    counts::COUNTED_WORDS,
    cull::CullPipelines,
    lod::{Prepass, PrepassViews, ViewPrepass},
    pipelines::DrawKey,
    scatter::DISPATCH_WORDS,
    times::PassKind,
    view::{BlockWork, CullBy, CullWork, EachWork, View},
};

/// Workgroups for `count` of something, `per` in each, as many in one
/// dimension as fit and the rest in the next: see [`WORKGROUPS_PER_ROW`].
pub(super) fn wrapped(count: u32, per: u32) -> (u32, u32) {
    let workgroups = count.div_ceil(per);
    (
        workgroups.min(WORKGROUPS_PER_ROW),
        workgroups.div_ceil(WORKGROUPS_PER_ROW),
    )
}

impl DrawStage {
    /// Records the culling of references one by one.
    fn record_each<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &CullPipelines,
        works: impl Iterator<Item = &'a EachWork> + Clone,
        frame: u32,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Oneiroi Cull"),
            timestamp_writes: self.compute_times(PassKind::Cull, "Oneiroi Cull"),
        });
        for work in works.clone() {
            if let CullBy::Clusters(clusters) = &work.by {
                clusters.record(&mut pass, pipelines);
            }
        }
        for work in works {
            pass.set_bind_group(0, &work.bind_group, &[]);
            if let Some(occlusion) = &work.occlusion {
                pass.set_bind_group(2, occlusion, &[frame]);
            }
            let each = pipelines.each(work.occlusion.is_some());
            match &work.by {
                CullBy::Rows => pass.set_pipeline(&each.rows),
                CullBy::Places => pass.set_pipeline(&each.placed),
                CullBy::Clusters(clusters) => {
                    pass.set_bind_group(1, clusters.bind_group(), &[]);
                    pass.set_pipeline(&each.clustered);
                }
            }
            let (x, y) = wrapped(work.references, 64);
            pass.dispatch_workgroups(x, y, 1);
            // A prepass reads the lists themselves.
            if work.finishes {
                pass.set_pipeline(&pipelines.finish);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
    }

    /// Records the culling of places of blocks, each step of all of them in a pass: they
    /// wait for the step before once, and not each for the one before it.
    fn record_blocks<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &BlockPipelines,
        works: impl Iterator<Item = &'a BlockWork> + Clone,
        test: OcclusionTest,
        frame: u32,
    ) {
        for work in works.clone() {
            work.clear(encoder, test);
        }
        for step in BlockStep::ALL {
            let works = works.clone().filter(|work| work.has(step));
            if works.clone().next().is_none() {
                continue;
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(step.label()),
                timestamp_writes: self.compute_times(PassKind::Cull, step.label()),
            });
            for work in works {
                work.record(step, &mut pass, pipelines, frame);
            }
        }
    }

    /// Records what views compute before they are drawn: the culling of all of
    /// them in one pass, then each step of their LOD prepass in one pass, and the
    /// references to what they counted. Returns whether there was any.
    ///
    /// Recorded into the encoder of the draw: a separate submit leaves the GPU
    /// idle between the two.
    ///
    /// Views which leave out what is hidden `test` for that. After the first draw all of it
    /// is done again for those, in the same buffers, as nothing reads them any more.
    pub(super) fn record_work<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        views: impl Iterator<Item = (usize, &'a View)> + Clone,
        test: OcclusionTest,
    ) -> bool {
        let again = test == OcclusionTest::Now;
        let frame = (self.occlusion.as_ref()).map_or(0, |occlusion| occlusion.offset(test));
        // The arguments of all views, in one write per buffer before the work which
        // reads them.
        if let Some(queue) = &self.queue {
            self.uniforms.lock().expect("never poisoned").upload(queue);
        }
        let work = views.filter_map(|(index, view)| {
            let prepared = view.prepared.as_ref()?;
            let pipeline = self.pipelines.get(&prepared.key)?.as_ref()?;
            Some((index, view, prepared, pipeline))
        });
        let culled = work.clone().filter_map(|(_, view, prepared, _)| {
            Some((view.culling.as_ref()?, prepared.work.cull.as_ref()?))
        });
        let mut recorded = false;
        if let Some(pipelines) = &self.cull
            && culled.clone().next().is_some()
        {
            recorded = true;
            for (culling, _) in culled.clone() {
                encoder.clear_buffer(&culling.visible, 0, Some(4 * VISIBLE_HEADER));
            }
            if test == OcclusionTest::Last {
                for hidden in work
                    .clone()
                    .filter_map(|(_, view, ..)| view.hidden.as_ref())
                {
                    encoder.clear_buffer(hidden, 0, None);
                }
            }
            let each = culled.clone().filter_map(|(_, cull)| match cull {
                CullWork::Each(each) => Some(each),
                CullWork::Blocks(_) => None,
            });
            let blocks = culled.filter_map(|(_, cull)| match cull {
                CullWork::Blocks(blocks) => Some(blocks),
                CullWork::Each(_) => None,
            });
            if each.clone().next().is_some() {
                self.record_each(encoder, pipelines, each, frame);
            }
            if blocks.clone().next().is_some() {
                self.record_blocks(encoder, &pipelines.blocks, blocks, test, frame);
            }
        }

        // References on points are made where culling would be: the cells which
        // can be seen, their tiles, and the points of those, each step of
        // all views in one pass, the arguments of the next copied out in
        // between.
        let scattered = work.clone().filter_map(|(_, _, prepared, _)| {
            let scatter = prepared.work.scatter.as_ref()?;
            Some((scatter, self.scatter.get(scatter.source)?.as_ref()?))
        });
        if scattered.clone().next().is_some() {
            recorded = true;
            for (scatter, _) in scattered.clone() {
                encoder.clear_buffer(
                    &scatter.work,
                    SCATTER_CLEARED.start * 4,
                    Some((SCATTER_CLEARED.end - SCATTER_CLEARED.start) * 4),
                );
                encoder.clear_buffer(&scatter.visible, 0, Some(4 * VISIBLE_HEADER));
            }
            let reference_args = |encoder: &mut wgpu::CommandEncoder| {
                for (scatter, _) in scattered.clone() {
                    encoder.copy_buffer_to_buffer(
                        &scatter.work,
                        SCATTER_CELLS_ARGS * 4,
                        &scatter.dispatch,
                        0,
                        DISPATCH_WORDS * 4,
                    );
                }
            };
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Oneiroi Scatter Elements"),
                    timestamp_writes: self
                        .compute_times(PassKind::Scatter, "Oneiroi Scatter Elements"),
                });
                for (scatter, pipelines) in scattered.clone() {
                    pass.set_bind_group(0, &scatter.bind_group, &[]);
                    pass.set_pipeline(&pipelines.elements);
                    let (x, y) = wrapped(scatter.elements, 64);
                    pass.dispatch_workgroups(x, y, 1);
                    pass.set_pipeline(&pipelines.cells_args);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
            reference_args(encoder);
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Oneiroi Scatter Cells"),
                    timestamp_writes: self
                        .compute_times(PassKind::Scatter, "Oneiroi Scatter Cells"),
                });
                for (scatter, pipelines) in scattered.clone() {
                    pass.set_bind_group(0, &scatter.bind_group, &[]);
                    pass.set_pipeline(&pipelines.cells);
                    pass.dispatch_workgroups_indirect(&scatter.dispatch, SCATTER_CELLS_ARGS * 4);
                    pass.set_pipeline(&pipelines.tiles_args);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
            reference_args(encoder);
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Oneiroi Scatter Points"),
                    timestamp_writes: self
                        .compute_times(PassKind::Scatter, "Oneiroi Scatter Points"),
                });
                for (scatter, pipelines) in scattered {
                    pass.set_bind_group(0, &scatter.bind_group, &[]);
                    pass.set_pipeline(&pipelines.points);
                    pass.dispatch_workgroups_indirect(&scatter.dispatch, SCATTER_TILES_ARGS * 4);
                    pass.set_pipeline(&pipelines.finish);
                    pass.dispatch_workgroups(1, 1, 1);
                }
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
        // Each also with the most draw batches any of them has.
        type Together<'a> = (DrawKey, &'a Prepass, Vec<&'a ViewPrepass>, u32);
        let mut together: Vec<Together> = Vec::new();
        for (_, prepared, prepass, _, bound) in prepasses.clone() {
            let draw_batches = prepared.work.draw_batches;
            match together.iter_mut().find(|(key, prepass, views, _)| {
                *key == prepared.key
                    && views[0].page == bound.page
                    && (views.len() as u32) < prepass.views.unwrap_or(1)
            }) {
                Some((_, _, views, max_draw_batches)) => {
                    views.push(bound);
                    *max_draw_batches = (*max_draw_batches).max(draw_batches);
                }
                None => together.push((prepared.key, prepass, vec![bound], draw_batches)),
            }
        }
        let prepasses_kept = {
            let Some(device) = &self.device else {
                return recorded;
            };
            let mut cached = self.kept_prepasses[again as usize]
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut kept = Vec::with_capacity(together.len());
            for (key, prepass, views, max_draw_batches) in &together {
                let page = &views[0].page;
                let found = match cached
                    .iter()
                    .position(|kept| kept.is_for(*key, page, views))
                {
                    Some(at) => cached.swap_remove(at),
                    None => PrepassViews::new(device, prepass, *key, page, views),
                };
                kept.push((
                    *prepass,
                    (views.len() as u32, *max_draw_batches),
                    found.bind_group.clone(),
                    found.args.clone(),
                    found.dispatch.clone(),
                ));
                cached.push(found);
            }
            // What no view went through this time is let go.
            let first = cached.len() - kept.len();
            cached.drain(..first);
            kept
        };

        for (_, prepared, _, buffers, _) in prepasses.clone() {
            match prepared.work.draw_batches {
                1 => encoder.clear_buffer(
                    &buffers.state,
                    LOD_CLEARED.start * 4,
                    Some((LOD_CLEARED.end - LOD_CLEARED.start) * 4),
                ),
                // What all draw batches count, the counts and cursors of each.
                draw_batches => encoder.clear_buffer(
                    &buffers.state,
                    0,
                    Some(u64::from(draw_batches) * LOD_DRAW_BATCH_WORDS * 4),
                ),
            }
        }
        for (_, _, _, args, _) in &prepasses_kept {
            encoder.clear_buffer(args, 0, None);
        }
        let reference_args = |encoder: &mut wgpu::CommandEncoder| {
            for (_, _, _, args, dispatch) in &prepasses_kept {
                encoder.copy_buffer_to_buffer(args, 0, dispatch, 0, LOD_VIEWS_WORDS * 4);
            }
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split Args"),
                timestamp_writes: self.compute_times(PassKind::Prepass, "Oneiroi Lod Split Args"),
            });
            for (prepass, (views, _), bind_group, _, _) in &prepasses_kept {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.split_args);
                pass.dispatch_workgroups(1, 1, *views);
            }
        }
        reference_args(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split"),
                timestamp_writes: self.compute_times(PassKind::Prepass, "Oneiroi Lod Split"),
            });
            for (prepass, (views, _), bind_group, _, dispatch) in &prepasses_kept {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.split);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SPLIT_ARGS * 4);
                pass.set_pipeline(&prepass.split_done);
                pass.dispatch_workgroups(1, 1, *views);
            }
        }
        reference_args(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Look"),
                timestamp_writes: self.compute_times(PassKind::Prepass, "Oneiroi Lod Look"),
            });
            for (prepass, _, bind_group, _, dispatch) in &prepasses_kept {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.look);
                pass.dispatch_workgroups_indirect(dispatch, LOD_LOOK_ARGS * 4);
            }
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Sort"),
                timestamp_writes: self.compute_times(PassKind::Prepass, "Oneiroi Lod Sort"),
            });
            for (prepass, (views, max_draw_batches), bind_group, _, dispatch) in &prepasses_kept {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.buckets);
                pass.dispatch_workgroups(*max_draw_batches, 1, *views);
                pass.set_pipeline(&prepass.sort);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SORT_ARGS * 4);
            }
        }
        // In a pass of their own behind the one which writes how many there are.
        let quads = || {
            prepasses
                .clone()
                .filter_map(|(_, prepared, _, buffers, _)| {
                    Some((prepared.work.quads.as_ref()?, &buffers.state))
                })
        };
        if let Some(pipelines) = &self.cull
            && quads().next().is_some()
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Quads"),
                timestamp_writes: self.compute_times(PassKind::Prepass, "Oneiroi Quads"),
            });
            pass.set_pipeline(&pipelines.quads);
            for (bind_group, state) in quads() {
                pass.set_bind_group(0, bind_group, &[]);
                pass.dispatch_workgroups_indirect(state, LOD_QUAD_ARGS * 4);
            }
        }
        let mut copied = false;
        for (index, prepared, _, buffers, _) in prepasses {
            if prepared.work.count && !again && index < self.counts.views() {
                encoder.copy_buffer_to_buffer(
                    &buffers.state,
                    LOD_TRIANGLES * 4,
                    &self.counts.readback.buffer,
                    index as u64 * COUNTED_WORDS * 4,
                    COUNTED_WORDS * 4,
                );
                copied = true;
            }
        }
        if copied {
            self.counts.readback.copied();
        }
        true
    }
}
