//! Cylinders and cones: what stands on a circle and goes up `y`, with a
//! cap at either end or not.

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};
use oneiroi_core::{
    cost,
    node::{GpuKernel, GpuOutput, Inputs, NodeRegistry, Outputs, PortDecl},
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar, TypeInfo},
    wgsl, wgsl_words,
};

use super::{PrimitivePose, corners, turn, union};
use crate::{
    reference::{Placeable, Placement, Shape, register_placeable},
    surface::{Surface, register_surface},
};

/// Which face of a cylinder or a cone an element is. Elements keep it as
/// a `u32`, the way they are stored and read on the GPU, which compares
/// against the same numbers.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    /// Around it, `u` from the bottom up.
    Side = 0,
    /// The cap at the bottom, facing down, `u` from the middle out.
    Bottom = 1,
    /// The cap at the top, facing up, `u` from the rim in.
    Top = 2,
}

impl Face {
    pub(crate) const WGSL: &str = wgsl_words!(Face { Side, Bottom, Top });

    /// The face a stored word says. Like the shader, anything which is not
    /// the side or the bottom is the top.
    pub fn from_word(word: u32) -> Self {
        match word {
            0 => Self::Side,
            1 => Self::Bottom,
            _ => Self::Top,
        }
    }
}

/// Which caps the Cylinder and Cone nodes make, the `caps` input as a
/// choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndCaps {
    Both = 0,
    Bottom = 1,
    Top = 2,
    None = 3,
}

impl EndCaps {
    pub(crate) const WGSL: &str = wgsl_words!(EndCaps {
        Both,
        Bottom,
        Top,
        None
    });

    pub(super) const CHOICES: &[&str] = &["both", "bottom", "top", "none"];

    /// The caps an input says. Like the shader, a choice which is not
    /// there is taken as both.
    pub fn from_word(word: u32) -> Self {
        match word {
            1 => Self::Bottom,
            2 => Self::Top,
            3 => Self::None,
            _ => Self::Both,
        }
    }

    /// How many faces a cylinder or a cone with these caps has.
    pub fn faces(self) -> usize {
        match self {
            Self::Both => 3,
            Self::None => 1,
            Self::Bottom | Self::Top => 2,
        }
    }

    /// Face `index` of one with these caps.
    pub fn face(self, index: usize) -> Face {
        match index {
            0 => Face::Side,
            1 if self != Self::Top => Face::Bottom,
            _ => Face::Top,
        }
    }
}

/// What every point of one ring of a cylinder or a cone shares: how far
/// out it is, and how high up.
#[derive(Debug, Clone, Copy)]
pub struct RoundRow {
    radius: f32,
    height: f32,
}

/// The ring at `u` of face `face` of something round which is `bottom`
/// wide at the bottom, `top` at the top, and `height` high. Where faces
/// meet, both make exactly the same ring, so their points are the same to
/// the bit.
fn round_row(bottom: f32, top: f32, height: f32, face: Face, u: f32) -> RoundRow {
    match face {
        Face::Side => RoundRow {
            radius: bottom * (1.0 - u) + top * u,
            height: height * u,
        },
        Face::Bottom => RoundRow {
            radius: bottom * u,
            height: 0.0,
        },
        Face::Top => RoundRow {
            radius: top * (1.0 - u),
            height,
        },
    }
}

/// The point at `v` around a ring of face `face` and its normal, around
/// the origin. The normal is the one of the unscaled shape: sizes count
/// without their sign.
fn round_at(
    bottom: f32,
    top: f32,
    height: f32,
    face: Face,
    row: &RoundRow,
    v: f32,
) -> (Vec3, Vec3) {
    let (sin, cos) = turn(v);
    let outwards = Vec3::new(sin, 0.0, cos);
    let local = outwards * row.radius + Vec3::Y * row.height;
    let normal = match face {
        Face::Side => {
            (outwards * height.abs() + Vec3::Y * (bottom.abs() - top.abs())).normalize_or_zero()
        }
        Face::Bottom => Vec3::NEG_Y,
        Face::Top => Vec3::Y,
    };
    (local, normal)
}

/// The box around face `face`, exact: around the circles it ends at.
fn round_extent(
    pose: &PrimitivePose,
    bottom: f32,
    top: f32,
    height: f32,
    face: Face,
) -> (Vec3, Vec3) {
    let low = corners(pose.disc_extent(Vec3::ZERO, bottom));
    let high = corners(pose.disc_extent(Vec3::Y * height, top));
    match face {
        Face::Side => union(low, high),
        Face::Bottom => low,
        Face::Top => high,
    }
}

