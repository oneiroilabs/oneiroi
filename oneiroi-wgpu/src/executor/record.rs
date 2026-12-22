//! Recording the dispatches of a level into compute passes, and handing
//! them over.

use oneiroi_core::shader::CALL_WINDOW;

use super::GpuExecutor;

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
        let start = self.phases.start();
        self.submit_untimed();
        self.phases.since("submit", start);
    }

    fn submit_untimed(&mut self) {
        // Joins wait for whatever comes next, see `gather_pieces`.
        self.record_level();
        self.end_pass();
        if let Some(mut encoder) = self.encoder.take() {
            self.resolve_times(&mut encoder);
            self.queue.submit([encoder.finish()]);
            self.stats.submits += 1;
            self.submitted_times();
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
        let start = self.phases.start();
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
        if let Some(start) = start {
            self.phases
                .add("record", start.elapsed().saturating_sub(submitting));
        }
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
        if self.timestamps_full() {
            self.hand_over();
        }
        if self.encoder.is_none() {
            self.encoder = Some(self.device.create_command_encoder(
                &wgpu::CommandEncoderDescriptor {
                    label: Some("Oneiroi"),
                },
            ));
        }
        let mut encoder = self.encoder.take().expect("made right above");
        let pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes: self.pass_timestamps(),
            })
            .forget_lifetime();
        self.encoder = Some(encoder);
        self.pass = Some(pass);
        self.stats.passes += 1;
    }
}
