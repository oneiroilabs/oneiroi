//! How a handle follows the mouse.

use std::f32::consts::{PI, TAU};

use glam::{Vec2, Vec3};
use oneiroi_nodes::meta::gizmo::{Constraint, Handle, HandleShape, Move};

use super::{Held, outline::RING};
use crate::Lens;

/// A ring is dragged around its middle while it is seen from this far off its
/// side, as the cosine of the angle, and along the screen from closer to it.
pub(super) const ROUND: f32 = 0.3;
/// What the angle, and the size, of a handle are multiples of while they snap.
const TURN_STEP: f64 = 15.0;
const GROW_STEP: f64 = 0.1;
/// How many pixels a step of a handle which moves is at least, while it snaps.
pub(super) const SNAP: f32 = 12.0;

/// What a dragged handle follows the cursor on, and where the cursor was on it
/// when the drag started, so the handle keeps its distance to the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Track {
    /// The plane which faces the camera.
    Free {
        from: Vec3,
        normal: Vec3,
        grab: Vec3,
    },
    Plane {
        from: Vec3,
        normal: Vec3,
        grab: Vec3,
    },
    Axis {
        from: Vec3,
        axis: Vec3,
        grab: Vec3,
    },
    /// Around the line through `center` along `axis`. `last` is the angle the
    /// cursor was at last and `turned` how far it went, whole turns too.
    Around {
        center: Vec3,
        axis: Vec3,
        last: f32,
        turned: f32,
    },
    /// Along the screen, for a ring which is seen from its side: how far it
    /// turns for a pixel in each direction.
    Slide {
        grab: Vec2,
        turn: Vec2,
    },
    /// Away from `center` on the screen, `grab` pixels to begin with.
    Grow {
        center: Vec2,
        grab: f32,
    },
}

/// The largest power of ten which is at most `size`.
fn power_of_ten(size: f32) -> f64 {
    10f64.powi(f64::from(size).log10().floor() as i32)
}

/// The smallest round step which is at least `size`: 1, 2 or 5 times a power of
/// ten.
pub(super) fn round_step(size: f32) -> f64 {
    let power = power_of_ten(size);
    let step = [1.0, 2.0, 5.0].map(|times| times * power);
    let fits = step.into_iter().find(|step| *step >= f64::from(size));
    fits.unwrap_or(10.0 * power)
}

pub(super) fn snap(value: f32, step: f64) -> f32 {
    // By a whole number where it is one, so that a tenth is one.
    match step < 1.0 {
        true => {
            let parts = (1.0 / step).round();
            ((f64::from(value) * parts).round() / parts) as f32
        }
        false => ((f64::from(value) / step).round() * step) as f32,
    }
}

/// What a place at `at` is a multiple of: less than anybody can see, to leave out
/// digits which mean nothing.
pub(super) fn finest(lens: &Lens, at: Vec3) -> f64 {
    power_of_ten(lens.pixel(at) * 0.1)
}

