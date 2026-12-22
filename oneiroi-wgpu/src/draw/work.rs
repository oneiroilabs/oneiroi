//! The compute work of the views, recorded right before the draw.

use std::sync::atomic::Ordering;

use oneiroi_core::shader::{
    LOD_BATCH_WORDS, LOD_CLEARED, LOD_LOOK_ARGS, LOD_SORT_ARGS, LOD_SPLIT_ARGS, LOD_TRIANGLES,
    LOD_VIEWS_WORDS, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_TILES_ARGS, WORKGROUPS_PER_ROW,
};

use super::{
    DrawStage,
    counts::COUNTED_WORDS,
    lod::{Prepass, PrepassViews, ViewPrepass},
    pipelines::DrawKey,
    scatter::DISPATCH_WORDS,
    times::PassKind,
    view::View,
};

/// Workgroups for `count` of something, `per` in each, as many in one
/// dimension as fit and the rest in the next: see [`WORKGROUPS_PER_ROW`].
fn wrapped(count: u32, per: u32) -> (u32, u32) {
    let workgroups = count.div_ceil(per);
    (
        workgroups.min(WORKGROUPS_PER_ROW),
        workgroups.div_ceil(WORKGROUPS_PER_ROW),
    )
}

impl DrawStage {
    /// Records what views compute before they are drawn into `encoder`,
    /// before the draw: the culling of all of them in one pass, then the
    /// steps of their LOD prepass, each step of all of them in one pass,
    /// and the copies of what they counted. Returns whether there was any.
    ///
    /// In the encoder of the draw, not a submission of its own: on an
    /// RX 7800 XT a submission between them left the device idle for
    /// 0.05 ms a frame (0.9 ms under RGP), the CPU's time from one submit
    /// to the next. It was a submission of its own while the mesh path
    /// had a task shader: task and mesh shaders in the same command buffer
    /// as the prepass sometimes saw it unfinished, and whole values went
    /// missing for a frame. The mesh path has no task shader since.
    pub(super) fn record_work<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        views: impl Iterator<Item = (usize, &'a View)> + Clone,
    ) -> bool {
        // The arguments of every view, in one write before the work which
        // reads them: per view and kind of arguments, the writes took
        // 6 ms of an RX 7800 XT's frame of 2000 tubes before.
        if let Some(queue) = &self.queue {
            self.uniforms.lock().expect("never poisoned").upload(queue);
        }
        let work = views.filter_map(|(index, view)| {
            let prepared = view.prepared.as_ref()?;
            let pipeline = self.pipelines.get(&prepared.key)?.as_ref()?;
            Some((index, view, prepared, pipeline))
        });
        let culled = work.clone().filter_map(|(_, view, prepared, _)| {
            let (bind_group, instances) = prepared.work.cull.as_ref()?;
            Some((view.culling.as_ref()?, bind_group, *instances))
        });
        let mut recorded = false;
        if let Some(pipelines) = &self.cull
            && culled.clone().next().is_some()
        {
            recorded = true;
            for (culling, _, _) in culled.clone() {
                encoder.clear_buffer(&culling.visible, 0, Some(4));
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Cull"),
                timestamp_writes: self.compute_times(PassKind::Cull, "Oneiroi Cull"),
            });
            for (_, bind_group, instances) in culled {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&pipelines.cull);
                let (x, y) = wrapped(instances, 64);
                pass.dispatch_workgroups(x, y, 1);
                pass.set_pipeline(&pipelines.finish);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }

        // Copies on points are made where culling would be: the cells which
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
                encoder.clear_buffer(&scatter.visible, 0, Some(4));
            }
            let copy_args = |encoder: &mut wgpu::CommandEncoder| {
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
            copy_args(encoder);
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
            copy_args(encoder);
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
        // Each also with the most batches any of them has.
        type Together<'a> = (DrawKey, &'a Prepass, Vec<&'a ViewPrepass>, u32);
        let mut together: Vec<Together> = Vec::new();
        for (_, prepared, prepass, _, bound) in prepasses.clone() {
            let batches = prepared.work.batches;
            match together.iter_mut().find(|(key, prepass, views, _)| {
                *key == prepared.key
                    && views[0].page == bound.page
                    && (views.len() as u32) < prepass.views.unwrap_or(1)
            }) {
                Some((_, _, views, max_batches)) => {
                    views.push(bound);
                    *max_batches = (*max_batches).max(batches);
                }
                None => together.push((prepared.key, prepass, vec![bound], batches)),
            }
        }
        let prepasses_kept = {
            let Some(device) = &self.device else {
                return recorded;
            };
            let mut cached = self
                .kept_prepasses
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut kept = Vec::with_capacity(together.len());
            for (key, prepass, views, max_batches) in &together {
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
                    (views.len() as u32, *max_batches),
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
            match prepared.work.batches {
                1 => encoder.clear_buffer(
                    &buffers.state,
                    LOD_CLEARED.start * 4,
                    Some((LOD_CLEARED.end - LOD_CLEARED.start) * 4),
                ),
                // What all batches count, the counts and cursors of each.
                batches => encoder.clear_buffer(
                    &buffers.state,
                    0,
                    Some(u64::from(batches) * LOD_BATCH_WORDS * 4),
                ),
            }
        }
        for (_, _, _, args, _) in &prepasses_kept {
            encoder.clear_buffer(args, 0, None);
        }
        let copy_args = |encoder: &mut wgpu::CommandEncoder| {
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
        copy_args(encoder);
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
        copy_args(encoder);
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
            for (prepass, (views, max_batches), bind_group, _, dispatch) in &prepasses_kept {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.buckets);
                pass.dispatch_workgroups(*max_batches, 1, *views);
                pass.set_pipeline(&prepass.sort);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SORT_ARGS * 4);
            }
        }
        let mut copied = false;
        for (index, prepared, _, buffers, _) in prepasses {
            if prepared.work.count && index < self.counts.views() {
                encoder.copy_buffer_to_buffer(
                    &buffers.state,
                    LOD_TRIANGLES * 4,
                    &self.counts.readback,
                    index as u64 * COUNTED_WORDS * 4,
                    COUNTED_WORDS * 4,
                );
                copied = true;
            }
        }
        if copied {
            self.counts.copied.store(true, Ordering::Release);
        }
        true
    }
}
