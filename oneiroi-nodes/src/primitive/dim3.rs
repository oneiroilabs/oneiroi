//! Exact primitive surfaces: spheres and ellipsoids, tori, cylinders,
//! cones, disks and planes. Each is a type of its own which is kept as the
//! few numbers it is made of, and every point of it is computed in closed
//! form where it is drawn or meshed. Nothing is approximated, and nothing
//! is converted unless a node needs control points: then [`TO_NURBS`] is
//! put in front of it.
//!
//! All of them stand on the `x`-`z` plane with `y` up, like the profiles
//! [`REVOLVE`](crate::nurbs_surface::REVOLVE) turns around `y`. Each has a
//! [`PrimitivePose`] of its own, so that a realized reference to it is still the same
//! exact shape, only somewhere else.
//!
//! A value is one element per face, `u` along a face and `v` around it:
//! a sphere is a single one, a cylinder its side and its caps. Angles go
//! from `0` to `1` in `u` and `v`, a whole turn, which is where partial
//! shapes (a hemisphere, a slice of a torus) can later start and end.

mod flat;
mod round;
mod sphere;
mod to_nurbs;
mod torus;

#[cfg(test)]
mod tests;

use std::f32::consts::TAU;

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Quat, Vec3};
use oneiroi_core::node::NodeRegistry;

pub use flat::{DISK, Disk, PLANE, Plane};
pub use round::{CONE, CYLINDER, Cone, Cylinder, EndCaps, Face};
pub use sphere::{SPHERE, Sphere};
pub use to_nurbs::{TO_NURBS, ToNurbs};
pub use torus::{TORUS, Torus};

#[cfg(feature = "meta")]
pub use {
    flat::{DISK_META, PLANE_META},
    round::{CONE_META, CYLINDER_META},
    sphere::SPHERE_META,
    to_nurbs::TO_NURBS_META,
    torus::TORUS_META,
};

use crate::reference::{Placement, quat_from_basis};

/// Where a primitive is: turned about its origin by `rotation`, and then
/// moved to `origin`. Its size is part of the primitive.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct PrimitivePose {
    /// A unit quaternion, `x`, `y`, `z` and then `w`.
    pub rotation: [f32; 4],
    pub origin: Vec3,
}

impl PrimitivePose {
    /// At the origin, not turned.
    pub const IDENTITY: Self = Self {
        rotation: [0.0, 0.0, 0.0, 1.0],
        origin: Vec3::ZERO,
    };

    pub fn rotation(&self) -> Quat {
        Quat::from_array(self.rotation)
    }

    /// Where `local`, a point of the primitive around its own origin, is.
    pub fn point(&self, local: Vec3) -> Vec3 {
        rotate(self.rotation, local) + self.origin
    }

    /// Where a direction of the primitive points: only turned.
    pub fn direction(&self, local: Vec3) -> Vec3 {
        rotate(self.rotation, local)
    }

    /// The same pose put where `place` puts things. Its scale is the
    /// primitive's to apply to its size. With a negative scale, which
    /// mirrors, normals turn along but are not flipped, like those of every
    /// other placed surface.
    pub fn placed(&self, place: &Placement) -> Self {
        let turn = place.rotation;
        let turn = quat_from_basis(turn.x_axis, turn.y_axis, turn.z_axis);
        Self {
            rotation: (turn * self.rotation()).normalize().to_array(),
            origin: place.point(self.origin),
        }
    }

    /// The box around a circle of `radius` around `center` (a point of the
    /// primitive) in its own `x`-`z` plane: its center and half its size.
    fn disc_extent(&self, center: Vec3, radius: f32) -> (Vec3, Vec3) {
        let axis = self.direction(Vec3::Y);
        let half = (Vec3::ONE - axis * axis).max(Vec3::ZERO).powf(0.5) * radius.abs();
        (self.point(center), half)
    }
}

/// `v` turned by the unit quaternion `q`, with the same operations as
/// `quat_rotate` on the GPU.
fn rotate(q: [f32; 4], v: Vec3) -> Vec3 {
    let axis = Vec3::new(q[0], q[1], q[2]);
    let t = 2.0 * axis.cross(v);
    v + q[3] * t + axis.cross(t)
}

/// The sine and cosine of `turns` whole turns. `1` is exactly the same as
/// `0`, so the points where a surface closes on itself are the same as
/// where it starts, to the bit: the same as `primitive_turn` on the GPU.
fn turn(turns: f32) -> (f32, f32) {
    let wrapped = turns - turns.floor();
    (wrapped * TAU).sin_cos()
}

/// The corners of the box with `center` and `half` its size.
fn corners((center, half): (Vec3, Vec3)) -> (Vec3, Vec3) {
    (center - half, center + half)
}

/// The box around both boxes.
fn union(a: (Vec3, Vec3), b: (Vec3, Vec3)) -> (Vec3, Vec3) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// The rotation of `pose` as columns, for boxes.
fn columns(pose: &PrimitivePose) -> Mat3 {
    Mat3::from_cols(
        pose.direction(Vec3::X),
        pose.direction(Vec3::Y),
        pose.direction(Vec3::Z),
    )
}

/// Makes every primitive known to `registry`: their nodes, drawing them,
/// meshing them, placing them, and turning them into NURBS surfaces.
pub fn register(registry: &mut NodeRegistry) {
    sphere::register(registry);
    torus::register(registry);
    round::register(registry);
    flat::register(registry);
    to_nurbs::register(registry);
}

/// The trait of every primitive, see [`TO_NURBS`].
pub use to_nurbs::PRIMITIVE;
#[cfg(feature = "meta")]
pub use to_nurbs::PRIMITIVE_META;
