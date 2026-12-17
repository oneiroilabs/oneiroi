//! The compute work of the views, handed over right before the draw.

use std::sync::atomic::Ordering;

use oneiroi_core::shader::{
    FOLD, LOD_CLEARED, LOD_LOOK_ARGS, LOD_SCATTER_ARGS, LOD_SPLIT_ARGS, LOD_TRIANGLES,
    LOD_VIEWS_WORDS, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_TILES_ARGS,
};

use super::{
    DrawStage,
    counts::COUNTED_WORDS,
    lod::{Prepass, PrepassGroup, ViewPrepass},
    pipelines::Kind,
    scatter::DISPATCH_WORDS,
    view::View,
};

/// Workgroups for `count` of something, `per` in each, as many in one
/// dimension as fit and the rest in the next: see [`FOLD`].
fn folded(count: u32, per: u32) -> (u32, u32) {
    let groups = count.div_ceil(per);
    (groups.min(FOLD), groups.div_ceil(FOLD))
}

/// EXPERIMENT: where the work of the views goes, from ONEIROI_WORK.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum WorkMode {
    /// A submit of its own (default).
    Own,
    /// Its own command buffer, in the caller's submit.
    Together,
    /// The caller's encoder, before the draw.
    Draw,
}

pub(super) fn work_mode() -> WorkMode {
    static MODE: std::sync::OnceLock<WorkMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("ONEIROI_WORK").as_deref() {
        Ok("together") => WorkMode::Together,
        Ok("draw") => WorkMode::Draw,
        _ => WorkMode::Own,
    })
}

impl DrawStage {
    /// Hands over what views compute before they are drawn, in a command
    /// buffer of its own, before the draw is recorded: the culling of all
    /// of them in one pass, then the steps of their LOD prepass, each step
    /// of all of them in one pass, and the copies of what they counted.
    ///
    /// Not into the encoder of the draw: on an RX 7800 XT (Vulkan, AMD
    /// driver) task and mesh shaders in the same command buffer as the
    /// prepass sometimes saw it unfinished, and whole values went missing
    /// for a frame. Barriers which name the task and mesh stages did not
    /// help, a submission of its own does.
    pub(super) fn submit_work<'a>(&self, views: impl Iterator<Item = (usize, &'a View)> + Clone) {
        let Some((device, queue)) = &self.gpu else {
            return;
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Oneiroi Views Work"),
        });
        if self.record_work(&mut encoder, views) {
            match work_mode() {
                WorkMode::Together => *self.held_work.lock().unwrap() = Some(encoder.finish()),
                _ => {
                    queue.submit([encoder.finish()]);
                }
            }
        }
    }

    /// EXPERIMENT: the work held back with ONEIROI_WORK=together, for the
    /// caller to submit in the same call as the draw, before it.
    pub fn take_work(&self) -> Option<wgpu::CommandBuffer> {
        self.held_work.lock().unwrap().take()
    }

    /// Records the work of [`DrawStage::submit_work`], and whether there
    /// was any.
    pub(super) fn record_work<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        views: impl Iterator<Item = (usize, &'a View)> + Clone,
    ) -> bool {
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
                timestamp_writes: self.compute_times("Oneiroi Cull"),
            });
            for (_, bind_group, instances) in culled {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&pipelines.cull);
                let (x, y) = folded(instances, 64);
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
                    timestamp_writes: self.compute_times("Oneiroi Scatter Elements"),
                });
                for (scatter, pipelines) in scattered.clone() {
                    pass.set_bind_group(0, &scatter.bind_group, &[]);
                    pass.set_pipeline(&pipelines.elements);
                    let (x, y) = folded(scatter.elements, 64);
                    pass.dispatch_workgroups(x, y, 1);
                    pass.set_pipeline(&pipelines.cells_args);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
            copy_args(encoder);
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Oneiroi Scatter Cells"),
                    timestamp_writes: self.compute_times("Oneiroi Scatter Cells"),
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
                    timestamp_writes: self.compute_times("Oneiroi Scatter Points"),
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
        let mut together: Vec<((&'static str, Kind), &Prepass, Vec<&ViewPrepass>)> = Vec::new();
        for (_, prepared, prepass, _, bound) in prepasses.clone() {
            match together.iter_mut().find(|(key, prepass, views)| {
                *key == prepared.key
                    && views[0].page == bound.page
                    && (views.len() as u32) < prepass.views.unwrap_or(1)
            }) {
                Some((_, _, views)) => views.push(bound),
                None => together.push((prepared.key, prepass, vec![bound])),
            }
        }
        let groups = {
            let Some((device, _)) = &self.gpu else {
                return recorded;
            };
            let mut cached = self
                .prepass_groups
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut kept = Vec::with_capacity(together.len());
            for (key, prepass, views) in &together {
                let page = &views[0].page;
                let group = match cached
                    .iter()
                    .position(|group| group.is_for(*key, page, views))
                {
                    Some(at) => cached.swap_remove(at),
                    None => PrepassGroup::new(device, prepass, *key, page, views),
                };
                kept.push((
                    *prepass,
                    views.len() as u32,
                    group.bind_group.clone(),
                    group.args.clone(),
                    group.dispatch.clone(),
                ));
                cached.push(group);
            }
            // What no view went through this time is let go.
            let first = cached.len() - kept.len();
            cached.drain(..first);
            kept
        };

        for (_, _, _, buffers, _) in prepasses.clone() {
            encoder.clear_buffer(
                &buffers.state,
                LOD_CLEARED.start * 4,
                Some((LOD_CLEARED.end - LOD_CLEARED.start) * 4),
            );
        }
        for (_, _, _, args, _) in &groups {
            encoder.clear_buffer(args, 0, None);
        }
        let copy_args = |encoder: &mut wgpu::CommandEncoder| {
            for (_, _, _, args, dispatch) in &groups {
                encoder.copy_buffer_to_buffer(args, 0, dispatch, 0, LOD_VIEWS_WORDS * 4);
            }
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split Args"),
                timestamp_writes: self.compute_times("Oneiroi Lod Split Args"),
            });
            for (prepass, views, bind_group, _, _) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.split_args);
                pass.dispatch_workgroups(1, 1, *views);
            }
        }
        copy_args(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Split"),
                timestamp_writes: self.compute_times("Oneiroi Lod Split"),
            });
            for (prepass, views, bind_group, _, dispatch) in &groups {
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
                timestamp_writes: self.compute_times("Oneiroi Lod Look"),
            });
            for (prepass, _, bind_group, _, dispatch) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.look);
                pass.dispatch_workgroups_indirect(dispatch, LOD_LOOK_ARGS * 4);
            }
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Lod Sort"),
                timestamp_writes: self.compute_times("Oneiroi Lod Sort"),
            });
            for (prepass, views, bind_group, _, dispatch) in &groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.set_pipeline(&prepass.buckets);
                pass.dispatch_workgroups(1, 1, *views);
                pass.set_pipeline(&prepass.scatter);
                pass.dispatch_workgroups_indirect(dispatch, LOD_SCATTER_ARGS * 4);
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
