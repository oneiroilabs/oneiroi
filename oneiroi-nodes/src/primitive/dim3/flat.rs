//! Flat primitives: disks and planes, lying in the `x`-`z` plane of their
//! pose and facing up its `y`.

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};
use oneiroi_core::{
    cost,
    node::{DeviceCaps, GpuKernel, GpuOutput, Inputs, NodeRegistry, Outputs, PortDecl},
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar, TypeInfo},
};

use super::{PrimitivePose, corners, turn};
use crate::{
    reference::{Placeable, Placement, Shape, register_placeable},
    surface::{Surface, register_surface},
};

/// A disk around the origin of its pose, facing up its `y`. One element,
/// `u` from the rim to the middle, `v` once around, the same as the top
/// cap of a cylinder.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Disk {
    pose: PrimitivePose,
    radius: f32,
}

impl Disk {
    /// A disk around the origin. A radius below `0` is its size.
    pub fn new(radius: f32) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            radius: radius.abs(),
        }
    }

    pub fn at(pose: PrimitivePose, radius: f32) -> Self {
        Self { pose, radius }
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    pub fn radius(&self) -> f32 {
        self.radius
    }
}

impl DataType for Disk {
    const NAME: &'static str = "disk";
    const WGSL: &'static str = "Disk";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("radius", FieldType::F32),
    ]);
}

describe_type! {
    /// A flat round disk, exact: every point of it is computed where it is
    /// needed.
    Disk { label: "Disk", kind: Surface }
}

impl Surface for Disk {
    /// How far out the ring is.
    type Row = f32;

    fn row(&self, u: f32) -> f32 {
        self.radius * (1.0 - u)
    }

    fn at(&self, &radius: &f32, _u: f32, v: f32) -> (Vec3, Vec3) {
        let (sin, cos) = turn(v);
        let local = Vec3::new(sin, 0.0, cos) * radius;
        (self.pose.point(local), self.pose.direction(Vec3::Y))
    }

    fn extent(&self) -> (Vec3, Vec3) {
        corners(self.pose.disc_extent(Vec3::ZERO, self.radius))
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u * self.radius.abs())
    }

    const METERS: bool = true;

    /// Flat, like seen from above.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        let (sin, cos) = turn(v);
        Vec2::new(sin, cos) * self.radius * (1.0 - u)
    }

    /// Its only patch is the whole disk: cut into as many pieces as its rim
    /// needs up close.
    const SPLIT: bool = true;

    const WGSL: &'static str = concat!(
        include_str!("primitive.wgsl"),
        "
fn surface_split_from(shape: Disk) -> Disk {
    return shape;
}

// A disk, the same as `Disk` on the CPU: how far out a ring is.
alias SurfaceRow = f32;

// Flat, like seen from above, the same as `Disk::meters`.
fn surface_meters(shape: Disk, uv: vec2<f32>) -> vec2<f32> {
    return primitive_turn(uv.y) * shape.radius * (1.0 - uv.x);
}

fn surface_row(shape: Disk, u: f32) -> f32 {
    return shape.radius * (1.0 - u);
}

fn surface_at(shape: Disk, row: f32, uv: vec2<f32>) -> SurfacePoint {
    let around = primitive_turn(uv.y);
    let local = vec3<f32>(around.x, 0.0, around.y) * row;
    return SurfacePoint(
        quat_rotate(shape.rotation, local) + shape.origin,
        quat_rotate(shape.rotation, vec3<f32>(0.0, 1.0, 0.0)),
    );
}
"
    );
}

/// A rectangle around the origin of its pose, facing up its `y`: `width`
/// along `x` and `depth` along `z`. One element, `u` from `z` towards `-z`
/// and `v` from `-x` towards `x`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Plane {
    pose: PrimitivePose,
    size: Vec2,
}

impl Plane {
    /// A plane around the origin. Sizes below `0` are their size.
    pub fn new(width: f32, depth: f32) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            size: Vec2::new(width, depth).abs(),
        }
    }

    pub fn at(pose: PrimitivePose, size: Vec2) -> Self {
        Self { pose, size }
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    /// Its width along `x` and its depth along `z`.
    pub fn size(&self) -> Vec2 {
        self.size
    }
}

impl DataType for Plane {
    const NAME: &'static str = "plane";
    const WGSL: &'static str = "Plane";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("size", FieldType::Vec2),
    ]);
}

describe_type! {
    /// A flat rectangle, like a floor or a wall.
    Plane { label: "Plane", kind: Surface }
}

impl Surface for Plane {
    /// How far along `z` the row is.
    type Row = f32;

    fn row(&self, u: f32) -> f32 {
        self.size.y * (0.5 - u)
    }

    fn at(&self, &z: &f32, _u: f32, v: f32) -> (Vec3, Vec3) {
        let local = Vec3::new(self.size.x * (v - 0.5), 0.0, z);
        (self.pose.point(local), self.pose.direction(Vec3::Y))
    }

