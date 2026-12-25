//! Holding the [`FrameBudget`] of a host which draws with wgpu.

use std::time::{Duration, Instant};

use oneiroi_core::budget::FrameBudget;

use crate::timestamps::Timestamps;

/// A [`FrameBudget`] which measures the frames itself: from [`HeldBudget::begin`] to
/// [`HeldBudget::end`], with everything the device does in between, whoever asked for
/// it.
///
/// The two timestamps are read some frames late and never waited for: 16 bytes a
/// frame, and nothing at all without a budget. On a device without
/// [`wgpu::Features::TIMESTAMP_QUERY`] nothing is held.
#[derive(Default)]
pub struct HeldBudget {
    budget: FrameBudget,
    times: Option<Timestamps<()>>,
    /// Where the frame which began writes its two timestamps.
    open: Option<(u32, u32)>,
    observed: Option<Instant>,
}

impl HeldBudget {
    /// Takes over what the device took for the frames before, and holds `budget` from
    /// now on. Returns the [strain](FrameBudget::strain) to draw this frame with. Only
    /// between handing over one frame and beginning the next.
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        budget: Option<Duration>,
    ) -> f32 {
        self.budget.set(budget);
        if self.budget.budget().is_none() {
            self.times = None;
            self.open = None;
            self.observed = None;
            return self.budget.strain();
        }
        let times = match &mut self.times {
            Some(times) => times,
            None => {
                let times = Timestamps::new(device, queue, 1, "Oneiroi Frame Time");
                match times {
                    Some(times) => self.times.insert(times),
                    None => return self.budget.strain(),
                }
            }
        };
        let (budget, observed) = (&mut self.budget, &mut self.observed);
        times.receive(|_, spans| {
            let now = Instant::now();
            for [begin, end] in spans {
                let since = observed.map_or(Duration::ZERO, |last| now - last);
                budget.observe(Duration::from_nanos((end - begin) as u64), since);
                *observed = Some(now);
            }
        });
        self.budget.strain()
    }

    /// The device begins with a frame here. Not called for a frame which says
    /// nothing about the next ones.
    pub fn begin(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(times) = &mut self.times else {
            return;
        };
        // A frame which began and never ended left its place.
        self.open = self.open.or_else(|| times.next(()));
        if let Some((begin, _)) = self.open {
            stamp(encoder, times.queries(), Some(begin), None);
        }
    }

    /// The device is done with the frame here. `encoder` is handed over after the one
    /// of [`HeldBudget::begin`], or is the same.
    pub fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(times), Some((_, end))) = (&mut self.times, self.open.take()) else {
            return;
        };
        stamp(encoder, times.queries(), None, Some(end));
        times.resolve(encoder);
    }
}

/// A pass which only writes the time, which needs no feature beyond that of timestamps.
fn stamp(
    encoder: &mut wgpu::CommandEncoder,
    query_set: &wgpu::QuerySet,
    begin: Option<u32>,
    end: Option<u32>,
) {
    encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("Oneiroi Frame Time"),
        timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: begin,
            end_of_pass_write_index: end,
        }),
    });
}
