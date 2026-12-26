//! Holding the time a host has for a frame, by drawing coarser while it takes longer.

use std::time::Duration;

/// How much coarser than what can be seen things are drawn, so that the device is
/// done with a frame in the time a host has for it.
///
/// It is given the time of the *whole* frame on the device, not only of what is
/// drawn here. A device with time to spare lowers its clock, and the same work then
/// takes up to 1.6 times as long: it would look too slow for a budget which is
/// much shorter than the time between two frames. So a budget is that time: 16.6 ms
/// for 60 frames a second.
///
/// Times may arrive some frames late, or not for every frame.
#[derive(Debug, Clone)]
pub struct FrameBudget {
    budget: Option<Duration>,
    strain: f32,
    /// The time observed before, as a share of the budget.
    before: Option<f32>,
}

impl Default for FrameBudget {
    fn default() -> Self {
        Self {
            budget: None,
            strain: 1.0,
            before: None,
        }
    }
}

impl FrameBudget {
    /// It never draws coarser than this many times what can be seen.
    pub const MOST: f32 = 2.0;
    /// The share of the budget it stays in. Not all of it: the time of a frame moves
    /// with the view, and what is late is seen as a stutter. Between the two nothing
    /// changes, so it does not swing.
    const BAND: (f32, f32) = (0.8, 0.95);
    /// How fast the strain rises, per second, at twice the time there is.
    const RISE: f32 = 8.0;
    /// How fast it falls, per second: too slow to be seen as a jump.
    const FALL: f32 = 1.0;
    /// Times further apart than this say little about how fast it may change.
    const STEP: Duration = Duration::from_millis(100);

    /// How long the device may take for a frame, or `None` to always draw as fine as
    /// can be seen.
    pub fn set(&mut self, budget: Option<Duration>) {
        let budget = budget.filter(|budget| !budget.is_zero());
        if budget != self.budget {
            self.budget = budget;
            self.before = None;
        }
        if budget.is_none() {
            self.strain = 1.0;
        }
    }

    pub fn budget(&self) -> Option<Duration> {
        self.budget
    }

    /// The device took `took` for a frame, and `since` passed since the last time which
    /// was observed.
    pub fn observe(&mut self, took: Duration, since: Duration) {
        let Some(budget) = self.budget else {
            return;
        };
        let share = took.as_secs_f32() / budget.as_secs_f32();
        // A single frame which stands out, as when shaders arrive, changes nothing.
        let before = self.before.replace(share).unwrap_or(share);
        let step = since.min(Self::STEP).as_secs_f32();
        let (low, high) = Self::BAND;
        let (least, most) = (share.min(before), share.max(before));
        if least > high {
            self.strain += (least - high).min(1.0) * Self::RISE * step;
        } else if most < low {
            self.strain -= Self::FALL * step;
        }
        self.strain = self.strain.clamp(1.0, Self::MOST);
    }