/// Where the point at `u` and `v` of face `face` is in meters, see
/// [`Surface::meters`].
///
/// The side is rolled out flat, the way a cone is cut from paper: into a ring
/// around its tip, so a step on it is as long in meters both ways. A cylinder
/// rolls out into a strip, the same ring around a tip infinitely far away, and
/// the sums below stay exact on the way there. Caps are seen from above.
fn round_meters(bottom: f32, top: f32, height: f32, face: Face, u: f32, v: f32) -> Vec2 {
    match face {
        Face::Side => {
            let (bottom, top) = (bottom.abs(), top.abs());
            let slant = Vec2::new(height, bottom - top).length();
            // How much of a full turn the rolled out side spans.
            let narrowing = if slant > 0.0 {
                (bottom - top) / slant
            } else {
                0.0
            };
            let angle = std::f32::consts::TAU * v * narrowing;
            let around = std::f32::consts::TAU * v;
            let radius = bottom * (1.0 - u) + top * u;
            Vec2::new(
                radius * around * sinc(angle),
                slant * u * angle.cos() + bottom * around * (angle * 0.5).sin() * sinc(angle * 0.5),
            )
        }
        Face::Bottom | Face::Top => {
            let radius = match face {
                Face::Bottom => bottom * u,
                Face::Side | Face::Top => top * (1.0 - u),
            };
            let (sin, cos) = turn(v);
            Vec2::new(sin, cos) * radius
        }
    }
}

/// `sin(x) / x`, which is `1` at `0`.
fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-4 { 1.0 } else { x.sin() / x }
}

fn round_uv(bottom: f32, top: f32, height: f32, face: Face, u: f32, v: f32) -> Vec2 {
    let along = match face {
        Face::Side => Vec2::new(height, bottom - top).length(),
        Face::Bottom => bottom.abs(),
        Face::Top => top.abs(),
    };
    Vec2::new(v, u * along)
}

/// A cylinder standing on the origin of its pose and going up its `y`, or
/// one of its caps: one element per face.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Cylinder {
    pose: PrimitivePose,
    radius: f32,
    height: f32,
    /// A [`Face`], as the word it is stored as.
    face: u32,
}

impl Cylinder {
    /// Face `face` of a cylinder on the origin. Sizes below `0` are their
    /// size.
    pub fn new(radius: f32, height: f32, face: Face) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            radius: radius.abs(),
            height: height.abs(),
            face: face as u32,
        }
    }

    pub fn at(pose: PrimitivePose, radius: f32, height: f32, face: Face) -> Self {
        Self {
            pose,
            radius,
            height,
            face: face as u32,
        }
    }

    /// The faces of a cylinder which has `caps`.
    pub fn faces(radius: f32, height: f32, caps: EndCaps) -> Vec<Self> {
        (0..caps.faces())
            .map(|index| Self::new(radius, height, caps.face(index)))
            .collect()
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    pub fn radius(&self) -> f32 {
        self.radius
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn face(&self) -> Face {
        Face::from_word(self.face)
    }
}

impl DataType for Cylinder {
    const NAME: &'static str = "cylinder";
    const WGSL: &'static str = "Cylinder";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("radius", FieldType::F32),
        Field::new("height", FieldType::F32),
        Field::new("face", FieldType::U32),
    ]);
}

describe_type! {
    /// A cylinder, exact: its side and the caps it has, every point
    /// computed where it is needed.
    Cylinder { label: "Cylinder", kind: Surface }
}

impl Surface for Cylinder {
    type Row = RoundRow;

    fn row(&self, u: f32) -> RoundRow {
        round_row(self.radius, self.radius, self.height, self.face(), u)
    }

    fn at(&self, row: &RoundRow, _u: f32, v: f32) -> (Vec3, Vec3) {
        let (local, normal) = round_at(self.radius, self.radius, self.height, self.face(), row, v);
        (self.pose.point(local), self.pose.direction(normal))
    }

    fn extent(&self) -> (Vec3, Vec3) {
        round_extent(
            &self.pose,
            self.radius,
            self.radius,
            self.height,
            self.face(),
        )
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        round_uv(self.radius, self.radius, self.height, self.face(), u, v)
    }

    const METERS: bool = true;

    fn meters(&self, u: f32, v: f32) -> Vec2 {
        round_meters(self.radius, self.radius, self.height, self.face(), u, v)
    }

    /// Its faces meet each other only, and are cut alike around, by how
    /// large the side looks: see [`Surface::SPLIT`].
    const SPLIT: bool = true;

