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

/// A torus around the `y` axis of its pose, lying in its `x`-`z` plane:
/// a tube of radius `minor` around a ring of radius `major`. One element,
/// `u` once around the ring, starting at `z` and turning towards `x`, and
/// `v` once around the tube, starting outside and turning down.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Torus {
    pose: PrimitivePose,
    major: f32,
    minor: f32,
}

impl Torus {
    /// A torus around the origin. Radii below `0` are their size.
    pub fn new(major: f32, minor: f32) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            major: major.abs(),
            minor: minor.abs(),
        }
    }

    pub fn at(pose: PrimitivePose, major: f32, minor: f32) -> Self {
        Self { pose, major, minor }
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    /// The radius of the ring, and of the tube around it.
    pub fn radii(&self) -> (f32, f32) {
        (self.major, self.minor)
    }

    /// Where `point` is relative to the torus: `0` on it, below inside
    /// and above outside. Its gradient is the direction of the normal.
    pub fn implicit(&self, point: Vec3) -> f32 {
        let local = self.pose.rotation().inverse() * (point - self.pose.origin);
        let ring = Vec2::new(local.x, local.z).length() - self.major.abs();
        ring * ring + local.y * local.y - self.minor * self.minor
    }
}

impl DataType for Torus {
    const NAME: &'static str = "torus";
    const WGSL: &'static str = "Torus";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("major", FieldType::F32),
        Field::new("minor", FieldType::F32),
    ]);
}

describe_type! {
    /// A torus, a tube around a ring, exact: every point of it is computed
    /// where it is needed.
    Torus { label: "Torus", kind: Surface }
}

impl Surface for Torus {
    /// Where around the ring: the sine and the cosine.
    type Row = (f32, f32);

    fn row(&self, u: f32) -> (f32, f32) {
        turn(u)
    }

    fn at(&self, &(sin, cos): &(f32, f32), _u: f32, v: f32) -> (Vec3, Vec3) {
        let (tube_sin, tube_cos) = turn(v);
        let outwards = Vec3::new(sin, 0.0, cos);
        let local =
            outwards * (self.major + self.minor * tube_cos) - Vec3::Y * (self.minor * tube_sin);
        let normal = outwards * tube_cos - Vec3::Y * tube_sin;
        (self.pose.point(local), self.pose.direction(normal))
    }

    /// Exact: the box around the ring, and the tube all around that.
    fn extent(&self) -> (Vec3, Vec3) {
        let (center, half) = self.pose.disc_extent(Vec3::ZERO, self.major);
        corners((center, half + Vec3::splat(self.minor.abs())))
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u)
    }

    const METERS: bool = true;

    /// Around the tube and around the ring, through the middle of the tube.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(
            std::f32::consts::TAU * self.minor.abs() * v,
            std::f32::consts::TAU * self.major.abs() * u,
        )
    }

    /// Its only patch is the whole torus, which shares no edge with any
    /// other: cut into as many pieces as it needs up close.
    const SPLIT: bool = true;

    const WGSL: &'static str = concat!(include_str!("primitive.wgsl"), include_str!("torus.wgsl"));
}

impl Shape for Torus {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<torus>", &<Torus as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Torus references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![(
            vec![Torus::new(1.0, 0.25), Torus::new(0.5, 0.5)],
            vec![0, 1, 2],
        )]
    }
}

impl Placeable for Torus {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            major: self.major * place.scale,
            minor: self.minor * place.scale,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Torus;

fn placed(value: Shape, place: Placement) -> Shape {
    return Torus(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.major * place.scale,
        value.minor * place.scale,
    );
}
"
    );
}

node! {
    /// A torus around the `y` axis, lying flat: a tube around a ring, like
    /// a donut or the moulding at the foot of a column.
    pub static TORUS = "surface.torus" {
        label: "Torus",
        category: "Surface",
        version: 1,
        inputs {
            /// The radius of the ring the tube goes around.
            port PortDecl::new::<f32>("major").with_default(&[1.0f32]).one(), "Ring radius" => Size;
            /// The radius of the tube.
            port PortDecl::new::<f32>("minor").with_default(&[0.25f32]).one(), "Tube radius" => Size;
        }
        outputs {
            /// The torus.
            port PortDecl::new::<Torus>("surface").one();
        }
        cpu: torus_node,
        bounds: |known| {
            let (major, minor) = (known.value(0, 0.0f32)?.abs(), known.value(1, 0.0f32)?.abs());
            let out = major + minor;
            Some(Bounds::centered(Vec3::new(out, minor, out)))
        },
        gpu: &[GpuKernel {
            wgsl: "
fn torus(index: u32) -> Torus {
    return Torus(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(in_major(0u)), abs(in_minor(0u)));
}
",
            outputs: &[GpuOutput {
                entry: "torus",
                len: |inputs| inputs.len(0).min(inputs.len(1)).min(1),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[
                || vec![words(&[2.0f32]), words(&[0.5f32])],
                || vec![words(&[-1.0f32]), words(&[-2.0f32])],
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

fn torus_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let tori: Vec<_> = inputs
        .get::<f32>(0)
        .iter()
        .zip(inputs.get::<f32>(1))
        .take(1)
        .map(|(major, minor)| Torus::new(*major, *minor))
        .collect();
    outputs.set(0, &tori);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_surface::<Torus>(registry);
    register_placeable::<Torus>(registry);
    registry.register(&TORUS);
}