    /// How many times larger than what can be seen the limits of what is drawn are:
    /// 1 without a budget and while it is held.
    pub fn strain(&self) -> f32 {
        self.strain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A device whose times arrive some frames late and are off by a few percent.
    struct Device {
        /// Milliseconds at the full clock which no detail changes.
        fixed: f32,
        /// Milliseconds at the full clock without strain. Falls with the pixels a reference
        /// is measured in, as it does for a forest.
        detail: f32,
        /// Milliseconds between two frames.
        interval: f32,
        late: VecDeque<f32>,
        frames: u32,
    }

    impl Device {
        const LATE: usize = 3;
        /// How much longer work takes at the clock of a device with time to spare, and
        /// the share of the interval it has to be under for that, as measured on an
        /// RX 7800 XT.
        const SLOW: f32 = 1.6;
        const SPARE: f32 = 0.6;

        fn new(fixed: f32, detail: f32, interval: f32) -> Self {
            Self {
                fixed,
                detail,
                interval,
                late: VecDeque::new(),
                frames: 0,
            }
        }

        /// Milliseconds at the full clock.
        fn work(&self, strain: f32) -> f32 {
            self.fixed + self.detail / strain
        }

        fn frame(&mut self, budget: &mut FrameBudget) {
            let work = self.work(budget.strain());
            let slow = work * Self::SLOW;
            let clocked = match slow < Self::SPARE * self.interval {
                true => slow,
                false => work,
            };
            self.frames += 1;
            let noise = [0.0, 0.03, -0.02, 0.01, -0.03][self.frames as usize % 5];
            self.late.push_back(clocked * (1.0 + noise));
            if self.late.len() > Self::LATE {
                let took = self.late.pop_front().unwrap();
                budget.observe(ms(took), ms(self.interval.max(clocked)));
            }
        }

        /// The strains of the frames of the next `seconds`.
        fn run(&mut self, budget: &mut FrameBudget, seconds: f32) -> Vec<f32> {
            let frames = (seconds * 1000.0 / self.interval) as usize;
            let frame = |_| {
                self.frame(budget);
                budget.strain()
            };
            (0..frames).map(frame).collect()
        }
    }

    fn ms(ms: f32) -> Duration {
        Duration::from_secs_f32(ms / 1000.0)
    }

    fn budget(of: f32) -> FrameBudget {
        let mut budget = FrameBudget::default();
        budget.set(Some(ms(of)));
        budget
    }

    #[test]
    fn nothing_is_coarser_without_a_budget() {
        let mut free = FrameBudget::default();
        let strains = Device::new(10.0, 100.0, 16.6).run(&mut free, 2.0);
        assert!(strains.iter().all(|strain| *strain == 1.0));

        // Nor once it is taken away.
        let mut taken = budget(16.6);
        Device::new(0.0, 25.0, 16.6).run(&mut taken, 2.0);
        assert!(taken.strain() > 1.2);
        taken.set(None);
        assert_eq!(taken.strain(), 1.0);
    }

    /// At several rates, what does not fit does within half a second, and is then drawn
    /// with the same detail from frame to frame.
    #[test]
    fn what_takes_too_long_settles_within_the_budget() {
        for interval in [33.3, 16.6, 6.06, 4.17] {
            // Fits at a strain of about 1.4.
            let mut device = Device::new(0.2 * interval, interval, interval);
            let mut budget = budget(interval);
            device.run(&mut budget, 0.5);
            assert!(device.work(budget.strain()) < interval, "{interval}");
            device.run(&mut budget, 1.0);
            let settled = device.run(&mut budget, 5.0);
            let least = settled.iter().copied().fold(f32::MAX, f32::min);
            let most = settled.iter().copied().fold(0.0, f32::max);
            assert!(most - least < 0.05, "{interval}: {least} to {most}");
            // No coarser than it has to be.
            assert!(device.work(most) > 0.75 * interval, "{interval}: {most}");
        }
    }

    #[test]
    fn detail_comes_back_when_there_is_time_again() {
        let mut budget = budget(16.6);
        let mut device = Device::new(2.0, 20.0, 16.6);
        device.run(&mut budget, 2.0);
        assert!(budget.strain() > 1.3);
        device.detail = 8.0;
        let strains = device.run(&mut budget, 2.0);
        assert_eq!(budget.strain(), 1.0);
        // Slowly enough that no frame shows a jump.
        let jump = strains.windows(2).map(|pair| pair[0] - pair[1]);
        assert!(jump.fold(0.0, f32::max) < 0.02);
    }

    /// The clock of a device with little to do makes work look slower than it is.
    #[test]
    fn a_low_clock_is_not_taken_for_too_much_work() {
        for share in [0.1, 0.2, 0.3, 0.37] {
            let mut device = Device::new(0.0, share * 16.6, 16.6);
            let strains = device.run(&mut budget(16.6), 3.0);
            assert!(strains.iter().all(|strain| *strain == 1.0), "{share}");
        }
    }

    #[test]
    fn a_single_slow_frame_changes_nothing() {
        let mut budget = budget(16.6);
        for took in [8.0, 80.0, 8.0, 8.0, 80.0, 8.0] {
            budget.observe(ms(took), ms(16.6));
            assert_eq!(budget.strain(), 1.0);
        }
    }

    #[test]
    fn it_stops_where_things_get_too_coarse() {
        let mut budget = budget(16.6);
        Device::new(30.0, 10.0, 16.6).run(&mut budget, 3.0);
        assert_eq!(budget.strain(), FrameBudget::MOST);
    }
}
