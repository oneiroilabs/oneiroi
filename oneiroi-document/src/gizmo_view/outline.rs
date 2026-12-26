//! Where handles are on the screen, to draw them and to pick them.

use std::f32::consts::{PI, TAU};

use glam::{Vec2, Vec3, Vec3Swizzles};
use oneiroi_nodes::meta::gizmo::{Constraint, Handle, HandleShape};

use super::track::nearest;
use crate::Lens;

/// Where the arrow of a handle starts and ends, in pixels from the handle.
const ARROW: [f32; 2] = [14.0, 84.0];
/// Where the square of a handle starts and ends along both of its sides.
const PATCH: [f32; 2] = [22.0, 36.0];
/// The radius of the rings, in pixels.
pub(super) const RING: f32 = 64.0;
/// The radius of the circle around all of it, in pixels.
pub(super) const RIM: f32 = 98.0;

/// Where `handle` is seen on the screen: a point, or a line of them. Leaves
/// `seen` empty if it is not, or only from its side.
pub(super) fn outline(lens: &Lens, handle: &Handle, seen: &mut Vec<Vec2>) {
    seen.clear();
    let at = Vec3::from_array(handle.at);
    let Some(middle) = lens.project(at) else {
        return;
    };
    let pixel = lens.pixel(at);
    let mut push = |point: Vec3| seen.extend(lens.project(point));
    let along = match handle.constraint {
        Constraint::Axis(axis) | Constraint::Plane(axis) | Constraint::Turn { axis, .. } => {
            Vec3::from_array(axis).normalize_or(Vec3::Z)
        }
        Constraint::Free | Constraint::Grow { .. } => lens.forward(),
    };
    match handle.shape {
        HandleShape::Dot => seen.push(middle),
        HandleShape::Arrow => {
            for far in ARROW {
                push(at + along * far * pixel);
            }
            // One which comes right at the viewer can not be followed.
            if matches!(seen[..], [from, to] if from.distance(to) < 12.0) {
                seen.clear();
            }
        }
        HandleShape::Patch => {
            if lens.towards(at).dot(along).abs() < 0.2 {
                return;
            }
            // The two other axes, for a normal which is one.
            let (u, v) = (along.yzx().abs(), along.zxy().abs());
            let [near, far] = PATCH.map(|far| far * pixel);
            for (a, b) in [(near, near), (far, near), (far, far), (near, far)] {
                push(at + u * a + v * b);
            }
        }
        HandleShape::Ring => {
            // Only the half in front, unless all of it is.
            let view = lens.towards(at);
            let near = nearest(along, view);
            let side = along.cross(near);
            let half = if view.dot(along).abs() > 0.98 {
                PI
            } else {
                PI / 2.0
            };
            for step in -24..=24 {
                let (sin, cos) = (step as f32 / 24.0 * half).sin_cos();
                push(at + (near * cos + side * sin) * RING * pixel);
            }
        }
        HandleShape::Rim => seen.extend((0..=64).map(|step| {
            let angle = step as f32 / 64.0 * TAU;
            middle + Vec2::from_angle(angle) * RIM
        })),
    }
}

/// How far `position` is from the line through `points`.
pub(super) fn distance(points: &[Vec2], position: Vec2) -> f32 {
    let to_line = |pair: &[Vec2]| {
        let along = pair[1] - pair[0];
        let t = (position - pair[0]).dot(along) / along.length_squared().max(1e-6);
        position.distance(pair[0] + along * t.clamp(0.0, 1.0))
    };
    match points {
        [point] => position.distance(*point),
        _ => points.windows(2).map(to_line).fold(f32::MAX, f32::min),
    }
}

/// Whether `position` is within the corners of a square seen from anywhere.
pub(super) fn within(corners: &[Vec2], position: Vec2) -> bool {
    let sides = corners.iter().zip(corners.iter().cycle().skip(1));
    let mut side = sides.map(|(a, b)| (*b - *a).perp_dot(position - *a) > 0.0);
    let first = side.next();
    side.all(|side| Some(side) == first)
}
