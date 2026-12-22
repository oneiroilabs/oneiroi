//! Measuring how long the device works on each pass of the draw stage.

use std::{sync::Mutex, time::Duration};

use super::DrawStage;

/// Timestamps at the start and end of every pass of a frame, for
/// benchmarks: reading them waits for the device.
pub(super) struct PassTimes {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    read: wgpu::Buffer,
    /// The passes given timestamps since the last read, in order.
    passes: Mutex<Vec<&'static str>>,
    /// Nanoseconds per tick of a timestamp.
    period: f64,
}

/// When the device worked on a pass of a frame, from the start of the
/// first pass of that frame.
#[derive(Clone, Copy, Debug)]
pub struct PassTime {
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
    /// Where the next pass, `label`, writes its timestamps, if there is
    /// room for it.
    fn next(&self, label: &'static str) -> Option<(&wgpu::QuerySet, u32, u32)> {
        let mut passes = self
            .passes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let at = passes.len() as u32;
        if at >= TIMED_PASSES {
            return None;
        }
        passes.push(label);
        Some((&self.queries, at * 2, at * 2 + 1))
    }
}

impl DrawStage {
    /// Starts measuring how long the device works on each pass, see
    /// [`DrawStage::take_pass_times`]. Returns whether the device can.
    pub fn time_passes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return false;
        }
        let count = TIMED_PASSES * 2;
        let bytes = count as u64 * 8;
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Pass Times"),
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        self.times = Some(PassTimes {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("Oneiroi Pass Times"),
                ty: wgpu::QueryType::Timestamp,
                count,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            passes: Mutex::new(Vec::new()),
            period: queue.get_timestamp_period() as f64,
        });
        true
    }

    /// Stops measuring the passes.
    pub fn stop_timing_passes(&mut self) {
        self.times = None;
    }

    /// The timestamps of compute pass `label`, while passes are timed.
    pub(super) fn compute_times(
        &self,
        label: &'static str,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let (query_set, begin, end) = self.times.as_ref()?.next(label)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// The timestamps of render pass `label`, while passes are timed.
    pub(super) fn render_times(
        &self,
        label: &'static str,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let (query_set, begin, end) = self.times.as_ref()?.next(label)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// Hands the timestamps of the passes so far over to be read, into
    /// `encoder`, which has to be submitted after the draw.
    pub fn resolve_pass_times(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(times) = &self.times else {
            return;
        };
        let used = times
            .passes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len() as u32;
        if used == 0 {
            return;
        }
        encoder.resolve_query_set(&times.queries, 0..used * 2, &times.resolved, 0);
        encoder.copy_buffer_to_buffer(&times.resolved, 0, &times.read, 0, used as u64 * 16);
    }

    /// When the device worked on each pass since the last call, in order,
    /// once what [`DrawStage::resolve_pass_times`] recorded was submitted.
    /// The time between one pass's end and the next's start is time the
    /// device was given nothing of this stage to do. Waits for the device:
    /// only for benchmarks.
    pub fn take_pass_times(&self, device: &wgpu::Device) -> Vec<PassTime> {
        let Some(times) = &self.times else {
            return Vec::new();
        };
        let passes = std::mem::take(
            &mut *times
                .passes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if passes.is_empty() {
            return Vec::new();
        }
        let bytes = passes.len() as u64 * 16;
        times
            .read
            .map_async(wgpu::MapMode::Read, ..bytes, |result| {
                result.expect("the pass times are only read here")
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its draw stage is");
        let ticks: Vec<u64> = {
            let mapped = times
                .read
                .get_mapped_range(..bytes)
                .expect("the buffer was mapped right above");
            // Mapped memory is only as aligned as the driver placed the
            // buffer, which can be less than a tick needs.
            bytemuck::pod_collect_to_vec(&mapped)
        };
        times.read.unmap();
        let first = ticks[0];
        let since = |tick: u64| {
            Duration::from_nanos((tick.saturating_sub(first) as f64 * times.period) as u64)
        };
        passes
            .into_iter()
            .zip(ticks.as_chunks::<2>().0)
            .map(|(label, [start, end])| PassTime {
                label,
                start: since(*start),
                end: since(*end),
            })
            .collect()
    }
}