    fn extent(&self) -> (Vec3, Vec3) {
        let half = self.size * 0.5;
        [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)]
            .map(|(x, z)| self.pose.point(Vec3::new(half.x * x, 0.0, half.y * z)))
            .into_iter()
            .fold((Vec3::MAX, Vec3::MIN), |(min, max), corner| {
                (min.min(corner), max.max(corner))
            })
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u) * self.size.abs()
    }

    const METERS: bool = true;

    fn meters(&self, u: f32, v: f32) -> Vec2 {
        self.uv(u, v)
    }

    const WGSL: &'static str = concat!(
        include_str!("primitive.wgsl"),
        "
// A plane, the same as `Plane` on the CPU: how far along `z` a row is.
alias SurfaceRow = f32;

// The same as `Plane::meters`.
fn surface_meters(shape: Plane, uv: vec2<f32>) -> vec2<f32> {
    return uv.yx * abs(shape.size);
}

fn surface_row(shape: Plane, u: f32) -> f32 {
    return shape.size.y * (0.5 - u);
}

fn surface_at(shape: Plane, row: f32, uv: vec2<f32>) -> SurfacePoint {
    let local = vec3<f32>(shape.size.x * (uv.y - 0.5), 0.0, row);
    return SurfacePoint(
        quat_rotate(shape.rotation, local) + shape.origin,
        quat_rotate(shape.rotation, vec3<f32>(0.0, 1.0, 0.0)),
    );
}
"
    );
}

impl Shape for Disk {
    const REFERENCES: TypeInfo = TypeInfo::references("instances<disk>", &<Disk as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Disk references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![(vec![Disk::new(0.5), Disk::new(2.0)], vec![0, 1, 2])]
    }
}

impl Placeable for Disk {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            radius: self.radius * place.scale,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Disk;

fn placed(value: Shape, place: Placement) -> Shape {
    return Disk(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.radius * place.scale,
    );
}
"
    );
}

impl Shape for Plane {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<plane>", &<Plane as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Plane references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![(
            vec![Plane::new(1.0, 2.0), Plane::new(3.0, 0.5)],
            vec![0, 1, 2],
        )]
    }
}

impl Placeable for Plane {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            size: self.size * place.scale,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Plane;

fn placed(value: Shape, place: Placement) -> Shape {
    return Plane(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.size * place.scale,
    );
}
"
    );
}

node! {
    /// A flat round disk around the origin, facing up `y`: a lid, a plate,
    /// the top of a pedestal.
    pub static DISK = "surface.disk" {
        label: "Disk",
        category: "Surface",
        version: 1,
        inputs {
            /// How far it reaches from the middle.
            port PortDecl::new::<f32>("radius").with_default(&[0.5f32]).one() => Size;
        }
        outputs {
            /// The disk.
            port PortDecl::new::<Disk>("surface").one();
        }
        cpu: disk_node,
        bounds: |known| {
            let radius = known.value(0, 0.0)?;
            Some(Bounds::centered(Vec3::new(radius, 0.0, radius)))
        },
        gpu: &[GpuKernel {
            wgsl: "
fn disk(index: u32) -> Disk {
    return Disk(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(in_radius(0u)));
}
",
            outputs: &[GpuOutput {
                entry: "disk",
                len: |inputs| inputs.len(0).min(1),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[
                || vec![words(&[2.0f32])],
                || vec![words(&[-0.25f32])],
                || vec![Vec::new()],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

node! {
    /// A flat rectangle around the origin, facing up `y`: a floor, or a
    /// wall once it is turned.
    pub static PLANE = "surface.plane" {
        label: "Plane",
        category: "Surface",
        version: 1,
        inputs {
            /// How wide it is along `x`.
            port PortDecl::new::<f32>("width").with_default(&[1.0f32]).one() => Size;
            /// How deep it is along `z`.
            port PortDecl::new::<f32>("depth").with_default(&[1.0f32]).one() => Size;
        }
        outputs {
            /// The plane.
            port PortDecl::new::<Plane>("surface").one();
        }
        cpu: plane_node,
        bounds: |known| {
            let size = Vec3::new(known.value(0, 0.0)?, 0.0, known.value(1, 0.0)?);
            Some(Bounds::centered(size * 0.5))
        },
        gpu: &[GpuKernel {
            wgsl: "
fn plane(index: u32) -> Plane {
    return Plane(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(vec2<f32>(in_width(0u), in_depth(0u))));
}
",
            outputs: &[GpuOutput {
                entry: "plane",
                len: |inputs| inputs.len(0).min(inputs.len(1)).min(1),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[
                || vec![words(&[2.0f32]), words(&[3.0f32])],
                || vec![words(&[-1.0f32]), words(&[0.5f32])],
                || vec![words(&[1.0f32]), Vec::new()],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

fn disk_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let disks: Vec<_> = inputs
        .get::<f32>(0)
        .iter()
        .take(1)
        .map(|radius| Disk::new(*radius))
        .collect();
    outputs.set(0, &disks);
}

fn plane_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let planes: Vec<_> = inputs
        .get::<f32>(0)
        .iter()
        .zip(inputs.get::<f32>(1))
        .take(1)
        .map(|(width, depth)| Plane::new(*width, *depth))
        .collect();
    outputs.set(0, &planes);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_surface::<Disk>(registry);
    register_placeable::<Disk>(registry);
    registry.register(&DISK);
    register_surface::<Plane>(registry);
    register_placeable::<Plane>(registry);
    registry.register(&PLANE);
}
