//! Measuring how long the device works on each pass of the draw stage.

use std::{sync::Mutex, time::Duration};

use oneiroi_core::engine::Metrics;

use super::DrawStage;
use crate::timestamps::Timestamps;

/// Timestamps at the start and end of every pass of a frame, which arrive a
/// frame or two later, see [`crate::timestamps`].
pub(super) struct PassTimes {
    /// The query set of `timestamps`, which passes borrow while they are
    /// recorded.
    queries: wgpu::QuerySet,
    /// Behind a lock, since passes are recorded through `&DrawStage`.
    timestamps: Mutex<Timestamps<(PassKind, &'static str)>>,
    /// What arrived last, see [`DrawStage::pass_times`].
    last: Vec<PassTime>,
}

/// What a pass of the draw stage does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassKind {
    /// Culls references against the view.
    Cull,
    /// Makes references on points.
    Scatter,
    /// A step of the LOD prepass, which finds the detail of every piece.
    Prepass,
    /// Draws into the shadow map.
    Shadow,
    /// Draws what is seen.
    Draw,
}

/// When the device worked on a pass of a frame, from the start of the
/// first pass of that frame.
#[derive(Clone, Copy, Debug)]
pub struct PassTime {
    pub kind: PassKind,
    pub label: &'static str,
    pub start: Duration,
    pub end: Duration,
}

impl PassTime {
    /// How long the device worked on the pass.
    pub fn length(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }
}

/// How many passes one frame can measure. Those beyond are not measured.
const TIMED_PASSES: u32 = 256;

impl PassTimes {
    fn lock(&self) -> std::sync::MutexGuard<'_, Timestamps<(PassKind, &'static str)>> {
        self.timestamps
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Where the next pass, `label`, writes its timestamps, if there is
    /// room for it.
    fn next(&self, kind: PassKind, label: &'static str) -> Option<(&wgpu::QuerySet, u32, u32)> {
        let (begin, end) = self.lock().next((kind, label))?;
        Some((&self.queries, begin, end))
    }
}

impl DrawStage {
    /// What the stage measures from now on: only [`Metrics::Gpu`] means
    /// anything to it, which times every pass on a device that can, see
    /// [`DrawStage::pass_times`]. Off unless set.
    pub fn set_metrics(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, metrics: Metrics) {
        match (metrics.gpu(), self.times.is_some()) {
            (true, false) => {
                self.times = Timestamps::new(device, queue, TIMED_PASSES, "Oneiroi Pass Times")
                    .map(|timestamps| PassTimes {
                        queries: timestamps.queries().clone(),
                        timestamps: Mutex::new(timestamps),
                        last: Vec::new(),
                    });
            }
            (false, true) => self.times = None,
            (true, true) | (false, false) => {}
        }
    }

    /// Whether the passes are timed: [`Metrics::Gpu`] on a device which can.
    pub fn measures_gpu(&self) -> bool {
        self.times.is_some()
    }

    /// Starts measuring how long the device works on each pass, see
    /// [`DrawStage::take_pass_times`]. Returns whether the device can.
    pub fn time_passes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        self.set_metrics(device, queue, Metrics::Gpu);
        self.times.is_some()
    }

    /// Stops measuring the passes.
    pub fn stop_timing_passes(&mut self) {
        self.times = None;
    }

    /// The timestamps of compute pass `label`, while passes are timed.
    pub(super) fn compute_times(
        &self,
        kind: PassKind,
        label: &'static str,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let (query_set, begin, end) = self.times.as_ref()?.next(kind, label)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// Where render pass `label` of whoever draws writes its timestamps, while
    /// passes are timed: it is then among [`DrawStage::pass_times`].
    pub fn render_times(
        &self,
        kind: PassKind,
        label: &'static str,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let (query_set, begin, end) = self.times.as_ref()?.next(kind, label)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// Hands the timestamps of the passes so far over to be read, into
    /// `encoder`, which has to be submitted after the draw. Once it was,
    /// [`DrawStage::receive_pass_times`] picks them up.
    pub fn resolve_pass_times(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(times) = &self.times {
            times.lock().resolve(encoder);
        }
    }

    /// Maps the timestamps which were resolved and handed over since, and
    /// takes over those which arrived, see [`DrawStage::pass_times`].
    /// Never waits: what arrives is what a frame or two before resolved.
    /// Call it before preparing the next frame, never between resolving
    /// and handing that over.
    pub fn receive_pass_times(&mut self) {
        let Some(times) = &mut self.times else {
            return;
        };
        let last = &mut times.last;
        times
            .timestamps
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .receive(|passes, spans| {
                let first = spans.first().map_or(0.0, |span| span[0]);
                let since = |at: f64| Duration::from_nanos((at - first).max(0.0) as u64);
                last.clear();
                last.extend(
                    passes
                        .iter()
                        .zip(spans)
                        .map(|((kind, label), [start, end])| PassTime {
                            kind: *kind,
                            label,
                            start: since(*start),
                            end: since(*end),
                        }),
                );
            });
    }

    /// When the device worked on each pass of the latest frame whose
    /// timestamps arrived, in order, see [`DrawStage::receive_pass_times`].
    /// The time between one pass's end and the next's start is time the
    /// device was given nothing of this stage to do.
    pub fn pass_times(&self) -> &[PassTime] {
        self.times.as_ref().map_or(&[], |times| &times.last)
    }

    /// [`DrawStage::pass_times`] of what [`DrawStage::resolve_pass_times`]
    /// recorded, once that was submitted. Waits for the device: only for
    /// benchmarks.
    pub fn take_pass_times(&mut self, device: &wgpu::Device) -> Vec<PassTime> {
        if self.times.is_none() {
            return Vec::new();
        }
        self.receive_pass_times();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its draw stage is");
        self.receive_pass_times();
        std::mem::take(&mut self.times.as_mut().expect("checked above").last)
    }
}
