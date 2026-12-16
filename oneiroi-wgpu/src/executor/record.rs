//! Recording the dispatches of a level into compute passes, and handing
//! them over.

use oneiroi_core::shader::CALL_WINDOW;

use super::{GpuExecutor, profiler::PROFILED_PASSES};

/// How many words of calls the ring holds before work is handed over.
pub(super) const RING_WORDS: u32 = 1 << 18;

/// The dispatches of one level of the work, recorded once all of it is
/// known, so that everything which can run together shares a compute pass.
#[derive(Default)]
pub(super) struct Level {
    /// In the order they were asked for.
    pub(super) dispatches: Vec<Dispatch>,
    /// The calls of every dispatch, one after the other.
    pub(super) calls: Vec<u32>,
}

pub(super) struct Dispatch {
    /// Which pass of the level it runs in. A stage of a kernel has to be
    /// done before its next stage or its outputs read it, so stage `n`
    /// runs in pass `n`, and the outputs after the last stage. Kernels
    /// without stages run all in the first.
    pub(super) step: u32,
    pub(super) label: &'static str,
    pub(super) pipeline: wgpu::ComputePipeline,
    /// Where its calls are in [`Level::calls`].
    pub(super) calls: std::ops::Range<u32>,
    pub(super) groups: (u32, u32),
}

impl Level {
    fn clear(&mut self) {
        self.dispatches.clear();
        self.calls.clear();
    }
}

impl GpuExecutor {
    #[expect(dead_code, reason = "not called yet")]
    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Oneiroi"),
                })
        })
    }

    /// Hands over all work which was recorded.
    pub(super) fn hand_over(&mut self) {
        let start = std::time::Instant::now();
        self.submit_untimed();
        self.phases.since("submit", start);
    }

    fn submit_untimed(&mut self) {
        // Joins wait for whatever comes next, see `gather_pieces`.
        self.record_level();
        self.end_pass();
        if let Some(mut encoder) = self.encoder.take() {
            let measured = self.profiler.as_ref().map_or(0, |profiler| profiler.used);
            if let Some(profiler) = self.profiler.as_ref().filter(|_| measured > 0) {
                encoder.resolve_query_set(&profiler.queries, 0..measured, &profiler.resolved, 0);
                encoder.copy_buffer_to_buffer(
                    &profiler.resolved,
                    0,
                    &profiler.read,
                    0,
                    measured as u64 * 8,
                );
            }
            self.queue.submit([encoder.finish()]);
            self.stats.submits += 1;
            if measured > 0 {
                self.read_timestamps(measured);
            }
        }
        self.ring_cursor = 0;
    }

    /// Puts calls into the ring and returns the dynamic offset in bytes
    /// they are found at.
    fn push_calls(&mut self, calls: &[u32]) -> u32 {
        debug_assert!(calls.len() <= CALL_WINDOW as usize);
        let align = self.ring_alignment;
        let mut offset = self.ring_cursor.div_ceil(align) * align;
        if offset + CALL_WINDOW > RING_WORDS {
            // Full: what was recorded goes first, then the ring is free.
            self.hand_over();
            offset = 0;
        }
        self.queue
            .write_buffer(&self.ring, offset as u64 * 4, bytemuck::cast_slice(calls));
        self.ring_cursor = offset + calls.len() as u32;
        offset * 4
    }

    /// Ends the compute pass being recorded, so that what is recorded
    /// after it sees everything recorded before.
    fn end_pass(&mut self) {
        self.pass = None;
        self.pass_pages = None;
    }

    /// Records everything the level dispatches, pass by pass.
    pub(super) fn record_level(&mut self) {
        if self.level.dispatches.is_empty() {
            return;
        }
        let start = std::time::Instant::now();
        let submitted = self.phases.get("submit");
        let mut level = std::mem::take(&mut self.level);
        // Stable, so that each pass keeps the order the dispatches were
        // asked for in.
        level.dispatches.sort_by_key(|dispatch| dispatch.step);
        let mut step = level.dispatches[0].step;
        for dispatch in &level.dispatches {
            if dispatch.step != step {
                self.end_pass();
                step = dispatch.step;
            }
            let calls = &level.calls[dispatch.calls.start as usize..dispatch.calls.end as usize];
            self.record_untimed(dispatch.label, &dispatch.pipeline, calls, dispatch.groups);
        }
        // The next level reads what this one made.
        self.end_pass();
        level.clear();
        self.level = level;
        // A full ring is handed over on the way, which counts as submitting.
        let submitting = self.phases.get("submit") - submitted;
        self.phases
            .add("record", start.elapsed().saturating_sub(submitting));
    }

    /// Records a dispatch which runs `pipeline` for every call into the
    /// compute pass being recorded, which it begins if there is none.
    fn record_untimed(
        &mut self,
        label: &str,
        pipeline: &wgpu::ComputePipeline,
        calls: &[u32],
        groups: (u32, u32),
    ) {
        // Hands over what was recorded when the ring is full, which ends
        // the pass.
        let offset = self.push_calls(calls);
        let pages = self.bind_group();
        let calls = self.bindless.as_ref().unwrap().calls.clone();
        if self.pass.is_none() {
            self.begin_pass(label);
        }
        let pass = self.pass.as_mut().expect("begun right above");
        if self.pass_pages.as_ref() != Some(&pages) {
            pass.set_bind_group(0, &pages, &[]);
            self.pass_pages = Some(pages);
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, &calls, &[offset]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
        self.stats.dispatches += 1;
    }

    fn begin_pass(&mut self, label: &str) {
        if self
            .profiler
            .as_ref()
            .is_some_and(|profiler| profiler.used == PROFILED_PASSES * 2)
        {
            self.hand_over();
        }
        let encoder = self.encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Oneiroi"),
                })
        });
        let timestamp_writes = self.profiler.as_mut().map(|profiler| {
            let first = profiler.used;
            profiler.used += 2;
            wgpu::ComputePassTimestampWrites {
                query_set: &profiler.queries,
                beginning_of_pass_write_index: Some(first),
                end_of_pass_write_index: Some(first + 1),
            }
        });
        let pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes,
            })
            .forget_lifetime();
        self.pass = Some(pass);
        self.stats.passes += 1;
    }
}
