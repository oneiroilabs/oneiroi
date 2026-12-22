//! Holds a budget of triangles by changing how fine things are drawn.

/// Finds the error which makes about `triangles` triangles, and
/// follows it as what is seen changes.
///
/// Every update moves the error a bit towards where it should be, but
/// never by much at once, so the detail changes gradually rather than
/// jumping. Close to the budget it is left alone, which keeps it from
/// going back and forth.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailBudget {
    /// How many triangles there should be.
    pub triangles: u32,
    /// How far what is drawn is off on screen right now, in pixels, see
    /// [`AutoDetail::error`](crate::AutoDetail::error).
    error: f32,
    /// The finest and the coarsest it may get.
    pub range: (f32, f32),
}

impl DetailBudget {
    /// How much the error may change from one update to the next.
    const STEP: f32 = 1.3;
    /// How far from the budget is close enough.
    const SLACK: f32 = 0.1;

    pub fn new(triangles: u32, error: f32) -> Self {
        Self {
            triangles,
            error,
            range: (1.0 / 16.0, 256.0),
        }
    }

    pub fn error(&self) -> f32 {
        self.error
    }

    /// Takes in how many triangles there were with the current error
    /// and returns the next one.
    pub fn update(&mut self, triangles: u32) -> f32 {
        let ratio = triangles.max(1) as f32 / self.triangles.max(1) as f32;
        if (ratio - 1.0).abs() > Self::SLACK {
            // Triangles grow with the square of the steps per side, and the
            // error shrinks with it: as much as there are more triangles.
            let change = ratio.clamp(1.0 / Self::STEP, Self::STEP);
            self.error = (self.error * change).clamp(self.range.0, self.range.1);
        }
        self.error
    }

    /// Whether the last update left the error where it was.
    pub fn settled(&self, triangles: u32) -> bool {
        let ratio = triangles.max(1) as f32 / self.triangles.max(1) as f32;
        let at_limit = (ratio > 1.0 && self.error >= self.range.1)
            || (ratio < 1.0 && self.error <= self.range.0);
        (ratio - 1.0).abs() <= Self::SLACK || at_limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scene of curved shapes: half the error takes twice the triangles.
    fn scene(size: f32) -> impl Fn(f32) -> u32 {
        move |error| (size / error) as u32
    }

    #[test]
    fn the_budget_is_found_gradually() {
        let triangles = scene(100_000.0);
        let mut budget = DetailBudget::new(10_000, 2.0);
        let mut error = budget.error();
        for _ in 0..60 {
            let next = budget.update(triangles(error));
            assert!(next / error <= 1.3 + 1e-4 && error / next <= 1.3 + 1e-4);
            error = next;
        }
        let made = triangles(error);
        assert!(budget.settled(made));
        assert!((made as f32 / 10_000.0 - 1.0).abs() <= 0.1, "{made}");
    }

    #[test]
    fn it_follows_what_is_seen_and_then_stays() {
        let mut budget = DetailBudget::new(10_000, 10.0);
        let mut error = budget.error();
        for _ in 0..60 {
            error = budget.update(scene(100_000.0)(error));
        }
        // Something larger comes into view: a larger error.
        let before = error;
        for _ in 0..60 {
            error = budget.update(scene(200_000.0)(error));
        }
        assert!((error / before - 2.0).abs() < 0.25, "{before} {error}");

        // Once there, it does not move.
        let settled = error;
        for _ in 0..10 {
            error = budget.update(scene(200_000.0)(error));
        }
        assert_eq!(error, settled);
    }

    #[test]
    fn it_stays_within_its_range() {
        let mut budget = DetailBudget::new(10, 4.0);
        budget.range = (2.0, 8.0);
        for _ in 0..50 {
            budget.update(1_000_000);
        }
        assert_eq!(budget.error(), 8.0);
        assert!(budget.settled(1_000_000));
        for _ in 0..50 {
            budget.update(0);
        }
        assert_eq!(budget.error(), 2.0);
    }
}