    const WGSL: &'static str = wgsl!(
        Face::WGSL,
        include_str!("primitive.wgsl"),
        include_str!("round.wgsl"),
        "
// Every face is cut like the side, so where they meet they are cut alike.
fn surface_split_from(shape: Cylinder) -> Cylinder {
    var side = shape;
    side.face = 0u;
    return side;
}

fn surface_meters(shape: Cylinder, uv: vec2<f32>) -> vec2<f32> {
    return round_meters(shape.radius, shape.radius, shape.height, shape.face, uv);
}

fn surface_row(shape: Cylinder, u: f32) -> RoundRow {
    return round_row(shape.radius, shape.radius, shape.height, shape.face, u);
}

fn surface_at(shape: Cylinder, row: RoundRow, uv: vec2<f32>) -> SurfacePoint {
    let point = round_at(shape.radius, shape.radius, shape.height, shape.face, row, uv.y);
    return SurfacePoint(
        quat_rotate(shape.rotation, point.position) + shape.origin,
        quat_rotate(shape.rotation, point.normal),
    );
}
"
    );
}

/// A cone standing on the origin of its pose and going up its `y`: a
/// circle at the bottom and one at the top, which can be as small as a
/// point. With both alike it is a cylinder.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Cone {
    pose: PrimitivePose,
    bottom: f32,
    top: f32,
    height: f32,
    /// A [`Face`], as the word it is stored as.
    face: u32,
}

impl Cone {
    /// Face `face` of a cone on the origin. Sizes below `0` are their size.
    pub fn new(bottom: f32, top: f32, height: f32, face: Face) -> Self {
        Self {
            pose: PrimitivePose::IDENTITY,
            bottom: bottom.abs(),
            top: top.abs(),
            height: height.abs(),
            face: face as u32,
        }
    }

    pub fn at(pose: PrimitivePose, bottom: f32, top: f32, height: f32, face: Face) -> Self {
        Self {
            pose,
            bottom,
            top,
            height,
            face: face as u32,
        }
    }

    /// The faces of a cone which has `caps`.
    pub fn faces(bottom: f32, top: f32, height: f32, caps: EndCaps) -> Vec<Self> {
        (0..caps.faces())
            .map(|index| Self::new(bottom, top, height, caps.face(index)))
            .collect()
    }

    pub fn pose(&self) -> &PrimitivePose {
        &self.pose
    }

    /// The radius at the bottom and at the top, and the height.
    pub fn sizes(&self) -> (f32, f32, f32) {
        (self.bottom, self.top, self.height)
    }

    pub fn face(&self) -> Face {
        Face::from_word(self.face)
    }
}

impl DataType for Cone {
    const NAME: &'static str = "cone";
    const WGSL: &'static str = "Cone";
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("origin", FieldType::Vec3),
        Field::new("bottom", FieldType::F32),
        Field::new("top", FieldType::F32),
        Field::new("height", FieldType::F32),
        Field::new("face", FieldType::U32),
    ]);
}

describe_type! {
    /// A cone, pointed or cut off flat, exact: its side and the caps it
    /// has, every point computed where it is needed.
    Cone { label: "Cone", kind: Surface }
}

impl Surface for Cone {
    type Row = RoundRow;

    fn row(&self, u: f32) -> RoundRow {
        round_row(self.bottom, self.top, self.height, self.face(), u)
    }

    fn at(&self, row: &RoundRow, _u: f32, v: f32) -> (Vec3, Vec3) {
        let (local, normal) = round_at(self.bottom, self.top, self.height, self.face(), row, v);
        (self.pose.point(local), self.pose.direction(normal))
    }

    fn extent(&self) -> (Vec3, Vec3) {
        round_extent(&self.pose, self.bottom, self.top, self.height, self.face())
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        round_uv(self.bottom, self.top, self.height, self.face(), u, v)
    }

    const METERS: bool = true;

    fn meters(&self, u: f32, v: f32) -> Vec2 {
        round_meters(self.bottom, self.top, self.height, self.face(), u, v)
    }

    /// Like a cylinder's, see [`Surface::SPLIT`].
    const SPLIT: bool = true;

