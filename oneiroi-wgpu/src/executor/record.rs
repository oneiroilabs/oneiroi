//! Recording the dispatches of a level into compute passes, and handing
//! them over.

use oneiroi_core::{
    compute::CALL_WINDOW,
    device::{Dispatch, Runs},
};

use super::GpuExecutor;

/// How many words of calls the ring holds before work is handed over.
pub(super) const RING_WORDS: u32 = 1 << 18;

impl GpuExecutor {
    pub(super) fn new_encoder(&self) -> wgpu::CommandEncoder {
        self.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Oneiroi"),
            })
    }

    /// Hands over all work which was recorded.
    pub(super) fn hand_over(&mut self) {
        let start = self.plan.phases.start();
        self.submit_untimed();
        self.plan.phases.since("submit", start);
    }

    fn submit_untimed(&mut self) {
        // Joins wait for the work after them, see `gather_ranges`.
        self.record_level();
        self.end_pass();
        if let Some(mut encoder) = self.encoder.take() {
            self.resolve_times(&mut encoder);
            self.queue.submit([encoder.finish()]);
            self.plan.stats.submits += 1;
            self.submitted_times();
            self.map_requests();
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
    pub(super) fn end_pass(&mut self) {
        self.pass = None;
        self.pass_pages = None;
    }

    /// Records everything the level dispatches, pass by pass.
    pub(super) fn record_level(&mut self) {
        if self.plan.level.is_empty() {
            return;
        }
        let start = self.plan.phases.start();
        let submitted = self.plan.phases.get("submit");
        let mut level = std::mem::take(&mut self.plan.level);
        for round in level.rounds() {
            for dispatch in round {
                let (start, end) = (dispatch.calls.start, dispatch.calls.end);
                let calls = &level.calls()[start as usize..end as usize];
                let pipeline = self.pipeline_of(dispatch.runs);
                self.record_dispatch(dispatch, &pipeline, calls);
            }
            // The next round, or the next level, reads what this one made.
            self.end_pass();
        }
        level.clear();
        self.plan.level = level;
        // A full ring is handed over on the way, which counts as submitting.
        let submitting = self.plan.phases.get("submit") - submitted;
        if let Some(start) = start {
            self.plan
                .phases
                .add("record", start.elapsed().saturating_sub(submitting));
        }
    }

    fn pipeline_of(&self, runs: Runs) -> wgpu::ComputePipeline {
        let pipeline = match runs {
            Runs::Kernel { node, pass } => self.pipelines[node.id]
                .as_ref()
                .and_then(|pipeline| pipeline.pipelines[pass].as_ref()),
            Runs::Gather => self.bindless.as_ref().map(|bindless| &bindless.gather),
        };
        pipeline.expect("only what is ready is planned").clone()
    }

    /// Records a dispatch which runs `pipeline` for every one of `calls` into
    /// the compute pass being recorded, which it begins if there is none.
    fn record_dispatch(
        &mut self,
        dispatch: &Dispatch,
        pipeline: &wgpu::ComputePipeline,
        calls: &[u32],
    ) {
        // Hands over what was recorded when the ring is full, which ends
        // the pass.
        let offset = self.push_calls(calls);
        let pages = self.bind_group();
        let calls = self.bindless.as_ref().unwrap().calls.clone();
        if self.pass.is_none() {
            self.begin_pass(dispatch.runs.label());
        }
        let pass = self.pass.as_mut().expect("begun right above");
        if self.pass_pages.as_ref() != Some(&pages) {
            pass.set_bind_group(0, &pages, &[]);
            self.pass_pages = Some(pages);
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, &calls, &[offset]);
        let (x, y) = dispatch.groups;
        pass.dispatch_workgroups(x, y, 1);
        self.plan.stats.dispatches += 1;
    }

    fn begin_pass(&mut self, label: &str) {
        if self.timestamps_full() {
            self.hand_over();
        }
        let mut encoder = self.encoder.take().unwrap_or_else(|| self.new_encoder());
        let pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes: self.pass_timestamps(),
            })
            .forget_lifetime();
        self.encoder = Some(encoder);
        self.pass = Some(pass);
        self.plan.stats.passes += 1;
    }
}
