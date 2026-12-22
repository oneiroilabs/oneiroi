//! What the executor measures of its own work, see [`Metrics`].

use std::time::Duration;

use oneiroi_core::engine::Metrics;

use super::{GpuExecutor, LevelStats};
use crate::timestamps::Timestamps;

/// How many passes one submit can give timestamps. More of them submit
/// early while they are measured.
pub(super) const TIMED_PASSES: u32 = 512;

/// What a pass with timestamps was recorded for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PassOf {
    /// The run, see [`GpuExecutor::run`].
    run: u32,
    /// The level of that run, `None` for joins between batches.
    level: Option<u32>,
}

/// How much of a level the device was measured for, by the level's index:
/// next to [`super::LevelStats`], filled in as timestamps arrive.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LevelTiming {
    /// How many passes the level was recorded in while the device was
    /// measured.
    pub(super) passes: u32,
    /// How many of those arrived measured.
    timed: u32,
    /// From where the first of those passes began to where the last
    /// ended, added up over submits.
    nanoseconds: f64,
}

impl GpuExecutor {
    /// What the executor measures from now on. [`Metrics::Cpu`] unless
    /// set. [`Metrics::Off`] leaves [`GpuExecutor::levels`] and
    /// [`GpuExecutor::take_phases`] empty and reads no clock;
    /// [`Metrics::Gpu`] gives the levels the device's time too, where the
    /// device has [`wgpu::Features::TIMESTAMP_QUERY`].
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.metrics = metrics;
        self.phases.set_on(metrics.cpu());
        self.cpu.set_metrics(metrics);
        if !metrics.cpu() {
            self.levels.clear();
            self.level_times.clear();
        }
        match (metrics.gpu(), self.times.is_some()) {
            (true, false) => {
                self.times = Timestamps::new(
                    &self.device,
                    &self.queue,
                    TIMED_PASSES,
                    "Oneiroi Pass Times",
                );
            }
            (false, true) => {
                // Whatever is recorded with timestamps already is resolved
                // with them.
                self.hand_over();
                self.times = None;
                self.wait_for_times = false;
            }
            (true, true) | (false, false) => {}
        }
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// Whether the device's time is measured: [`Metrics::Gpu`] on a device
    /// which can.
    pub fn measures_gpu(&self) -> bool {
        self.times.is_some()
    }

    /// Starts measuring how long the device takes for the compute passes,
    /// see [`GpuExecutor::take_gpu_time`]. Every submit then waits for the
    /// device, so wall clock times measured meanwhile mean little: for
    /// benchmarks. Returns whether the device can measure it.
    pub fn enable_profiling(&mut self) -> bool {
        self.set_metrics(Metrics::Gpu);
        self.wait_for_times = self.times.is_some();
        self.wait_for_times
    }

    /// How long the device worked on compute passes since the last call,
    /// if profiling is on, see [`GpuExecutor::enable_profiling`].
    pub fn take_gpu_time(&mut self) -> Option<Duration> {
        self.hand_over();
        self.times.as_ref()?;
        let nanoseconds = std::mem::take(&mut self.gpu_nanoseconds);
        Some(Duration::from_nanos(nanoseconds as u64))
    }

    /// Takes over the times of passes which arrived from the device since,
    /// into [`GpuExecutor::levels`]. Never waits: what arrives is what was
    /// handed over a frame or two before. Handing work over does this too.
    pub fn receive_times(&mut self) {
        let Some(mut times) = self.times.take() else {
            return;
        };
        times.receive(|passes, spans| self.took(passes, spans));
        self.times = Some(times);
    }

    /// The timestamps of `passes` arrived.
    fn took(&mut self, passes: &[PassOf], spans: &[[f64; 2]]) {
        self.gpu_nanoseconds += spans.iter().map(|[begin, end]| end - begin).sum::<f64>();
        attribute(
            self.run,
            passes,
            spans,
            &mut self.level_times,
            &mut self.levels,
        );
    }

    /// Where the pass which is about to begin writes its timestamps, if
    /// the device is measured and there is room.
    pub(super) fn pass_timestamps(&mut self) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let times = self.times.as_mut()?;
        let level = self.timing_level;
        if let Some(timing) = level.and_then(|level| self.level_times.get_mut(level as usize)) {
            timing.passes += 1;
        }
        let (begin, end) = times.next(PassOf {
            run: self.run,
            level,
        })?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: times.queries(),
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// Whether no more passes can get timestamps before the next submit.
    pub(super) fn timestamps_full(&self) -> bool {
        self.times.as_ref().is_some_and(|times| times.is_full())
    }

    /// Resolves the timestamps of what is about to be handed over.
    pub(super) fn resolve_times(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(times) = &mut self.times {
            times.resolve(encoder);
        }
    }