    const WGSL: &'static str = wgsl!(
        Face::WGSL,
        include_str!("primitive.wgsl"),
        include_str!("round.wgsl"),
        "
// Every face is cut like the side, so where they meet they are cut alike.
fn surface_split_from(shape: Cone) -> Cone {
    var side = shape;
    side.face = 0u;
    return side;
}

fn surface_meters(shape: Cone, uv: vec2<f32>) -> vec2<f32> {
    return round_meters(shape.bottom, shape.top, shape.height, shape.face, uv);
}

fn surface_row(shape: Cone, u: f32) -> RoundRow {
    return round_row(shape.bottom, shape.top, shape.height, shape.face, u);
}

fn surface_at(shape: Cone, row: RoundRow, uv: vec2<f32>) -> SurfacePoint {
    let point = round_at(shape.bottom, shape.top, shape.height, shape.face, row, uv.y);
    return SurfacePoint(
        quat_rotate(shape.rotation, point.position) + shape.origin,
        quat_rotate(shape.rotation, point.normal),
    );
}
"
    );
}

impl Shape for Cylinder {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<cylinder>", &<Cylinder as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Cylinder references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        let mut faces = Cylinder::faces(0.5, 2.0, EndCaps::Both);
        faces.extend(Cylinder::faces(1.0, 0.5, EndCaps::None));
        vec![(faces, vec![0, 3, 4])]
    }
}

impl Placeable for Cylinder {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            radius: self.radius * place.scale,
            height: self.height * place.scale,
            face: self.face,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Cylinder;

fn placed(value: Shape, place: Placement) -> Shape {
    return Cylinder(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.radius * place.scale,
        value.height * place.scale,
        value.face,
    );
}
"
    );
}

impl Shape for Cone {
    const REFERENCES: TypeInfo = TypeInfo::references("instances<cone>", &<Cone as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Cone references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        let mut faces = Cone::faces(1.0, 0.25, 2.0, EndCaps::Both);
        faces.extend(Cone::faces(0.5, 0.0, 1.0, EndCaps::Bottom));
        vec![(faces, vec![0, 3, 5])]
    }
}

impl Placeable for Cone {
    fn placed(&self, place: &Placement) -> Self {
        Self {
            pose: self.pose.placed(place),
            bottom: self.bottom * place.scale,
            top: self.top * place.scale,
            height: self.height * place.scale,
            face: self.face,
        }
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        primitive "
alias Shape = Cone;

fn placed(value: Shape, place: Placement) -> Shape {
    return Cone(
        pose_rotation_placed(value.rotation, place),
        pose_origin_placed(value.origin, place),
        value.bottom * place.scale,
        value.top * place.scale,
        value.height * place.scale,
        value.face,
    );
}
"
    );
}

/// Which face element `index` of something round with `caps` is: the same
/// as [`EndCaps::face`].
const ROUND_FACE: &str = wgsl!(
    Face::WGSL,
    EndCaps::WGSL,
    "
fn round_face(caps: u32, index: u32) -> u32 {
    if (index == 0u) {
        return Face_Side;
    }
    if (index == 1u && caps != EndCaps_Top) {
        return Face_Bottom;
    }
    return Face_Top;
}
"
);

/// How many elements the Cylinder and Cone nodes make: none without a
/// size, else one per face.
fn round_len(sizes: usize, caps: u32) -> usize {
    match sizes {
        0 => 0,
        _ => EndCaps::from_word(caps).faces(),
    }
}