/// An angle as one less than half a turn either way.
fn half_turn(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

/// The axis of the world `moved` goes along the most.
pub(super) fn main_axis(moved: Vec3) -> Vec3 {
    let abs = moved.abs();
    match (abs.x >= abs.y && abs.x >= abs.z, abs.y >= abs.z) {
        (true, _) => Vec3::X,
        (false, true) => Vec3::Y,
        (false, false) => Vec3::Z,
    }
}

/// The angle `position` is seen at around the line through `center` along `axis`.
fn angle(lens: &Lens, center: Vec3, axis: Vec3, position: Vec2) -> Option<f32> {
    let on = lens.on_plane(center, axis, position)? - center;
    let u = axis.any_orthonormal_vector();
    Some(on.dot(axis.cross(u)).atan2(on.dot(u)))
}

/// The direction from the middle of a ring around `axis` to where it is closest
/// to a viewer who looks along `view`.
pub(super) fn nearest(axis: Vec3, view: Vec3) -> Vec3 {
    (axis * view.dot(axis) - view).normalize_or(axis.any_orthonormal_vector())
}

impl Track {
    /// What `handle` follows the cursor on when it is grabbed at `position`.
    pub(super) fn new(lens: &Lens, handle: &Handle, position: Vec2) -> Option<Self> {
        let from = Vec3::from_array(handle.at);
        let on_plane = |normal| lens.on_plane(from, normal, position).unwrap_or(from);
        Some(match handle.constraint {
            Constraint::Free => {
                let normal = lens.forward();
                let grab = on_plane(normal);
                Self::Free { from, normal, grab }
            }
            Constraint::Plane(normal) => {
                let normal = Vec3::from_array(normal).normalize_or(Vec3::Z);
                let grab = on_plane(normal);
                Self::Plane { from, normal, grab }
            }
            Constraint::Axis(axis) => {
                let axis = Vec3::from_array(axis).normalize_or(Vec3::X);
                let grab = lens.on_axis(from, axis, position).unwrap_or(from);
                Self::Axis { from, axis, grab }
            }
            Constraint::Turn { center, axis, .. } => {
                let center = Vec3::from_array(center);
                let axis = Vec3::from_array(axis).normalize_or(Vec3::Z);
                let view = lens.towards(center);
                let round = view.dot(axis).abs() >= ROUND;
                match angle(lens, center, axis, position).filter(|_| round) {
                    Some(last) => Self::Around {
                        center,
                        axis,
                        last,
                        turned: 0.0,
                    },
                    None => {
                        // How a point in front moves on the screen as it turns.
                        let radius = match handle.shape {
                            HandleShape::Ring => RING * lens.pixel(center),
                            _ => from.distance(center),
                        };
                        let near = center + nearest(axis, view) * radius;
                        let step = axis.cross(near - center) * 0.01;
                        let moves = lens.project(near + step)? - lens.project(near)?;
                        let moves = moves / 0.01;
                        Self::Slide {
                            grab: position,
                            turn: moves / moves.length_squared().max(1.0),
                        }
                    }
                }
            }
            Constraint::Grow { .. } => {
                let center = lens.project(from)?;
                let grab = position.distance(center).max(1.0);
                Self::Grow { center, grab }
            }
        })
    }

    /// Where the handle goes with the cursor at `position`, from `start`.
    pub(super) fn follow(
        &mut self,
        lens: &Lens,
        start: Move,
        position: Vec2,
        origin: Vec3,
        held: Held,
    ) -> Option<Move> {
        let snaps = held.control;
        // To a tenth of a pixel while it does not snap, for numbers without
        // digits nobody can see.
        let step = |at: Vec3| match snaps {
            true => round_step(lens.pixel(at) * SNAP),
            false => finest(lens, at),
        };
        let each = |to: Vec3, step| origin + (to - origin).map(|value| snap(value, step));
        let along = |to: Vec3, axis: Vec3, step| {
            let far = (to - origin).dot(axis);
            to + axis * (snap(far, step) - far)
        };
        let value = match start {
            Move::To(_) => 0.0,
            Move::Value(value) => value,
        };
        let turned = |by: f32| {
            let step = if snaps { TURN_STEP } else { 0.1 };
            Some(Move::Value(snap(value + by.to_degrees(), step)))
        };
        let to = match self {
            Self::Free { from, normal, grab } => {
                let to = *from + lens.on_plane(*from, *normal, position)? - *grab;
                match held.shift {
                    true => {
                        let axis = main_axis(to - *from);
                        let to = *from + axis * (to - *from).dot(axis);
                        along(to, axis, step(*from))
                    }
                    false => each(to, step(*from)),
                }
            }
            Self::Plane { from, normal, grab } => {
                let to = *from + lens.on_plane(*from, *normal, position)? - *grab;
                let snapped = each(to, step(*from)) - to;
                let to = to + snapped - *normal * snapped.dot(*normal);
                // Exactly where it was along an axis, without what rounding left.
                Vec3::select(normal.abs().cmpeq(Vec3::ONE), *from, to)
            }
            Self::Axis { from, axis, grab } => {
                let to = *from + lens.on_axis(*from, *axis, position)? - *grab;
                along(to, *axis, step(*from))
            }
            Self::Around {
                center,
                axis,
                last,
                turned: sum,
            } => {
                let now = angle(lens, *center, *axis, position)?;
                *sum += half_turn(now - *last);
                *last = now;
                return turned(*sum);
            }
            Self::Slide { grab, turn } => return turned((position - *grab).dot(*turn)),
            Self::Grow { center, grab } => {
                let times = position.distance(*center) / *grab;
                // From nothing, it grows by what it would be multiplied with.
                let grown = match value == 0.0 {
                    true => (times - 1.0).max(0.0),
                    false => value * times,
                };
                let step = if snaps { GROW_STEP } else { 0.001 };
                return Some(Move::Value(snap(grown, step)));
            }
        };
        Some(Move::To(to.to_array()))
    }
}