    /// After a submit: maps its timestamps, or for benchmarks waits for
    /// them.
    pub(super) fn submitted_times(&mut self) {
        self.receive_times();
        if self.wait_for_times {
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the device is alive while its executor is");
            self.receive_times();
        }
    }
}

/// Gives the levels of run `run` the time of their passes among `passes`,
/// which began and ended at `spans`. The passes of a level are next to
/// each other, and a level is as long as from the beginning of its first
/// pass to the end of its last: that includes waiting for what it reads
/// between them. A level gets its time once all of its passes arrived.
fn attribute(
    run: u32,
    passes: &[PassOf],
    spans: &[[f64; 2]],
    level_times: &mut [LevelTiming],
    levels: &mut [LevelStats],
) {
    let mut start = 0;
    while start < passes.len() {
        let of = passes[start];
        let len = passes[start..]
            .iter()
            .take_while(|pass| **pass == of)
            .count();
        let spans = &spans[start..start + len];
        start += len;
        let (Some(level), true) = (of.level, of.run == run) else {
            continue;
        };
        let Some(timing) = level_times.get_mut(level as usize) else {
            continue;
        };
        let begin = spans.iter().map(|span| span[0]).fold(f64::MAX, f64::min);
        let end = spans.iter().map(|span| span[1]).fold(0.0, f64::max);
        timing.nanoseconds += (end - begin).max(0.0);
        timing.timed += len as u32;
        if timing.timed == timing.passes
            && let Some(stats) = levels.get_mut(level as usize)
        {
            stats.gpu = Some(Duration::from_nanos(timing.nanoseconds as u64));
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn pass(run: u32, level: Option<u32>) -> PassOf {
        PassOf { run, level }
    }

    fn timing(passes: u32) -> LevelTiming {
        LevelTiming {
            passes,
            ..LevelTiming::default()
        }
    }

    const US: f64 = 1000.0;

    #[test]
    fn a_level_lasts_from_its_first_pass_to_its_last() {
        // Level 0 in two passes with 2 us between them, where the second
        // waited for the first; level 1 in one.
        let passes = [pass(7, Some(0)), pass(7, Some(0)), pass(7, Some(1))];
        let spans = [[0.0, 3.0 * US], [5.0 * US, 9.0 * US], [9.0 * US, 10.0 * US]];
        let mut times = [timing(2), timing(1)];
        let mut levels = [LevelStats::default(); 2];
        attribute(7, &passes, &spans, &mut times, &mut levels);
        assert_eq!(levels[0].gpu, Some(Duration::from_micros(9)));
        assert_eq!(levels[1].gpu, Some(Duration::from_micros(1)));
    }

    #[test]
    fn a_level_split_over_submits_waits_for_all_of_its_passes() {
        // The calls filled up and the level was handed over in two parts:
        // each part counts from its own beginning, not the time between.
        let mut times = [timing(2)];
        let mut levels = [LevelStats::default()];
        attribute(
            1,
            &[pass(1, Some(0))],
            &[[0.0, 4.0 * US]],
            &mut times,
            &mut levels,
        );
        assert_eq!(levels[0].gpu, None, "half of it is no time of it");
        attribute(
            1,
            &[pass(1, Some(0))],
            &[[500.0 * US, 503.0 * US]],
            &mut times,
            &mut levels,
        );
        assert_eq!(levels[0].gpu, Some(Duration::from_micros(7)));
    }

    #[test]
    fn what_arrives_late_finds_only_its_own_run() {
        // Timestamps of the run before and of joins between batches, which
        // arrive after this run began, change none of its levels.
        let passes = [pass(3, Some(0)), pass(4, None), pass(4, Some(0))];
        let spans = [
            [0.0, 50.0 * US],
            [50.0 * US, 60.0 * US],
            [60.0 * US, 62.0 * US],
        ];
        let mut times = [timing(1)];
        let mut levels = [LevelStats::default()];
        attribute(4, &passes, &spans, &mut times, &mut levels);
        assert_eq!(levels[0].gpu, Some(Duration::from_micros(2)));
    }

    #[test]
    fn a_level_with_a_pass_left_unmeasured_gets_no_time() {
        // Three passes were recorded, but every buffer was on its way when
        // the third began, so it went without timestamps.
        let mut times = [timing(3)];
        let mut levels = [LevelStats::default()];
        let passes = [pass(0, Some(0)), pass(0, Some(0))];
        let spans = [[0.0, 1.0 * US], [1.0 * US, 2.0 * US]];
        attribute(0, &passes, &spans, &mut times, &mut levels);
        assert_eq!(levels[0].gpu, None);
    }
}
