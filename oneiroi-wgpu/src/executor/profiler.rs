//! Measuring how long the device works on compute passes.

use super::GpuExecutor;

/// Measures how long the device works on compute passes, with a timestamp
/// at the start and at the end of each.
pub(super) struct Profiler {
    pub(super) queries: wgpu::QuerySet,
    pub(super) resolved: wgpu::Buffer,
    pub(super) read: wgpu::Buffer,
    /// Timestamps written since the last submit.
    pub(super) used: u32,
    /// Nanoseconds per tick of a timestamp.
    period: f64,
    /// The time of all passes measured so far.
    nanoseconds: f64,
}

/// How many passes one submit can measure. More of them submit early.
pub(super) const PROFILED_PASSES: u32 = 512;

impl GpuExecutor {
    /// Starts measuring how long the device takes for the compute passes,
    /// see [`GpuExecutor::take_gpu_time`]. Every submit then waits for the
    /// device, so wall clock times measured meanwhile mean little. Returns
    /// whether the device can measure it.
    pub fn enable_profiling(&mut self) -> bool {
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return false;
        }
        if self.profiler.is_none() {
            let count = PROFILED_PASSES * 2;
            let bytes = count as u64 * 8;
            self.profiler = Some(Profiler {
                queries: self.device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("Oneiroi Passes"),
                    ty: wgpu::QueryType::Timestamp,
                    count,
                }),
                resolved: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Passes"),
                    size: bytes,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }),
                read: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Passes"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                used: 0,
                period: self.queue.get_timestamp_period() as f64,
                nanoseconds: 0.0,
            });
        }
        true
    }

    /// How long the device worked on compute passes since the last call,
    /// if profiling is on.
    pub fn take_gpu_time(&mut self) -> Option<std::time::Duration> {
        self.hand_over();
        let profiler = self.profiler.as_mut()?;
        let nanoseconds = std::mem::take(&mut profiler.nanoseconds);
        Some(std::time::Duration::from_nanos(nanoseconds as u64))
    }

    /// Adds up the time between the timestamps of each pass. Waits for the
    /// device to get there.
    pub(super) fn read_timestamps(&mut self, measured: u32) {
        let profiler = self.profiler.as_mut().expect("only called while profiling");
        let bytes = measured as u64 * 8;
        profiler
            .read
            .map_async(wgpu::MapMode::Read, ..bytes, |result| {
                result.expect("the timestamps are only read here")
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
        {
            let mapped = profiler
                .read
                .get_mapped_range(..bytes)
                .expect("the buffer was mapped right above");
            // Mapped memory is only as aligned as the driver placed the
            // buffer, which can be less than a tick needs.
            let ticks: Vec<u64> = bytemuck::pod_collect_to_vec(&mapped);
            for [start, end] in ticks.as_chunks::<2>().0 {
                profiler.nanoseconds += end.saturating_sub(*start) as f64 * profiler.period;
            }
        }
        profiler.read.unmap();
        profiler.used = 0;
    }
}
