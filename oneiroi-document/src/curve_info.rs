//! How a drawn curve is edited with the mouse, the same in every interface: where its
//! points are, and what a click does to them.

use glam::Vec2;

/// How far in from the edges the graph is, in pixels.
const MARGIN: f32 = 10.0;
/// How close to a point a click picks it, in pixels.
const PICK: f32 = 7.0;
/// A curve keeps at least this many points.
const FEWEST: usize = 2;

/// Where a curve is drawn: the part of the plane which is shown, and the pixels it is
/// shown in, from the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveInfo {
    /// The lowest and highest `x` and `y`.
    pub min: Vec2,
    pub max: Vec2,
    size: Vec2,
    /// For screens with many pixels.
    scale: f32,
}

impl CurveInfo {
    /// `x` from `0` to `1` and `y` from `0` to `1`, and more where a point lies beyond
    /// them.
    pub fn new(points: &[Vec2], size: Vec2, scale: f32) -> Self {
        let ends = (Vec2::ZERO, Vec2::ONE);
        let (min, max) = points
            .iter()
            .fold(ends, |(min, max), point| (min.min(*point), max.max(*point)));
        Self {
            min,
            max,
            size,
            scale,
        }
    }

    fn inner(&self) -> Vec2 {
        (self.size - 2.0 * MARGIN * self.scale).max(Vec2::ONE)
    }

    /// Where `point` is drawn.
    pub fn to_screen(&self, point: Vec2) -> Vec2 {
        let at = (point - self.min) / (self.max - self.min).max(Vec2::splat(1e-6));
        MARGIN * self.scale + Vec2::new(at.x, 1.0 - at.y) * self.inner()
    }

    /// The point drawn at `position`.
    pub fn to_plane(&self, position: Vec2) -> Vec2 {
        let at = (position - MARGIN * self.scale) / self.inner();
        self.min + Vec2::new(at.x, 1.0 - at.y) * (self.max - self.min)
    }

    /// Which point is under `position`, if there is one close enough.
    pub fn picked(&self, points: &[Vec2], position: Vec2) -> Option<usize> {
        let points = points.iter().enumerate();
        points
            .map(|(index, point)| (index, self.to_screen(*point).distance(position)))
            .filter(|(_, distance)| *distance <= PICK * self.scale)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    /// The point somebody drags to `position`, from the info with which the drag began. The
    /// graph grows with a point beyond it, and in the larger one the same movement would
    /// be further each time. Its `x` stays in `0..=1`, where the curve
    /// is read: further along a sweep than its end is nothing.
    pub fn dragged(&self, position: Vec2) -> Vec2 {
        let point = self.to_plane(position);
        Vec2::new(point.x.clamp(0.0, 1.0), point.y)
    }

    /// Adds a point at `position`, among the others by its `x`, and returns which it is.
    pub fn add(&self, points: &mut Vec<Vec2>, position: Vec2) -> usize {
        let point = self.dragged(position);
        let index = points.partition_point(|other| other.x <= point.x);
        points.insert(index, point);
        index
    }
}

/// Takes a point out, unless too few would be left. Returns whether it did.
pub fn remove_point(points: &mut Vec<Vec2>, index: usize) -> bool {
    let can = points.len() > FEWEST && index < points.len();
    if can {
        points.remove(index);
    }
    can
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_is_drawn_where_it_is_picked() {
        let points = [Vec2::new(0.0, -1.0), Vec2::new(1.0, 2.0)];
        for scale in [1.0, 2.0] {
            let info = CurveInfo::new(&points, Vec2::new(220.0, 120.0) * scale, scale);
            // Beyond `0..=1` it shows more.
            assert_eq!((info.min, info.max), (points[0], points[1]));
            for point in [Vec2::ZERO, Vec2::new(0.25, 1.5), Vec2::new(1.0, -1.0)] {
                assert!(info.to_plane(info.to_screen(point)).distance(point) < 1e-5);
            }
            // Up is up.
            assert!(info.to_screen(Vec2::Y).y < info.to_screen(Vec2::ZERO).y);
            let near = info.to_screen(points[1]) - Vec2::new(5.0, 0.0) * scale;
            assert_eq!(info.picked(&points, near), Some(1));
            assert_eq!(info.picked(&points, near - Vec2::X * 5.0 * scale), None);
        }
    }

    #[test]
    fn points_are_added_in_order_and_two_stay() {
        let mut points = vec![Vec2::ZERO, Vec2::ONE];
        let info = CurveInfo::new(&points, Vec2::new(220.0, 120.0), 1.0);
        let middle = Vec2::new(0.5, 0.25);
        assert_eq!(info.add(&mut points, info.to_screen(middle)), 1);
        assert!(points[1].distance(middle) < 1e-5);
        // Beyond the end it is at the end.
        assert_eq!(info.add(&mut points, Vec2::new(500.0, 60.0)), 3);
        assert_eq!(points[3].x, 1.0);
        assert!(remove_point(&mut points, 3));
        assert!(remove_point(&mut points, 0));
        assert!(!remove_point(&mut points, 0));
        assert_eq!(points.len(), 2);
    }
}
