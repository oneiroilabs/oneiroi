use std::f32::consts::{PI, TAU};

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};
use oneiroi_core::{
    cost,
    node::{DeviceCaps, GpuKernel, GpuOutput, Inputs, NodeRegistry, Outputs, PortDecl},
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar, TypeInfo},
};

use super::{PrimitivePose, columns, turn};
use crate::{
    reference::{Placeable, Placement, Shape, register_placeable},
    surface::{Surface, register_surface},
};

/// A sphere, or an ellipsoid of three radii: `x`, `y` and `z` of its pose.
/// Its poles are on `y`. One element, `u` from the pole at `-y` to the one
/// at `y`, `v` once around, starting at `z` and turning towards `x`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Sphere {
    pose: PrimitivePose,
    radii: Vec3,
}

impl Sphere {
    /// An ellipsoid around the origin. Radii below `0` are their size.
    pub fn new(radii: Vec3) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            radii: radii.abs(),
        }
    }

    /// The same, somewhere else.
    pub fn at(pose: PrimitivePose, radii: Vec3) -> Self {
        Self { pose, radii }
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    pub fn radii(&self) -> Vec3 {
        self.radii
    }

    /// Where `point` is relative to the ellipsoid: `0` on it, below inside
    /// and above outside. Its gradient is the direction of the normal.
    pub fn implicit(&self, point: Vec3) -> f32 {
        let local = self.pose.rotation().inverse() * (point - self.pose.origin);
        (local / self.radii).length_squared() - 1.0
    }
}

impl DataType for Sphere {
    const NAME: &'static str = "sphere";
    const WGSL: &'static str = "Sphere";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("radii", FieldType::Vec3),
    ]);
}

describe_type! {
    /// A sphere, or an ellipsoid of three radii, exact: every point of it is
    /// computed where it is needed.
    Sphere { label: "Sphere", kind: Surface }
}

/// What every point of a [`Sphere`] at one `u` shares: the cosine and the
/// sine of how far it is from the equator.
#[derive(Debug, Clone, Copy)]
pub struct SphereRow {
    cos: f32,
    sin: f32,
}

impl Surface for Sphere {
    type Row = SphereRow;

    fn row(&self, u: f32) -> SphereRow {
        let (sin, cos) = (PI * (u - 0.5)).sin_cos();
        // The cosine is never below 0 between the poles, and exactly 0 at
        // them, so both poles are single points.
        SphereRow {
            cos: cos.max(0.0),
            sin,
        }
    }

    fn at(&self, row: &SphereRow, _u: f32, v: f32) -> (Vec3, Vec3) {
        let (sin, cos) = turn(v);
        let direction = Vec3::new(row.cos * sin, row.sin, row.cos * cos);
        let r = self.radii.abs();
        // The gradient of the implicit form, `direction / radii`, times the
        // product of all radii: a flat ellipsoid divides by nothing.
        let normal = direction * Vec3::new(r.y * r.z, r.x * r.z, r.x * r.y);
        (
            self.pose.point(self.radii * direction),
            self.pose.direction(normal.normalize_or_zero()),
        )
    }

    /// Exact: half its size along each axis is the length of that row of
    /// its turned and scaled axes.
    fn extent(&self) -> (Vec3, Vec3) {
        let axes = columns(&self.pose).transpose();
        let r = self.radii;
        let half = Vec3::new(
            (axes.x_axis * r).length(),
            (axes.y_axis * r).length(),
            (axes.z_axis * r).length(),
        );
        (self.pose.origin - half, self.pose.origin + half)
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u)
    }

    const METERS: bool = true;

    /// Around the equator and from pole to pole, on an ellipsoid as if it
    /// were round with the mean of its radii.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        let r = self.radii.abs();
        let around = (r.x + r.z) * 0.5;
        Vec2::new(TAU * around * v, PI * (r.y + around) * 0.5 * u)
    }

    /// Its only patch is the whole sphere, which shares no edge with any
    /// other: cut into as many pieces as it needs up close.
    const SPLIT: bool = true;

    const WGSL: &'static str = concat!(include_str!("primitive.wgsl"), include_str!("sphere.wgsl"));
}

impl Shape for Sphere {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<sphere>", &<Sphere as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Sphere references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![(
            vec![
                Sphere::new(Vec3::splat(0.5)),
                Sphere::new(Vec3::new(1.0, 0.5, 0.25)),
            ],
            vec![0, 1, 2],
        )]
    }
}

impl Placeable for Sphere {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            radii: self.radii * place.scale,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Sphere;

fn placed(value: Shape, place: Placement) -> Shape {
    return Sphere(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.radii * place.scale,
    );
}
"
    );
}

node! {
    /// A sphere around the origin, with its poles on `y`. Scaled along the
    /// axes it is an ellipsoid, still exact.
    pub static SPHERE = "surface.sphere" {
        label: "Sphere",
        category: "Surface",
        version: 1,
        inputs {
            /// How far it reaches from the middle.
            port PortDecl::new::<f32>("radius").with_default(&[1.0f32]).one() => Size;
            /// The radius along `x`, `y` and `z` is this times the radius:
            /// other than `1` it is an ellipsoid.
            port PortDecl::new::<Vec3>("scale").with_default(&[Vec3::ONE]).one() => Factor;
        }
        outputs {
            /// The sphere.
            port PortDecl::new::<Sphere>("surface").one();
        }
        cpu: sphere_node,
        bounds: |known| {
            Some(Bounds::centered(known.value(0, 0.0)? * known.value(1, Vec3::ZERO)?))
        },
        gpu: &[GpuKernel {
            wgsl: "
fn sphere(index: u32) -> Sphere {
    return Sphere(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(in_radius(0u) * in_scale(0u)));
}
",
            outputs: &[GpuOutput {
                entry: "sphere",
                len: |inputs| inputs.len(0).min(inputs.len(1)).min(1),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[
                || vec![words(&[2.0f32]), words(&[Vec3::ONE])],
                || vec![words(&[-0.5f32]), words(&[Vec3::new(1.0, 2.0, -3.0)])],
                || vec![Vec::new(), words(&[Vec3::ONE])],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

fn sphere_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let spheres: Vec<_> = inputs
        .get::<f32>(0)
        .iter()
        .zip(inputs.get::<Vec3>(1))
        .take(1)
        .map(|(radius, scale)| Sphere::new(*radius * *scale))
        .collect();
    outputs.set(0, &spheres);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_surface::<Sphere>(registry);
    register_placeable::<Sphere>(registry);
    registry.register(&SPHERE);
}