node! {
    /// A cylinder standing on the origin and going up `y`, with its caps or
    /// without: a column, a pipe, a drum.
    pub static CYLINDER = "surface.cylinder" {
        label: "Cylinder",
        category: "Surface",
        version: 1,
        inputs {
            /// How far it reaches from its axis.
            port PortDecl::new::<f32>("radius").with_default(&[0.5f32]).one() => Size;
            /// How high it goes.
            port PortDecl::new::<f32>("height").with_default(&[1.0f32]).one() => Size;
            /// Which ends are closed: both, the bottom, the top, or none.
            port PortDecl::new::<u32>("caps").choices(EndCaps::CHOICES);
        }
        outputs {
            /// The cylinder: its side, then the caps it has.
            port PortDecl::new::<Cylinder>("surface").one();
        }
        cpu: cylinder_node,
        bounds: |known| Some(standing(known.value(0, 0.0)?, known.value(1, 0.0)?)),
        gpu: &[GpuKernel {
            wgsl: wgsl!(ROUND_FACE, "
fn cylinder(index: u32) -> Cylinder {
    let face = round_face(in_caps(0u), index);
    return Cylinder(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(in_radius(0u)), abs(in_height(0u)), face);
}
"),
            outputs: &[GpuOutput {
                entry: "cylinder",
                len: |inputs| round_len(inputs.len(0).min(inputs.len(1)), inputs.value(2)),
                words: None,
            }],
            requires: oneiroi_core::node::DeviceCaps::NONE,
            // Which caps there are says how many faces.
            reads: &[2],
            accepts: None,
            examples: &[
                || vec![words(&[0.5f32]), words(&[2.0f32]), vec![EndCaps::Both as u32]],
                || vec![words(&[-1.0f32]), words(&[-0.5f32]), vec![EndCaps::Top as u32]],
                || vec![words(&[1.0f32]), words(&[1.0f32]), vec![EndCaps::None as u32]],
                || vec![Vec::new(), words(&[1.0f32]), vec![EndCaps::Bottom as u32]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

node! {
    /// A cone standing on the origin and going up `y`: as wide as `bottom`
    /// at the bottom and as `top` at the top, pointed where that is `0`.
    /// With caps or without.
    pub static CONE = "surface.cone" {
        label: "Cone",
        category: "Surface",
        version: 1,
        inputs {
            /// The radius at the bottom.
            port PortDecl::new::<f32>("bottom").with_default(&[0.5f32]).one(), "Bottom radius" => Size;
            /// The radius at the top: `0` makes a point.
            port PortDecl::new::<f32>("top").with_default(&[0.0f32]).one(), "Top radius" => Size;
            /// How high it goes.
            port PortDecl::new::<f32>("height").with_default(&[1.0f32]).one() => Size;
            /// Which ends are closed: both, the bottom, the top, or none.
            port PortDecl::new::<u32>("caps")
                .with_default(&[EndCaps::Bottom as u32])
                .choices(EndCaps::CHOICES);
        }
        outputs {
            /// The cone: its side, then the caps it has.
            port PortDecl::new::<Cone>("surface").one();
        }
        cpu: cone_node,
        bounds: |known| {
            let (bottom, top) = (known.value(0, 0.0f32)?, known.value(1, 0.0f32)?);
            Some(standing(bottom.abs().max(top.abs()), known.value(2, 0.0)?))
        },
        gpu: &[GpuKernel {
            wgsl: wgsl!(ROUND_FACE, "
fn cone(index: u32) -> Cone {
    let face = round_face(in_caps(0u), index);
    return Cone(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), abs(in_bottom(0u)), abs(in_top(0u)), abs(in_height(0u)), face);
}
"),
            outputs: &[GpuOutput {
                entry: "cone",
                len: |inputs| {
                    let sizes = inputs.len(0).min(inputs.len(1)).min(inputs.len(2));
                    round_len(sizes, inputs.value(3))
                },
                words: None,
            }],
            requires: oneiroi_core::node::DeviceCaps::NONE,
            reads: &[3],
            accepts: None,
            examples: &[
                || vec![words(&[0.5f32]), words(&[0.0f32]), words(&[2.0f32]), vec![EndCaps::Both as u32]],
                || vec![words(&[-1.0f32]), words(&[0.5f32]), words(&[-1.0f32]), vec![EndCaps::Top as u32]],
                || vec![words(&[1.0f32]), words(&[1.0f32]), words(&[1.0f32]), vec![EndCaps::Bottom as u32]],
                || vec![words(&[1.0f32]), Vec::new(), words(&[1.0f32]), vec![EndCaps::None as u32]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

/// The box around what stands on the origin, `radius` around `y`.
fn standing(radius: f32, height: f32) -> Bounds {
    let (radius, height) = (radius.abs(), height.abs());
    Bounds {
        min: Vec3::new(-radius, 0.0, -radius),
        max: Vec3::new(radius, height, radius),
    }
}

fn cylinder_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (radius, height) = (inputs.get::<f32>(0), inputs.get::<f32>(1));
    let faces = match (radius.first(), height.first()) {
        (Some(radius), Some(height)) => {
            Cylinder::faces(*radius, *height, EndCaps::from_word(inputs.value(2)))
        }
        _ => Vec::new(),
    };
    outputs.set(0, &faces);
}

fn cone_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let sizes = (
        inputs.get::<f32>(0).first(),
        inputs.get::<f32>(1).first(),
        inputs.get::<f32>(2).first(),
    );
    let faces = match sizes {
        (Some(bottom), Some(top), Some(height)) => {
            Cone::faces(*bottom, *top, *height, EndCaps::from_word(inputs.value(3)))
        }
        _ => Vec::new(),
    };
    outputs.set(0, &faces);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_surface::<Cylinder>(registry);
    register_placeable::<Cylinder>(registry);
    registry.register(&CYLINDER);
    register_surface::<Cone>(registry);
    register_placeable::<Cone>(registry);
    registry.register(&CONE);
}
