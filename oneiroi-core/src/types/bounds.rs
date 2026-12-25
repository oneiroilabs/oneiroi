use glam::{Affine3A, Mat3, Vec3, Vec3A};

use crate::types::Similarity;

/// A box along the axes which something is inside of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Bounds {
    /// Around nothing. Joined with another box it is that one, and however it
    /// is moved or grown it stays empty.
    pub const EMPTY: Self = Self {
        min: Vec3::MAX,
        max: Vec3::MIN,
    };

    /// From `-half` to `half`.
    pub fn centered(half: Vec3) -> Self {
        let half = half.abs();
        Self {
            min: -half,
            max: half,
        }
    }

    pub fn around(points: impl IntoIterator<Item = Vec3>) -> Self {
        points.into_iter().fold(Self::EMPTY, |bounds, point| Self {
            min: bounds.min.min(point),
            max: bounds.max.max(point),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.min.cmpgt(self.max).any()
    }

    /// Around both.
    pub fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Around everything in this box with any point of `other` added to it.
    pub fn plus(self, other: Self) -> Self {
        match self.is_empty() || other.is_empty() {
            true => Self::EMPTY,
            false => Self {
                min: self.min + other.min,
                max: self.max + other.max,
            },
        }
    }

    /// `by` larger on every side.
    pub fn grown(self, by: f32) -> Self {
        self.plus(Self::centered(Vec3::splat(by)))
    }

    /// Around everything in it scaled from the origin, by a negative number too.
    pub fn scaled(self, scale: f32) -> Self {
        match self.is_empty() {
            true => self,
            false => Self::around([self.min * scale, self.max * scale]),
        }
    }

    /// Around the box once it is put somewhere else: larger than what is in it
    /// needs where it is turned.
    pub fn placed(self, place: &Similarity) -> Self {
        let turned = Mat3::from_quat(place.rotation()) * place.scale;
        self.transformed(&Affine3A::from_mat3_translation(turned, place.offset))
    }

    /// Like [`Bounds::placed`], for a place which can also stretch.
    pub fn transformed(self, by: &Affine3A) -> Self {
        if self.is_empty() {
            return self;
        }
        let half = Vec3::from(by.matrix3.abs() * Vec3A::from(self.size() * 0.5));
        let center = by.transform_point3(self.center());
        Self {
            min: center - half,
            max: center + half,
        }
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }

    /// How far the furthest point in it can be from the origin, by axis.
    pub fn farthest(&self) -> Vec3 {
        match self.is_empty() {
            true => Vec3::ZERO,
            false => self.min.abs().max(self.max.abs()),
        }
    }

    /// Center and radius of the sphere through its corners, `None` around
    /// nothing.
    pub fn sphere(&self) -> Option<(Vec3, f32)> {
        (!self.is_empty()).then(|| (self.center(), self.size().length() * 0.5))
    }

    pub fn contains(&self, other: &Self) -> bool {
        self.min.cmple(other.min).all() && self.max.cmpge(other.max).all()
    }

    pub fn is_finite(&self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }
}

#[cfg(test)]
mod tests {
    use glam::Quat;

    use super::*;

    const BOX: Bounds = Bounds {
        min: Vec3::new(1.0, -2.0, 0.0),
        max: Vec3::new(3.0, 5.0, 0.5),
    };

    #[test]
    fn a_placed_box_has_its_corners_in_it_and_touches_them() {
        for scale in [2.0, -0.5] {
            let turn = Quat::from_rotation_z(0.7) * Quat::from_rotation_x(-1.9);
            let place = Similarity::new(turn, scale, Vec3::new(4.0, -1.0, 9.0));
            let corners = Bounds::around((0..8).map(|corner| {
                let pick = |axis: usize| match corner >> axis & 1 {
                    0 => BOX.min[axis],
                    _ => BOX.max[axis],
                };
                place.point(Vec3::new(pick(0), pick(1), pick(2)))
            }));
            let placed = BOX.placed(&place);
            assert!(placed.min.abs_diff_eq(corners.min, 1e-4), "{placed:?}");
            assert!(placed.max.abs_diff_eq(corners.max, 1e-4), "{placed:?}");
        }
    }

    #[test]
    fn nothing_stays_nothing() {
        let place = Similarity::new(Quat::IDENTITY, 3.0, Vec3::ONE);
        for bounds in [
            Bounds::EMPTY.grown(5.0),
            Bounds::EMPTY.plus(BOX),
            Bounds::EMPTY.scaled(-1.0),
            Bounds::EMPTY.placed(&place),
        ] {
            assert_eq!(bounds, Bounds::EMPTY);
        }
        assert_eq!(Bounds::EMPTY.union(BOX), BOX);
        assert_eq!(Bounds::EMPTY.sphere(), None);
    }
}
