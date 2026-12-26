//! References to shapes: rows which each put a group of a shape somewhere,
//! turned, scaled and moved. The shape itself is not repeated, the rows
//! refer to it, see [`TypeInfo::references`].
//!
//! - [`REFERENCE`] puts a shape onto points,
//! - [`TRANSFORM`] puts it somewhere else, or moves references further,
//! - [`REALIZE`] repeats the shape for each reference, for nodes which need the
//!   shapes themselves. Lowering puts it in front of a port which takes a
//!   shape where references are linked to it.

use std::marker::PhantomData;

use crate::bounds;
use glam::{Mat3, Quat, Vec3};
use oneiroi_core::{
    cost::{self, ElementCost},
    node::{
        BoundsRule, DeviceCaps, Drawable, GenericPort, GpuKernel, GpuOutput, Inputs, Known,
        NodeDef, NodeRegistry, Outputs, PortDecl,
    },
    store::MOST_BOUND_WORDS,
    tasks::TaskPool,
    types::{Bounds, DataType, ReferenceRow, ReferenceTotal, Similarity, TypeInfo},
    wgsl,
    wgsl::{ALIGNED_WGSL, PCG, ROTATE_WGSL, SIMILARITY_WGSL, VARIED_WGSL},
};

pub use oneiroi_core::types::Align;

use crate::{
    curve::{Pose, Profile, SweptPatch, TubePatch, nurbs::CurveSegment},
    distribute::{pcg, unit},
    generic::{variant, variant_with},
    parallel,
    primitive::Circle,
};

describe_trait! {
    /// Something which can be put somewhere else without changing it, like a
    /// curve, a surface or a circle, and references of it.
    pub const PLACEABLE = "placeable" { kinds: [Curve, Surface] }
}

describe_trait! {
    /// Where references to a shape can go: poses, like the ones along a curve,
    /// or points spread over a shape by Distribute Points, which are only
    /// made where they are drawn.
    pub const POINTS = "points" { kinds: [Points] }
}

/// Where a reference to a shape goes, as a matrix: the shape is scaled, turned
/// and then moved, all about its origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Where x, y and z of the shape go. A rotation without any scale.
    pub rotation: Mat3,
    pub scale: f32,
    pub offset: Vec3,
}

impl Placement {
    /// Onto `pose`: x of the shape along its normal, y along its
    /// binormal and z along its tangent, the way a profile is swept. A
    /// circle put onto the poses along a curve rings the curve.
    pub fn onto(pose: &Pose, scale: f32) -> Self {
        Self {
            rotation: Mat3::from_cols(pose.normal, pose.binormal, pose.tangent),
            scale,
            offset: pose.position,
        }
    }

    pub fn of(transform: &Similarity) -> Self {
        Self {
            rotation: Mat3::from_quat(transform.rotation()),
            scale: transform.scale,
            offset: transform.offset,
        }
    }

    pub fn point(&self, point: Vec3) -> Vec3 {
        self.rotation * point * self.scale + self.offset
    }
}

/// The rotation which takes x, y and z to `x`, `y` and `z`, which have to
/// be at right angles. The same as `quat_from_basis` on the GPU, so both
/// come out with the same sign.
pub fn quat_from_basis(x: Vec3, y: Vec3, z: Vec3) -> Quat {
    let trace = x.x + y.y + z.z;
    let q = if trace > 0.0 {
        let s = 0.5 / (trace + 1.0).sqrt();
        Quat::from_xyzw((y.z - z.y) * s, (z.x - x.z) * s, (x.y - y.x) * s, 0.25 / s)
    } else if x.x > y.y && x.x > z.z {
        let s = 2.0 * (1.0 + x.x - y.y - z.z).max(0.0).sqrt();
        Quat::from_xyzw(0.25 * s, (y.x + x.y) / s, (z.x + x.z) / s, (y.z - z.y) / s)
    } else if y.y > z.z {
        let s = 2.0 * (1.0 + y.y - x.x - z.z).max(0.0).sqrt();
        Quat::from_xyzw((y.x + x.y) / s, 0.25 * s, (z.y + y.z) / s, (z.x - x.z) / s)
    } else {
        let s = 2.0 * (1.0 + z.z - x.x - y.y).max(0.0).sqrt();
        Quat::from_xyzw((z.x + x.z) / s, (z.y + y.z) / s, 0.25 * s, (x.y - y.x) / s)
    };
    q.normalize()
}

/// Turning by `degrees` around x, then y, then z, seen from the turned axes.
pub fn quat_from_degrees(degrees: Vec3) -> Quat {
    let radians = degrees * (std::f32::consts::PI / 180.0);
    (Quat::from_rotation_x(radians.x)
        * Quat::from_rotation_y(radians.y)
        * Quat::from_rotation_z(radians.z))
    .normalize()
}

/// Where a shape put onto `pose` goes, see [`Placement::onto`].
pub fn onto_pose(pose: &Pose, scale: f32) -> Similarity {
    aligned(pose, scale, Align::Pose)
}

/// Where a shape put onto `pose` goes, turned as `align` says. The same as
/// `reference_pose` on the GPU.
pub fn aligned(pose: &Pose, scale: f32, align: Align) -> Similarity {
    let rotation = match align {
        Align::Pose => quat_from_basis(pose.normal, pose.binormal, pose.tangent),
        Align::Upright => {
            // Where it heads, flat; straight up or down it heads nowhere.
            let heading = Vec3::new(pose.tangent.x, 0.0, pose.tangent.z)
                .try_normalize()
                .unwrap_or(Vec3::X);
            quat_from_basis(heading, Vec3::Y, heading.cross(Vec3::Y))
        }
        Align::Position => Quat::IDENTITY,
    };
    Similarity::new(rotation, scale, pose.position)
}

/// How the references to a shape differ from each other: each by numbers of its
/// own, which come from the seed and which refer to it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Variation {
    /// By how much the smallest references are smaller, from `0` to `1`. None
    /// gets larger than it would be, so bounds stay what they are.
    pub scale: f32,
    /// How far they are turned at most either way, in degrees.
    pub turn: f32,
    pub seed: u32,
}

impl Variation {
    /// Whether all references are the same.
    pub fn is_none(&self) -> bool {
        self.scale == 0.0 && self.turn == 0.0
    }

    /// `transform` of the reference on point `index`, varied. The same as
    /// `reference_pose` on the GPU.
    pub fn stored(&self, transform: Similarity, align: Align, index: u32) -> Similarity {
        if self.is_none() {
            return transform;
        }
        self.of(transform, align, pcg(index ^ pcg(self.seed)))
    }

    /// `transform` as the reference which `hash` belongs to alone has it. The
    /// same as `varied_scale` and `varied_rotation` on the GPU.
    pub fn of(&self, transform: Similarity, align: Align, hash: u32) -> Similarity {
        let random = |salt: u32| unit(pcg(hash ^ salt));
        let scale = transform.scale * (1.0 - self.scale.clamp(0.0, 1.0) * random(1));
        if self.turn == 0.0 {
            return Similarity { scale, ..transform };
        }
        let up = match align {
            // The x of the shape goes along the normal.
            Align::Pose => Vec3::X,
            Align::Upright | Align::Position => Vec3::Y,
        };
        let turn = Quat::from_axis_angle(up, self.turn.to_radians() * 2.0 * (random(2) - 0.5));
        let rotation = (transform.rotation() * turn).normalize();
        Similarity::new(rotation, scale, transform.offset)
    }
}

/// How each point gets its reference, as the inputs of [`REFERENCE`] say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placing {
    pub scale: f32,
    pub align: Align,
    pub variation: Variation,
}

impl Placing {
    pub fn given(inputs: &Inputs<'_>) -> Self {
        let number =
            |port: usize, default: f32| inputs.get::<f32>(port).first().copied().unwrap_or(default);
        Self {
            scale: number(2, 1.0),
            align: Align::from_choice(inputs.choice(3)),
            variation: Variation {
                scale: number(4, 0.0),
                turn: number(5, 0.0),
                seed: inputs.get::<u32>(6).first().copied().unwrap_or(0),
            },
        }
    }

    /// Writes the `each` rows of the reference on every one of `points`, given
    /// where it goes. Whether the references vary is asked once and not for each
    /// of them, so the ones which do not cost nothing for it.
    fn write(
        &self,
        tasks: &dyn TaskPool,
        points: &[Pose],
        each: usize,
        rows: &mut [ReferenceRow],
        write: impl Fn(usize, Similarity, &mut [ReferenceRow]) + Sync,
    ) {
        let Self {
            scale,
            align,
            variation,
        } = *self;
        match variation.is_none() {
            true => for_points(tasks, points.len(), each, rows, |point, rows| {
                write(point, aligned(&points[point], scale, align), rows)
            }),
            false => for_points(tasks, points.len(), each, rows, |point, rows| {
                let placed = aligned(&points[point], scale, align);
                write(point, variation.stored(placed, align, point as u32), rows)
            }),
        }
    }
}

/// A shape which can be placed by reference.
pub trait Shape: DataType + Sync + Send {
    /// The type of references to it.
    const REFERENCES: TypeInfo;
    /// What references to it are called, for people.
    const REFERENCES_LABEL: &'static str;

    /// Some of it, in groups, with the offsets of the groups, to compare
    /// both kernels with.
    fn examples() -> Vec<(Vec<Self>, Vec<u32>)>;
}

/// A shape whose references can also be realized, see
/// [`REALIZE`].
pub trait Placeable: Shape {
    fn placed(&self, place: &Placement) -> Self;

    /// The kernel of [`REALIZE`] for it, made with `realize_wgsl!` of `fn
    /// placed(value: Shape, place: Placement) -> Shape` and `alias Shape`
    /// for the type.
    const REALIZE_WGSL: &'static str;
}

/// The kernel of [`REALIZE`]: the curve functions, placing, `body` which
/// defines `Shape` and `placed` for the type, and the entries. A shape
/// which has no curves in it leaves out the curve functions with
/// `realize_wgsl!(without_curves "...")`. The files are found from the
/// root of the crate, so it works from any module.
macro_rules! realize_wgsl {
    ($body:literal) => {
        oneiroi_core::wgsl!(
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/curve/curve.wgsl")),
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/placement.wgsl")),
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/curve/place.wgsl")),
            $crate::reference::realize_wgsl!(@entries $body)
        )
    };
    (without_curves $body:literal) => {
        oneiroi_core::wgsl!(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/placement.wgsl")), $crate::reference::realize_wgsl!(@entries $body))
    };
    // A primitive, which has `pose_rotation_placed` and
    // `pose_origin_placed` to place its pose with.
    (primitive $body:literal) => {
        oneiroi_core::wgsl!(
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/placement.wgsl")),
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/primitive/dim3/placed.wgsl")),
            $crate::reference::realize_wgsl!(@entries $body)
        )
    };
    (@entries $body:literal) => {
        oneiroi_core::wgsl!(
            oneiroi_core::wgsl::ROTATE_WGSL,
            oneiroi_core::wgsl::SIMILARITY_WGSL,
            $body,
            "
fn placement_of(t: Similarity) -> Placement {
    let rotation = mat3x3<f32>(
        quat_rotate(t.rotation, vec3<f32>(1.0, 0.0, 0.0)),
        quat_rotate(t.rotation, vec3<f32>(0.0, 1.0, 0.0)),
        quat_rotate(t.rotation, vec3<f32>(0.0, 0.0, 1.0)),
    );
    return Placement(rotation, t.scale, t.offset);
}

fn realize_reference(index: u32) -> ReferenceRow {
    let places = in_instances_places();
    if (places == 0u) {
        return in_instances(index);
    }
    let outer = in_instances_outer();
    let block = in_instances_len() - outer - places;
    let at = index / block;
    var place = in_instances(outer + at % places);
    if (outer != 0u) {
        let around = in_instances(at / places);
        place.transform = similarity_then(around.transform, place.transform);
        place.first += around.first;
    }
    let row = in_instances(outer + places + index % block);
    return ReferenceRow(similarity_then(place.transform, row.transform), row.group, place.first + row.first);
}

fn realize_shapes(index: u32) -> Shape {
    let row = realize_reference(in_instances_row_of(index));
    let element = in_instances_prototype(in_instances_prototype_start(row.group) + index - row.first);
    return placed(element, placement_of(row.transform));
}

fn realize_offsets(group: u32) -> u32 {
    if (in_instances_len() == 0u) {
        return 0u;
    }
    if (group < output_len() - 1u) {
        return realize_reference(group).first;
    }
    return in_instances_total();
}
"
        )
    };
}

pub(crate) use realize_wgsl;

impl Shape for CurveSegment {
    const REFERENCES: TypeInfo = TypeInfo::references(
        "instances<cubic_nurbs_segment>",
        &<CurveSegment as DataType>::INFO,
    );
    const REFERENCES_LABEL: &'static str = "Curve references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![
            crate::curve::example_curves(&[6, 9]),
            crate::curve::example_curves(&[5]),
        ]
    }
}

impl Placeable for CurveSegment {
    fn placed(&self, place: &Placement) -> Self {
        CurveSegment::placed(self, place.rotation, place.scale, place.offset)
    }

    const REALIZE_WGSL: &'static str = realize_wgsl!(
        "
alias Shape = CurveSegment;

fn placed(value: Shape, place: Placement) -> Shape {
    return curve_placed(value, place);
}
"
    );
}

/// The patches of the curves of `points` swept with `profile`, a group
/// per curve.
pub(crate) fn swept_example<P: Profile>(
    points: &[usize],
    profile: &[P],
) -> (Vec<P::Patch>, Vec<u32>) {
    let (segments, offsets) = crate::curve::example_curves(points);
    let mut patches = Vec::new();
    let mut patch_offsets = vec![0];
    for curve in offsets.windows(2) {
        patches.extend(crate::curve::sweep_curve(
            &segments[curve[0] as usize..curve[1] as usize],
            profile,
            true,
            &[],
            1,
        ));
        patch_offsets.push(patches.len() as u32);
    }
    (patches, patch_offsets)
}

impl Shape for TubePatch {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<tube_patch>", &<TubePatch as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Tube references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![swept_example(&[6, 5], &[Circle::new(0.25)])]
    }
}

impl Placeable for TubePatch {
    fn placed(&self, place: &Placement) -> Self {
        TubePatch::placed(self, place)
    }

    const REALIZE_WGSL: &'static str = realize_wgsl!(
        "
alias Shape = TubePatch;

fn placed(value: Shape, place: Placement) -> Shape {
    var placed = value;
    placed.segment = curve_placed(value.segment, place);
    placed.radius = value.radius * place.scale;
    // The planes it is cut at turn along.
    placed.miter_start = vec4<f32>(place.rotation * value.miter_start.xyz, 0.0);
    placed.miter_end = vec4<f32>(place.rotation * value.miter_end.xyz, 0.0);
    return placed;
}
"
    );
}

impl Shape for SweptPatch {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<swept_patch>", &<SweptPatch as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Swept surface references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        let (profile, _) = crate::curve::example_curves(&[4]);
        let small: Vec<_> = profile
            .iter()
            .map(|segment| segment.placed(Mat3::IDENTITY, 0.1, Vec3::ZERO))
            .collect();
        vec![swept_example(&[5, 6], &small)]
    }
}

impl Placeable for SweptPatch {
    fn placed(&self, place: &Placement) -> Self {
        SweptPatch::placed(self, place)
    }

    const REALIZE_WGSL: &'static str = realize_wgsl!(
        "
alias Shape = SweptPatch;

fn placed(value: Shape, place: Placement) -> Shape {
    var placed = value;
    placed.spine = curve_placed(value.spine, place);
    // The profile lies in the poses of the spine, which turn along: it
    // only grows with the scale.
    let unturned = Placement(mat3x3<f32>(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0)), place.scale, vec3<f32>(0.0));
    placed.profile = curve_placed(value.profile, unturned);
    // The planes it is cut at turn along.
    placed.miter_start = vec4<f32>(place.rotation * value.miter_start.xyz, 0.0);
    placed.miter_end = vec4<f32>(place.rotation * value.miter_end.xyz, 0.0);
    return placed;
}
"
    );
}

/// A circle has no place of its own, it is around the origin in the plane
/// of x and y. References to it can be anywhere, but there is nothing to
/// copy them into.
impl Shape for Circle {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<circle>", &<Circle as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "Circle references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        vec![(
            vec![Circle::new(0.5), Circle::new(1.0), Circle::new(2.0)],
            vec![0, 1, 3],
        )]
    }
}

generic_node! {
    /// A reference to a shape on every point: turned to match the pose there,
    /// scaled, and moved onto it.
    ///
    /// The `x` of the shape goes along the normal of the pose, `y` along its
    /// binormal and `z` along its tangent, the way a profile is swept. A
    /// circle put onto the poses along a curve rings the curve.
    ///
    /// Nothing of the shape is copied: the references only refer to
    /// it, however many there are.
    pub static REFERENCE = "instance.on_points" {
        label: "Reference on Points",
        category: "Reference",
        inputs {
            /// Where the references go, like the poses of Sample Curve. Every point
            /// gets a reference to all of the shape. Points of Distribute Points
            /// give references which are only made where they are drawn, as many as
            /// can be seen from there.
            port GenericPort::implementing("points", POINTS).required();
            /// What is placed: a shape, or references, which are then put onto
            /// every point together. Each group of the shape is a reference to
            /// its own.
            port GenericPort::implementing("shape", PLACEABLE).grouped();
            /// How large the references are: all of them, or the largest where
            /// `random_scale` makes some smaller.
            port GenericPort::exact::<f32>("scale").with_default(&[1.0f32]).one() => Factor;
            /// How the references are turned: as the pose is (`pose`), upright with
            /// their `x` where the curve heads and their `y` up, like the posts of
            /// a fence along a path (`upright`), or not at all (`position`).
            port GenericPort::exact::<u32>("align").choices(Align::CHOICES);
            /// How different the references are in size: with `0.3` each is up to
            /// 30% smaller than `scale`, with `0` they are all the same.
            port GenericPort::exact::<f32>("random_scale").with_default(&[0.0f32]).one() => Fraction in "Random";
            /// How far each reference is turned at random, in degrees either way:
            /// `180` turns them every way. Upright and unturned references turn
            /// about their `y`, which is up, others about their `x`, which goes
            /// along the normal of the pose.
            port GenericPort::exact::<f32>("random_turn").with_default(&[0.0f32]).one() => Angle in "Random";
            /// Another seed gives other random sizes and turns. The reference on a
            /// point keeps its own when more points come after it.
            port GenericPort::exact::<u32>("seed").with_default(&[0u32]).one() => Seed in "Random";
        }
        outputs {
            /// The references, a group of them per point.
            port GenericPort::implementing("instances", PLACEABLE).grouped(), "References";
        }
    }
}

generic_node! {
    /// Puts a shape somewhere else: scaled, turned and then moved. Given
    /// references, it does that to all of them, on top of where they are.
    ///
    /// Nothing of the shape is copied, it is only said where it goes.
    pub static TRANSFORM = "instance.transform" {
        label: "Transform",
        category: "Reference",
        inputs {
            /// What is put somewhere else, a shape or references.
            port GenericPort::implementing("shape", PLACEABLE).grouped();
            /// How far it is moved.
            port GenericPort::exact::<Vec3>("translate").with_default(&[Vec3::ZERO]).one() => Length;
            /// How far it is turned, in degrees: around x, then y, then z.
            port GenericPort::exact::<Vec3>("rotate").with_default(&[Vec3::ZERO]).one() => Angle;
            /// How large it gets, the same in every direction.
            port GenericPort::exact::<f32>("scale").with_default(&[1.0f32]).one() => Factor;
        }
        outputs {
            /// Where it is now, a reference per group of the shape.
            port GenericPort::implementing("instances", PLACEABLE).grouped(), "References";
        }
    }
}

generic_node! {
    /// Copies of the shape where its references are, for whatever needs the
    /// shapes themselves.
    ///
    /// This costs work and room for every element of every reference, which
    /// references do not. It happens on its own where references are linked to
    /// a port which takes a shape.
    pub static REALIZE = "instance.realize" {
        label: "Realize References",
        category: "Reference",
        inputs {
            /// The references to make a shape of each of.
            port GenericPort::implementing("instances", PLACEABLE), "References";
        }
        outputs {
            /// The copies, a group per reference.
            port GenericPort::implementing("shapes", PLACEABLE).grouped();
        }
    }
}

/// Where the poses of examples go: turned every way, some of them far off.
fn example_poses(count: usize) -> Vec<Pose> {
    (0..count)
        .map(|i| {
            let angle = i as f32 * 0.9 + 0.3;
            let rotation = Quat::from_euler(glam::EulerRot::XYZ, angle, angle * 0.7, -angle * 1.3);
            Pose {
                position: Vec3::new(i as f32 * 3.0, -2.0, 1.0 + i as f32),
                tangent: rotation * Vec3::Z,
                normal: rotation * Vec3::X,
                binormal: rotation * Vec3::Y,
            }
        })
        .collect()
}

/// References to every group of `offsets`, each somewhere else.
fn example_rows(len: usize, offsets: &[u32]) -> Vec<ReferenceRow> {
    let groups = group_ranges(len, offsets);
    let mut first = 0;
    groups
        .iter()
        .enumerate()
        .map(|(group, range)| {
            let angle = group as f32 * 1.1 + 0.2;
            let row = ReferenceRow {
                transform: Similarity::new(
                    Quat::from_euler(glam::EulerRot::XYZ, -angle, angle * 0.5, angle),
                    0.5 + group as f32 * 0.25,
                    Vec3::new(group as f32, 1.0, -2.0 * group as f32),
                ),
                group: group as u32,
                first,
            };
            first += range.len() as u32;
            row
        })
        .collect()
}

pub(crate) fn group_ranges(len: usize, offsets: &[u32]) -> Vec<std::ops::Range<usize>> {
    match offsets.is_empty() {
        true => vec![0..len],
        false => offsets
            .windows(2)
            .map(|pair| (pair[0] as usize).min(len)..(pair[1] as usize).min(len))
            .collect(),
    }
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

/// The words of references to example `which` of `S`: the rows, their
/// offsets, the shape, its offsets and the total of the references.
pub(crate) fn references_example<S: Shape>(
    which: usize,
) -> (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let examples = S::examples();
    let (shape, offsets) = &examples[which.min(examples.len() - 1)];
    let rows = example_rows(shape.len(), offsets);
    let total = group_ranges(shape.len(), offsets)
        .iter()
        .map(|range| range.len() as u32)
        .sum();
    (
        words(&rows),
        Vec::new(),
        words(shape),
        offsets.clone(),
        ReferenceTotal::single(rows.len() as u32, total).words(),
    )
}

/// The words of `block` references to the first example of `S` in `places` places, or only the
/// references without any: the rows, the shape, its offsets and the total of the references.
pub(crate) fn many_references_example<S: Shape>(
    places: usize,
    block: usize,
) -> (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let (shape, offsets) = S::examples().remove(0);
    let groups = group_ranges(shape.len(), &offsets);
    let placed = |pose: &Pose, scale: f32| onto_pose(pose, scale);
    let mut first = 0;
    let rows: Vec<ReferenceRow> = example_poses(block)
        .iter()
        .enumerate()
        .map(|(index, pose)| {
            let group = index % groups.len();
            let row = ReferenceRow {
                transform: placed(pose, 0.5),
                group: group as u32,
                first,
            };
            first += groups[group].len() as u32;
            row
        })
        .collect();
    let places: Vec<ReferenceRow> = example_poses(places)
        .iter()
        .enumerate()
        .map(|(index, pose)| ReferenceRow {
            transform: placed(pose, 1.5),
            group: 0,
            first: index as u32 * first,
        })
        .collect();
    let total = ReferenceTotal {
        elements: places.len().max(1) as u32 * first,
        block_rows: block as u32,
        block_elements: first,
        places: places.len() as u32,
        outer: 0,
    };
    let mut table = words(&places);
    table.extend(words(&rows));
    (table, words(&shape), offsets, total.words())
}

/// The box of what [`REFERENCE`] makes, of a shape and of references alike: the shape
/// as it can be on a point, on any place in the box of the points.
pub(crate) fn reference_bounds(known: &Known<'_>) -> Option<Bounds> {
    let points = bounds::given(known, 0)?;
    let scale = known.value(2, 1.0f32)?;
    // The smallest references are nearer to the points than the largest ones.
    let least = scale * (1.0 - known.value(4, 0.0f32)?.clamp(0.0, 1.0));
    let shape = bounds::given(known, 1)?;
    let shape = shape.scaled(scale).union(shape.scaled(least));
    let turns = known.value(5, 0.0f32)? != 0.0;
    Some(points.plus(match Align::from_choice(known.choice(3)?) {
        Align::Position if !turns => shape,
        Align::Position | Align::Upright => bounds::around_y(shape),
        Align::Pose => bounds::around_origin(shape),
    }))
}

/// The box of what [`TRANSFORM`] makes.
fn transform_bounds(known: &Known<'_>) -> Option<Bounds> {
    let place = Similarity::new(
        quat_from_degrees(known.value(2, Vec3::ZERO)?),
        known.value(3, 1.0)?,
        known.value(1, Vec3::ZERO)?,
    );
    Some(bounds::given(known, 0)?.placed(&place))
}

/// `references` of [`many_references_example`] in `outer` places.
pub(crate) fn in_outer_places(
    outer: usize,
    (table, shape, offsets, total): (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>),
) -> (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let given = ReferenceTotal::of_words(&total);
    let places: Vec<ReferenceRow> = example_poses(outer)
        .iter()
        .enumerate()
        .map(|(index, pose)| ReferenceRow {
            transform: onto_pose(pose, 0.7),
            group: 0,
            first: index as u32 * given.elements,
        })
        .collect();
    let mut rows = words(&places);
    rows.extend(table);
    let total = ReferenceTotal {
        elements: given.elements * outer as u32,
        outer: outer as u32,
        ..given
    };
    (rows, shape, offsets, total.words())
}

/// The rows of references to a shape on every point: one per point and
/// group of the shape.
fn reference(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<Pose>(0);
    let groups = inputs.groups(1);
    let covered = covered(inputs, 1);
    let starts = group_firsts(&groups);
    let placing = Placing::given(inputs);
    // A row per point and group, written right where it is kept.
    let rows = outputs.alloc_unset::<ReferenceRow>(0, points.len() * starts.len());
    placing.write(
        inputs.tasks(),
        points,
        starts.len(),
        rows,
        |point, transform, rows| {
            for ((group, start), row) in starts.iter().enumerate().zip(rows) {
                *row = ReferenceRow {
                    transform,
                    group: group as u32,
                    first: point as u32 * covered + start,
                };
            }
        },
    );
    outputs.set_groups(0, &per_point(points.len(), groups_count(inputs)));
    outputs.set_total(0, reference_total(inputs));
}

fn groups_count(inputs: &Inputs<'_>) -> usize {
    inputs.group_count(1)
}

/// How many elements the groups of input `index` cover together: as many
/// as one reference to all of them has.
fn covered(inputs: &Inputs<'_>, index: usize) -> u32 {
    inputs
        .groups(index)
        .iter()
        .map(|range| range.len() as u32)
        .sum()
}

/// Where the reference to each group starts in a reference to all of them.
fn group_firsts(groups: &[std::ops::Range<usize>]) -> Vec<u32> {
    groups
        .iter()
        .scan(0, |first, range| {
            let start = *first;
            *first += range.len() as u32;
            Some(start)
        })
        .collect()
}

/// A block of references per point of a shape, each with a row per group.
fn reference_total(inputs: &Inputs<'_>) -> ReferenceTotal {
    let groups = inputs.group_count(1) as u32;
    ReferenceTotal::repeated(
        inputs.len(0) as u32,
        ReferenceTotal::single(groups, covered(inputs, 1)),
        groups,
    )
}

/// Fewer references than that all have a row of their own: they are small, and reading one
/// row is less work than putting two together.
const LEAST_IN_PLACES: u64 = 1 << 16;

/// More places than that are kept as places in places. A view puts those together which
/// it sees, and has room for about as many: with fewer, that would be more memory than the
/// rows. It also leaves less than 2^13 rows for a block, as references are counted with 32
/// bits, so a view can count the references to the places it has with as many.
const MOST_PLACES: u64 = 1 << 19;

/// How many references the references to an input are on every point together, and how those are
/// kept. With `PLACES` many of them are the places of a block: the given places on every
/// point, or the points with all given references in the block, whichever takes fewer rows.
///
/// Where the places of all points together would be more than [`MOST_PLACES`], the points
/// are kept as outer places, in which the given ones are. References to such references only
/// get more outer places, so however references are nested, there are three levels at most.
///
/// Only from what is known without a row, as the GPU has to be told how much it writes.
fn references_to_references_total<const PLACES: bool>(inputs: &Inputs<'_>) -> ReferenceTotal {
    let points = inputs.len(0) as u32;
    let given = inputs.total(1);
    let references = inputs.references(1) as u32;
    let written_out = ReferenceTotal::repeated(points, given, references);
    let of_all = |given: ReferenceTotal| ReferenceTotal {
        elements: written_out.elements,
        ..given
    };
    let all = u64::from(points) * u64::from(references);
    if !PLACES || (given.places == 0 && all <= LEAST_IN_PLACES) || points == 0 {
        return written_out;
    }
    if given.outer > 0 {
        return ReferenceTotal {
            outer: points.saturating_mul(given.outer),
            ..of_all(given)
        };
    }
    let on_points = ReferenceTotal {
        places: points,
        ..written_out
    };
    let given_places = (given.places > 0).then(|| ReferenceTotal {
        places: points.saturating_mul(given.places),
        ..of_all(given)
    });
    let rows = |total: &ReferenceTotal| u64::from(total.place_rows()) + u64::from(total.block_rows);
    let total = given_places
        .into_iter()
        .chain([on_points])
        .min_by_key(rows)
        .expect("there is one");
    let places = u64::from(points) * u64::from(given.places);
    let in_places = ReferenceTotal {
        outer: points,
        ..of_all(given)
    };
    if places > MOST_PLACES && rows(&total) > MOST_PLACES && rows(&in_places) < rows(&total) {
        return in_places;
    }
    // A table which can not be bound at once is only drawn if it is plain rows.
    let fits = rows(&total) * u64::from(ReferenceRow::INFO.words) <= u64::from(MOST_BOUND_WORDS);
    match given.places > 0 || (fits && rows(&total) < all) {
        true => total,
        false => written_out,
    }
}

/// How many rows references to `total` are, on `points` with the references to input 1 on each.
fn references_to_references_rows(inputs: &Inputs<'_>, total: ReferenceTotal) -> usize {
    match total.places {
        0 => inputs.len(0) * inputs.references(1),
        _ => total.place_rows() as usize + total.block_rows as usize,
    }
}

/// Calls `write` with every point and its `each` of `rows`, the points
/// split up over `tasks` where that is worth it.
fn for_points(
    tasks: &dyn TaskPool,
    points: usize,
    each: usize,
    rows: &mut [ReferenceRow],
    write: impl Fn(usize, &mut [ReferenceRow]) + Sync,
) {
    if each == 0 {
        return;
    }
    let runs = parallel::even(
        points,
        parallel::chunks(tasks, points, points * each, ElementCost::Write),
    );
    let parts = parallel::cut(rows, runs.iter().map(|run| run.len() * each));
    parallel::run(
        tasks,
        parts.into_iter().zip(runs).collect(),
        |(rows, run)| {
            for (point, rows) in run.zip(rows.chunks_mut(each)) {
                write(point, rows);
            }
        },
    );
}

/// Offsets of `points` groups of `each` rows.
fn per_point(points: usize, each: usize) -> Vec<u32> {
    (0..=points).map(|point| (point * each) as u32).collect()
}

/// References on every point, all of them together on each.
fn references_to_references<const PLACES: bool>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<Pose>(0);
    let given = inputs.reference_table(1);
    let elements = inputs.total(1).elements;
    debug_assert!(PLACES || given.places.is_empty(), "nobody made places");
    let total = references_to_references_total::<PLACES>(inputs);
    let rows = outputs.alloc_unset::<ReferenceRow>(0, references_to_references_rows(inputs, total));
    // The rows which follow from the points, and those which stay as they were given.
    let moved = match total.outer {
        0 => total.places,
        outer => outer,
    };
    let (places, rows) = rows.split_at_mut(moved as usize);
    let of_point = |point: usize, transform: Similarity| ReferenceRow {
        transform,
        group: 0,
        first: (point as u32).wrapping_mul(elements),
    };
    // What is on every point: the outermost places given, all given references, or only the
    // point itself with all of them in its block or in its places.
    let given_rows = inputs.get::<ReferenceRow>(1);
    let given_places = match given.outer {
        [] => given.places,
        outer => outer,
    };
    let (on_points, each) = match (places.len(), given_places) {
        (0, _) => (rows, Some(given.rows)),
        _ if total.outer > 0 && given.outer.is_empty() => {
            rows.copy_from_slice(given_rows);
            (places, None)
        }
        (count, given_places @ [_, ..]) if count == points.len() * given_places.len() => {
            rows.copy_from_slice(&given_rows[given_places.len()..]);
            (places, Some(given_places))
        }
        _ => {
            for (row, reference) in rows.iter_mut().zip(given.iter()) {
                *row = reference;
            }
            (places, None)
        }
    };
    Placing::given(inputs).write(
        inputs.tasks(),
        points,
        each.map_or(1, <[ReferenceRow]>::len),
        on_points,
        |point, pose, rows| {
            let place = of_point(point, pose);
            match each {
                None => rows.fill(place),
                Some(each) => {
                    for (given, row) in each.iter().zip(rows) {
                        *row = place.put(given);
                    }
                }
            }
        },
    );
    outputs.set_groups(0, &per_point(points.len(), given.len()));
    outputs.set_total(0, total);
}

/// The transform [`TRANSFORM`] is given.
fn given_transform(inputs: &Inputs<'_>) -> Similarity {
    let translate = inputs.get::<Vec3>(1).first().copied().unwrap_or(Vec3::ZERO);
    let rotate = inputs.get::<Vec3>(2).first().copied().unwrap_or(Vec3::ZERO);
    let scale = inputs.get::<f32>(3).first().copied().unwrap_or(1.0);
    Similarity::new(quat_from_degrees(rotate), scale, translate)
}

/// A reference to every group of a shape, all of them put the same way.
fn transform(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let transform = given_transform(inputs);
    let rows: Vec<ReferenceRow> = inputs
        .groups(0)
        .iter()
        .enumerate()
        .scan(0, |first, (group, range)| {
            let row = ReferenceRow {
                transform,
                group: group as u32,
                first: *first,
            };
            *first += range.len() as u32;
            Some(row)
        })
        .collect();
    outputs.set_total(
        0,
        ReferenceTotal::single(rows.len() as u32, covered(inputs, 0)),
    );
    outputs.set(0, &rows);
}

/// References put further: the transform on top of where they are. Of references in places only
/// the outermost of those move.
fn transform_references(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let transform = given_transform(inputs);
    let given = inputs.get::<ReferenceRow>(0);
    let table = inputs.reference_table(0);
    let moved = match (table.outer, table.places) {
        ([], []) => table.rows,
        ([], places) => places,
        (outer, _) => outer,
    };
    let rows = outputs.alloc_unset::<ReferenceRow>(0, given.len());
    for (row, given) in rows.iter_mut().zip(moved) {
        *row = ReferenceRow {
            transform: transform.then(&given.transform),
            ..*given
        };
    }
    rows[moved.len()..].copy_from_slice(&given[moved.len()..]);
    outputs.set_total(0, inputs.total(0));
}

/// The shape repeated for every reference, a group each.
fn realize<P: Placeable>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let references = inputs.reference_table(0);
    let shape = inputs.prototype::<P>(0);
    let groups = inputs.prototype_groups(0);
    let range = |row: &ReferenceRow| groups.get(row.group as usize).cloned().unwrap_or(0..0);
    let mut offsets = Vec::with_capacity(references.len() + 1);
    offsets.push(0);
    for row in references.iter() {
        offsets.push(offsets[offsets.len() - 1] + range(&row).len() as u32);
    }
    // Every reference is written where it is kept, runs of whole references with
    // about as many elements on each thread.
    let total = offsets[references.len()] as usize;
    let placed = outputs.alloc_unset::<P>(0, total);
    let tasks = inputs.tasks();
    let runs = parallel::balanced(
        &offsets,
        parallel::chunks(tasks, references.len(), total, ElementCost::Place),
    );
    let parts = parallel::cut(
        placed,
        runs.iter()
            .map(|run| (offsets[run.end] - offsets[run.start]) as usize),
    );
    parallel::run(
        tasks,
        parts.into_iter().zip(runs).collect(),
        |(placed, run)| {
            let mut placed = placed.iter_mut();
            for row in run.map(|reference| references.reference(reference)) {
                let place = Placement::of(&row.transform);
                // The shape first, so that no element is taken past the reference.
                for (value, reference) in shape[range(&row)].iter().zip(placed.by_ref()) {
                    *reference = value.placed(&place);
                }
            }
        },
    );
    outputs.set_groups(0, &offsets);
}

struct Ports<S>(PhantomData<S>);

impl<S: Shape> Ports<S> {
    const REFERENCE: &'static [PortDecl] = &REFERENCE.inputs_of::<7>(&[Pose::INFO, S::INFO]);
    const REFERENCES_TO_REFERENCES: &'static [PortDecl] =
        &REFERENCE.inputs_of::<7>(&[Pose::INFO, S::REFERENCES]);
    const REFERENCE_OUT: &'static [PortDecl] = &[PortDecl::of("instances", S::REFERENCES)
        .grouped()
        .references_to(1)];

    const TRANSFORM: &'static [PortDecl] = &TRANSFORM.inputs_of::<4>(&[S::INFO]);
    const TRANSFORM_REFERENCES: &'static [PortDecl] = &TRANSFORM.inputs_of::<4>(&[S::REFERENCES]);
    const TRANSFORM_OUT: &'static [PortDecl] = &[PortDecl::of("instances", S::REFERENCES)
        .grouped()
        .references_to(0)
        .follows(&[0])];
    const TRANSFORM_REFERENCES_OUT: &'static [PortDecl] =
        &[PortDecl::of("instances", S::REFERENCES)
            .grouped_like(0)
            .references_to(0)];

    const REFERENCE_GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: wgsl!(
            ROTATE_WGSL,
            SIMILARITY_WGSL,
            ALIGNED_WGSL,
            PCG,
            VARIED_WGSL,
            include_str!("reference/pose.wgsl"),
            "
fn reference_rows(index: u32) -> ReferenceRow {
    let groups = in_shape_groups();
    let point = index / groups;
    let group = index % groups;
    let covered = in_shape_end(groups - 1u) - in_shape_start(0u);
    return ReferenceRow(reference_pose(point), group, point * covered + in_shape_start(group) - in_shape_start(0u));
}

fn reference_offsets(point: u32) -> u32 {
    return point * in_shape_groups();
}
"
        ),
        outputs: &[
            GpuOutput {
                entry: "reference_rows",
                len: |inputs| inputs.len(0) * inputs.group_count(1),
                words: None,
            },
            GpuOutput {
                entry: "reference_offsets",
                len: |inputs| inputs.len(0) + 1,
                words: Some(|inputs| per_point(inputs.len(0), inputs.group_count(1))),
            },
            GpuOutput {
                entry: "",
                len: |_| 1,
                words: Some(|inputs| reference_total(inputs).words()),
            },
        ],
        requires: DeviceCaps::NONE,
        // The offsets of the shape, for the total.
        reads: &[7],
        accepts: None,
        examples: &[
            || {
                let (shape, offsets) = S::examples().remove(0);
                vec![words(&example_poses(3)), words(&shape), words(&[1.5f32]), vec![Align::Pose as u32], Vec::new(), Vec::new(), Vec::new(), offsets]
            },
            || {
                let (shape, _) = S::examples().remove(0);
                vec![words(&example_poses(2)), words(&shape), Vec::new(), vec![Align::Upright as u32], words(&[0.0f32]), words(&[25.0f32]), vec![0], Vec::new()]
            },
            || {
                let (shape, offsets) = S::examples().remove(0);
                vec![Vec::new(), words(&shape), Vec::new(), vec![Align::Position as u32], words(&[0.4f32]), words(&[180.0f32]), vec![5], offsets]
            },
            || {
                let (shape, offsets) = S::examples().remove(0);
                vec![words(&example_poses(4)), words(&shape), words(&[0.5f32]), vec![Align::Upright as u32], Vec::new(), Vec::new(), Vec::new(), offsets]
            },
        ],
        work: cost::write,
        stages: &[],
    }];

    const REFERENCES_TO_REFERENCES_GPU: &'static [GpuKernel] =
        &[Self::references_to_references_gpu::<false>()];
    const REFERENCES_IN_PLACES_GPU: &'static [GpuKernel] =
        &[Self::references_to_references_gpu::<true>()];

    /// How many of the examples are kept as a row for each reference whether or not there are
    /// places.
    const WRITTEN_OUT_EXAMPLES: usize = 3;
    const REFERENCES_TO_REFERENCES_EXAMPLES: &'static [fn() -> Vec<Vec<u32>>] = &[
        || {
            let (rows, groups, shape, offsets, total) = references_example::<S>(0);
            vec![
                words(&example_poses(3)),
                rows,
                words(&[2.0f32]),
                vec![Align::Pose as u32],
                words(&[0.0f32]),
                words(&[25.0f32]),
                vec![0],
                groups,
                shape,
                offsets,
                total,
            ]
        },
        || {
            let (rows, groups, shape, offsets, total) = references_example::<S>(1);
            vec![
                words(&example_poses(1)),
                rows,
                Vec::new(),
                vec![Align::Upright as u32],
                words(&[0.4f32]),
                words(&[180.0f32]),
                vec![5],
                groups,
                shape,
                offsets,
                total,
            ]
        },
        || {
            let (rows, groups, shape, offsets, total) = references_example::<S>(0);
            vec![
                words(&example_poses(2)),
                rows,
                Vec::new(),
                vec![Align::Position as u32],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                groups,
                shape,
                offsets,
                total,
            ]
        },
        // So many that they are kept as places: rows on points, places on few points,
        // on so many places that those are kept in places, and on so many points that all
        // references are the block.
        || {
            let (rows, shape, offsets, total) = many_references_example::<S>(0, 300);
            vec![
                words(&example_poses(300)),
                rows,
                words(&[2.0f32]),
                vec![Align::Pose as u32],
                Vec::new(),
                words(&[25.0f32]),
                vec![1],
                Vec::new(),
                shape,
                offsets,
                total,
            ]
        },
        || {
            let (rows, shape, offsets, total) = many_references_example::<S>(260, 260);
            vec![
                words(&example_poses(3)),
                rows,
                Vec::new(),
                vec![Align::Upright as u32],
                words(&[0.4f32]),
                Vec::new(),
                vec![2],
                Vec::new(),
                shape,
                offsets,
                total,
            ]
        },
        || {
            let (rows, shape, offsets, total) = many_references_example::<S>(700, 3);
            vec![
                words(&example_poses(800)),
                rows,
                words(&[2.0f32]),
                vec![Align::Pose as u32],
                words(&[0.4f32]),
                Vec::new(),
                vec![3],
                Vec::new(),
                shape,
                offsets,
                total,
            ]
        },
        // References which are in outer places already.
        || {
            let (rows, shape, offsets, total) =
                in_outer_places(5, many_references_example::<S>(6, 7));
            vec![
                words(&example_poses(4)),
                rows,
                Vec::new(),
                vec![Align::Upright as u32],
                Vec::new(),
                words(&[25.0f32]),
                vec![4],
                Vec::new(),
                shape,
                offsets,
                total,
            ]
        },
        || {
            let (rows, shape, offsets, total) = many_references_example::<S>(4, 3);
            vec![
                words(&example_poses(6000)),
                rows,
                Vec::new(),
                vec![Align::Pose as u32],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                shape,
                offsets,
                total,
            ]
        },
    ];

    const fn references_to_references_gpu<const PLACES: bool>() -> GpuKernel {
        GpuKernel {
        wgsl: wgsl!(
            ROTATE_WGSL,
            SIMILARITY_WGSL,
            ALIGNED_WGSL,
            PCG,
            VARIED_WGSL,
            include_str!("reference/pose.wgsl"),
            "
// `row` of what is in `place`.
fn put(place: ReferenceRow, row: ReferenceRow) -> ReferenceRow {
    return ReferenceRow(similarity_then(place.transform, row.transform), row.group, place.first + row.first);
}

fn point_place(point: u32) -> ReferenceRow {
    return ReferenceRow(reference_pose(point), 0u, point * in_shape_total());
}

fn reference_rows(index: u32) -> ReferenceRow {
    let points = in_points_len();
    // Of the given references: how many places there are, those of them which are outer ones,
    // and rows of a block.
    let outer = in_shape_outer();
    let places = in_shape_places();
    let block = in_shape_len() - outer - places;
    // Which of the ways of `references_to_references_total` it is follows from how many rows
    // there are: every reference has one, or the given places are on every point.
    let rows = output_len();
    var each = 0u;
    if (outer != 0u) {
        each = outer;
    } else if (places == 0u && rows == points * block) {
        each = block;
    } else if (places != 0u && rows == points * places + block) {
        each = places;
    }
    if (each != 0u) {
        let point = index / each;
        if (point < points) {
            return put(point_place(point), in_shape(index - point * each));
        }
        // What was behind those stays as it is.
        return in_shape(index - points * each + each);
    }
    // Or a place for every point, and the block is all given references.
    if (index < points) {
        return point_place(index);
    }
    let reference = index - points;
    // Those are kept as they are if they are in places of their own there. Two places of
    // two rows would be as many either way, and are never kept like that.
    let kept = rows == points + places + block && places + block != places * block;
    if (places == 0u || kept) {
        return in_shape(reference);
    }
    return put(in_shape(reference / block), in_shape(places + reference % block));
}

fn reference_offsets(point: u32) -> u32 {
    let places = in_shape_places();
    let outer = in_shape_outer();
    return point * max(outer, 1u) * max(places, 1u) * (in_shape_len() - outer - places);
}
"
        ),
        outputs: &[
            GpuOutput {
                entry: "reference_rows",
                len: |inputs| references_to_references_rows(inputs, references_to_references_total::<PLACES>(inputs)),
                words: None,
            },
            GpuOutput {
                entry: "reference_offsets",
                len: |inputs| inputs.len(0) + 1,
                words: Some(|inputs| per_point(inputs.len(0), inputs.references(1))),
            },
            GpuOutput {
                entry: "",
                len: |_| 1,
                words: Some(|inputs| references_to_references_total::<PLACES>(inputs).words()),
            },
        ],
        requires: DeviceCaps::NONE,
        // The total of the references which are put onto the points.
        reads: &[10],
        accepts: None,
        examples: match PLACES {
                true => Self::REFERENCES_TO_REFERENCES_EXAMPLES,
                // Nobody makes references in places then, and nobody takes them.
                false => Self::REFERENCES_TO_REFERENCES_EXAMPLES
                    .split_at(Self::WRITTEN_OUT_EXAMPLES)
                    .0,
            },
        work: cost::write,
        stages: &[],
    }
    }

    const TRANSFORM_GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: wgsl!(
            ROTATE_WGSL,
            SIMILARITY_WGSL,
            include_str!("reference/given.wgsl"),
            "
fn transform_rows(group: u32) -> ReferenceRow {
    // Where the groups before this one end, together.
    return ReferenceRow(transform_given(), group, in_shape_start(group) - in_shape_start(0u));
}

fn transform_offsets(group: u32) -> u32 {
    return 0u;
}
"
        ),
        outputs: &[
            GpuOutput {
                entry: "transform_rows",
                len: |inputs| inputs.group_count(0),
                words: None,
            },
            // A single group of all references.
            GpuOutput {
                entry: "transform_offsets",
                len: |_| 0,
                words: Some(|_| Vec::new()),
            },
            GpuOutput {
                entry: "",
                len: |_| 1,
                words: Some(|inputs| {
                    ReferenceTotal::single(inputs.group_count(0) as u32, covered(inputs, 0)).words()
                }),
            },
        ],
        requires: DeviceCaps::NONE,
        // The offsets of the shape, for the total.
        reads: &[4],
        accepts: None,
        examples: &[
            || {
                let (shape, offsets) = S::examples().remove(0);
                let (translate, rotate) = (
                    words(&[Vec3::new(1.0, -2.0, 3.0)]),
                    words(&[Vec3::new(30.0, -45.0, 120.0)]),
                );
                vec![words(&shape), translate, rotate, words(&[0.5f32]), offsets]
            },
            || {
                let (shape, _) = S::examples().remove(0);
                vec![
                    words(&shape),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ]
            },
        ],
        work: cost::write,
        stages: &[],
    }];

    const TRANSFORM_REFERENCES_GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: wgsl!(
            ROTATE_WGSL,
            SIMILARITY_WGSL,
            include_str!("reference/given.wgsl"),
            "
fn transform_rows(index: u32) -> ReferenceRow {
    let row = in_shape(index);
    let outer = in_shape_outer();
    let places = select(outer, in_shape_places(), outer == 0u);
    if (places != 0u && index >= places) {
        return row;
    }
    return ReferenceRow(similarity_then(transform_given(), row.transform), row.group, row.first);
}
"
        ),
        outputs: &[
            GpuOutput {
                entry: "transform_rows",
                len: |inputs| inputs.len(0),
                words: None,
            },
            GpuOutput {
                entry: "",
                len: |_| 1,
                words: Some(|inputs| inputs.total(0).words()),
            },
        ],
        requires: DeviceCaps::NONE,
        // The total of the references which are put further.
        reads: &[7],
        accepts: None,
        examples: &[
            || {
                let (rows, groups, shape, offsets, total) = references_example::<S>(0);
                let (translate, rotate) = (
                    words(&[Vec3::new(-1.0, 0.5, 2.0)]),
                    words(&[Vec3::new(10.0, 200.0, -30.0)]),
                );
                vec![
                    rows,
                    translate,
                    rotate,
                    words(&[3.0f32]),
                    groups,
                    shape,
                    offsets,
                    total,
                ]
            },
            || {
                let (rows, shape, offsets, total) = many_references_example::<S>(4, 3);
                let (translate, rotate) = (
                    words(&[Vec3::new(2.0, 0.0, -1.0)]),
                    words(&[Vec3::new(0.0, 30.0, 0.0)]),
                );
                vec![
                    rows,
                    translate,
                    rotate,
                    words(&[0.5f32]),
                    Vec::new(),
                    shape,
                    offsets,
                    total,
                ]
            },
            || {
                let (rows, shape, offsets, total) =
                    in_outer_places(5, many_references_example::<S>(4, 3));
                let (translate, rotate) = (
                    words(&[Vec3::new(2.0, 0.0, -1.0)]),
                    words(&[Vec3::new(0.0, 30.0, 0.0)]),
                );
                vec![
                    rows,
                    translate,
                    rotate,
                    words(&[0.5f32]),
                    Vec::new(),
                    shape,
                    offsets,
                    total,
                ]
            },
        ],
        work: cost::write,
        stages: &[],
    }];
}

impl<P: Placeable> Ports<P> {
    const REALIZE: &'static [PortDecl] = &[PortDecl::of("instances", P::REFERENCES)];
    const REALIZE_OUT: &'static [PortDecl] =
        &[PortDecl::new::<P>("shapes").grouped().follows(&[0])];
    const REALIZE_GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: P::REALIZE_WGSL,
        outputs: &[
            // As long as all references together, which the total says without reading
            // their rows.
            GpuOutput {
                entry: "realize_shapes",
                len: |inputs| inputs.total(0).elements as usize,
                words: None,
            },
            GpuOutput {
                entry: "realize_offsets",
                len: |inputs| inputs.references(0) + 1,
                words: None,
            },
        ],
        requires: DeviceCaps::NONE,
        // The total of the references.
        reads: &[3],
        accepts: None,
        examples: &[
            || {
                let (rows, _, shape, offsets, total) = references_example::<P>(0);
                vec![rows, shape, offsets, total]
            },
            || {
                let (_, _, shape, offsets, _) = references_example::<P>(0);
                vec![
                    Vec::new(),
                    shape,
                    offsets,
                    ReferenceTotal::default().words(),
                ]
            },
            // A block of rows for each of three points, as Reference on
            // Points makes them: the row of an element is found by dividing.
            || {
                let examples = P::examples();
                let (shape, offsets) = &examples[0];
                let block = example_rows(shape.len(), offsets);
                let elements: u32 = group_ranges(shape.len(), offsets)
                    .iter()
                    .map(|range| range.len() as u32)
                    .sum();
                let rows: Vec<ReferenceRow> = (0..3u32)
                    .flat_map(|point| {
                        block.iter().map(move |row| ReferenceRow {
                            first: point * elements + row.first,
                            transform: Similarity {
                                offset: Vec3::new(point as f32 * 2.0, 0.0, 0.0),
                                ..row.transform
                            },
                            ..*row
                        })
                    })
                    .collect();
                let total = ReferenceTotal::repeated(
                    3,
                    ReferenceTotal::single(block.len() as u32, elements),
                    block.len() as u32,
                );
                vec![words(&rows), words(shape), offsets.clone(), total.words()]
            },
            || {
                let (rows, shape, offsets, total) = many_references_example::<P>(4, 3);
                vec![rows, shape, offsets, total]
            },
            || {
                let (rows, shape, offsets, total) =
                    in_outer_places(5, many_references_example::<P>(4, 3));
                vec![rows, shape, offsets, total]
            },
        ],
        work: cost::place,
        stages: &[],
    }];
}

/// Makes `S` something which can be placed: by [`REFERENCE`] and
/// [`TRANSFORM`], given itself or references to it.
pub fn register_shape<S: Shape>(registry: &mut NodeRegistry) {
    let variants = [
        (
            &REFERENCE,
            S::NAME,
            Ports::<S>::REFERENCE,
            Ports::<S>::REFERENCE_OUT,
            reference as fn(&Inputs<'_>, &mut Outputs),
            reference_bounds as BoundsRule,
            Ports::<S>::REFERENCE_GPU,
            2,
        ),
        (
            &REFERENCE,
            S::REFERENCES.name,
            Ports::<S>::REFERENCES_TO_REFERENCES,
            Ports::<S>::REFERENCE_OUT,
            match registry.has_places() {
                true => references_to_references::<true>,
                false => references_to_references::<false>,
            },
            reference_bounds,
            match registry.has_places() {
                true => Ports::<S>::REFERENCES_IN_PLACES_GPU,
                false => Ports::<S>::REFERENCES_TO_REFERENCES_GPU,
            },
            4,
        ),
        (
            &TRANSFORM,
            S::NAME,
            Ports::<S>::TRANSFORM,
            Ports::<S>::TRANSFORM_OUT,
            transform,
            transform_bounds,
            Ports::<S>::TRANSFORM_GPU,
            1,
        ),
        (
            &TRANSFORM,
            S::REFERENCES.name,
            Ports::<S>::TRANSFORM_REFERENCES,
            Ports::<S>::TRANSFORM_REFERENCES_OUT,
            transform_references,
            transform_bounds,
            Ports::<S>::TRANSFORM_REFERENCES_GPU,
            3,
        ),
    ];
    for (generic, ty, inputs, outputs, cpu, bounds, gpu, version) in variants {
        let node = variant_with(generic, ty, registry.has_places(), |id| NodeDef {
            id,
            inputs,
            outputs,
            version,
            cpu,
            bounds: Some(bounds),
            gpu,
        });
        registry.register_variant(generic, node);
    }
    // References are drawn like the shape, each where it is.
    if let Some(drawable) = registry.drawable(&S::INFO).copied() {
        registry.register_drawable(Drawable {
            ty: S::REFERENCES,
            ..drawable
        });
    }
}

/// Makes `P` something which can be placed, and its references something
/// which can be copied back into it.
pub fn register_placeable<P: Placeable>(registry: &mut NodeRegistry) {
    register_shape::<P>(registry);
    let node = variant(&REALIZE, P::REFERENCES.name, |id| NodeDef {
        id,
        inputs: Ports::<P>::REALIZE,
        outputs: Ports::<P>::REALIZE_OUT,
        version: 4,
        cpu: realize::<P>,
        bounds: Some(bounds::as_given),
        gpu: Ports::<P>::REALIZE_GPU,
    });
    registry.register_variant(&REALIZE, node);
}

pub fn register(registry: &mut NodeRegistry) {
    register_placeable::<CurveSegment>(registry);
    register_placeable::<TubePatch>(registry);
    register_placeable::<SweptPatch>(registry);
    register_shape::<Circle>(registry);
    registry.add_conversion(&REALIZE);
    // Links do it on their own.
    registry.hide(REALIZE.id);
}

/// What people see of the references to every shape.
#[cfg(feature = "meta")]
pub fn describe(meta: &mut crate::meta::MetaRegistry) {
    use crate::Described;
    fn of<S: Shape + Described>(meta: &mut crate::meta::MetaRegistry) {
        meta.add_type(crate::meta::TypeMeta {
            name: S::REFERENCES.name,
            label: S::REFERENCES_LABEL,
            kind: S::META.kind,
            note: "",
            many: false,
            doc: "References to a shape put somewhere, which refer to the shape instead of \
                  copying it: a table of where each one goes. They are drawn as they \
                  are, and copied only where something needs the shapes themselves.",
        });
    }
    of::<CurveSegment>(meta);
    of::<TubePatch>(meta);
    of::<SweptPatch>(meta);
    of::<Circle>(meta);
    of::<crate::nurbs_surface::NurbsPatch>(meta);
    {
        use crate::primitive::dim3::*;
        of::<Sphere>(meta);
        of::<Torus>(meta);
        of::<Cylinder>(meta);
        of::<Cone>(meta);
        of::<Disk>(meta);
        of::<Plane>(meta);
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{engine::Engine, program::ProgramBuilder};

    use super::*;
    use crate::curve::{NURBS, SAMPLE_CURVE, TO_CURVE, nurbs::clamped_uniform_knots};

    const BENT: [[f32; 4]; 5] = [
        [0., 0., 0., 1.],
        [1., 2., 0., 2.],
        [2., 0., 1., 1.],
        [3., 2., 0., 0.5],
        [4., 0., -1., 1.],
    ];

    fn bent() -> Vec<CurveSegment> {
        let points: Vec<_> = BENT
            .map(|p| crate::curve::ControlPoint::from(p).homogeneous())
            .into();
        crate::curve::nurbs::extract_segments(&points, &clamped_uniform_knots(points.len()))
    }

    fn pose() -> Pose {
        example_poses(3)[2]
    }

    fn registry() -> NodeRegistry {
        let mut registry = NodeRegistry::new();
        crate::register(&mut registry);
        registry
    }

    /// A placed curve is the curve turned, scaled and moved, poses and
    /// lengths included.
    #[test]
    fn a_placed_curve_is_the_same_curve_somewhere_else() {
        let place = Placement::onto(&pose(), 2.5);
        for segment in bent() {
            let placed = Placeable::placed(&segment, &place);
            assert!((placed.length() - segment.length() * 2.5).abs() < 1e-4);
            for step in 0..=8 {
                let u = step as f32 / 8.0;
                let (before, after) = (segment.pose(u), placed.pose(u));
                assert!(
                    after.position.distance(place.point(before.position)) < 1e-4,
                    "{u}"
                );
                assert!(
                    after.tangent.distance(place.rotation * before.tangent) < 1e-4,
                    "{u}"
                );
                assert!(
                    after.normal.distance(place.rotation * before.normal) < 1e-3,
                    "{u}"
                );
            }
        }
    }

    /// Every reference to a variation is somewhere between the smallest and the
    /// largest size, stands as upright as before, and they are all
    /// different. The first references do not change when more come.
    #[test]
    fn references_vary_within_what_is_asked_for() {
        let varied = Variation {
            scale: 0.25,
            turn: 60.0,
            seed: 3,
        };
        let placed = Similarity::new(Quat::from_rotation_y(0.4), 2.0, Vec3::ONE);
        let references: Vec<_> = (0..200)
            .map(|index| varied.stored(placed, Align::Upright, index))
            .collect();
        let mut turns: Vec<f32> = Vec::new();
        for reference in &references {
            assert!(
                (1.5..=2.0).contains(&reference.scale),
                "{}",
                reference.scale
            );
            assert_eq!(reference.offset, placed.offset);
            assert!((reference.rotation() * Vec3::Y).distance(Vec3::Y) < 1e-5);
            let heading = placed.rotation().inverse() * reference.rotation() * Vec3::X;
            turns.push((-heading.z).atan2(heading.x).to_degrees());
        }
        let (least, most) = turns
            .iter()
            .fold((0.0f32, 0.0f32), |(a, b), t| (a.min(*t), b.max(*t)));
        assert!(least >= -60.01 && most <= 60.01, "{least} {most}");
        assert!(least < -50.0 && most > 50.0, "both ways: {least} {most}");
        turns.sort_by(f32::total_cmp);
        turns.dedup();
        assert!(turns.len() > 190, "{} different turns", turns.len());

        let other = Variation { seed: 4, ..varied };
        assert_ne!(other.stored(placed, Align::Upright, 0), references[0]);
        let still = Variation {
            scale: 0.0,
            turn: 0.0,
            ..varied
        };
        assert_eq!(still.stored(placed, Align::Upright, 7), placed);
    }

    /// The rotation of a pose takes x, y and z to its normal, binormal and
    /// tangent, whichever way it is turned.
    #[test]
    fn references_can_stand_upright_or_keep_their_turn() {
        let pose = |tangent: Vec3| {
            let tangent = tangent.normalize();
            // Any normal across the tangent: upright ignores it.
            let normal = tangent.any_orthonormal_vector();
            Pose {
                position: Vec3::new(1.0, 2.0, 3.0),
                tangent,
                normal,
                binormal: tangent.cross(normal),
            }
        };
        let turned = |pose: &Pose, align: Align, axis: Vec3| {
            let similarity = aligned(pose, 1.0, align);
            similarity.point(axis) - similarity.point(Vec3::ZERO)
        };

        // Along x upright is not turned at all, like only moved.
        let along_x = pose(Vec3::X);
        for align in [Align::Upright, Align::Position] {
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                assert!(turned(&along_x, align, axis).distance(axis) < 1e-5);
            }
            assert!(
                aligned(&along_x, 1.0, align)
                    .point(Vec3::ZERO)
                    .distance(Vec3::new(1.0, 2.0, 3.0))
                    < 1e-5
            );
        }
        // Climbing diagonally: x where it heads seen from above, y up.
        let climbing = pose(Vec3::new(1.0, 0.7, 1.0));
        let heading = Vec3::new(1.0, 0.0, 1.0).normalize();
        assert!(turned(&climbing, Align::Upright, Vec3::X).distance(heading) < 1e-5);
        assert!(turned(&climbing, Align::Upright, Vec3::Y).distance(Vec3::Y) < 1e-5);
        // Straight up there is no heading, and it stays as it is.
        let up = pose(Vec3::Y);
        assert!(turned(&up, Align::Upright, Vec3::Y).distance(Vec3::Y) < 1e-5);
        // The pose itself turns z onto the tangent.
        assert!(
            turned(&climbing, Align::Pose, Vec3::Z).distance(Vec3::new(1.0, 0.7, 1.0).normalize())
                < 1e-5
        );
    }

    #[test]
    fn a_pose_puts_x_along_the_normal_and_z_along_the_tangent() {
        for pose in example_poses(8) {
            let place = Placement::of(&onto_pose(&pose, 1.0));
            assert!(place.point(Vec3::X).distance(pose.position + pose.normal) < 1e-5);
            assert!(place.point(Vec3::Y).distance(pose.position + pose.binormal) < 1e-5);
            assert!(place.point(Vec3::Z).distance(pose.position + pose.tangent) < 1e-5);
        }
        let turned = quat_from_degrees(Vec3::new(0.0, 0.0, 90.0));
        assert!((turned * Vec3::X).distance(Vec3::Y) < 1e-6);
    }

    #[test]
    fn tubes_keep_their_radius_relative_to_their_size() {
        use crate::surface::Surface;
        let (tubes, _) = swept_example(&[6], &[Circle::new(0.25)]);
        let place = Placement::onto(&pose(), 2.0);
        for tube in &tubes {
            let placed = tube.placed(&place);
            for (u, v) in [(0.0, 0.0), (0.5, 0.3), (1.0, 0.75)] {
                let (before, normal) = tube.point(u, v);
                let (after, placed_normal) = placed.point(u, v);
                assert!(after.distance(place.point(before)) < 1e-3, "{u} {v}");
                assert!(
                    placed_normal.distance(place.rotation * normal) < 1e-3,
                    "{u} {v}"
                );
            }
        }
    }

    /// Curves along a curve: a reference to every group of the shape per
    /// pose, which refer to the shape instead of copying it. Realized,
    /// they are the references.
    #[test]
    fn every_point_gets_every_group_of_the_shape() {
        let registry = registry();
        let mut b = ProgramBuilder::new("instances");
        let spine = b.constant(&BENT.map(crate::curve::ControlPoint::from));
        let knots = b.constant::<f32>(&[]);
        let spine = b.node(&NURBS, &[spine, knots]).unwrap()[0];
        let count = b.constant(&[4u32]);
        let spacing = b.constant(&[0.0f32]);
        let t = b.constant::<f32>(&[]);
        let poses = b.node(&SAMPLE_CURVE, &[spine, count, spacing, t]).unwrap()[0];
        let (shape, shape_offsets) = crate::curve::example_curves(&[5, 6]);
        let shape_slot = b.param_grouped("shape", CurveSegment::INFO, &[]);
        let scale = b.constant(&[0.5f32]);
        let placed =
            crate::with_defaults(&mut b, &registry, &REFERENCE, &[poses, shape_slot, scale])
                .unwrap()[0];
        assert_eq!(b.slot(placed).prototype.unwrap().elements, shape_slot);
        let references = b.generic(&registry, &REALIZE, &[placed]).unwrap()[0];
        b.output("instances", placed);
        b.output("references", references);
        b.output("frames", poses);

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.set_param(&mut instance, "shape", &shape).unwrap();
        engine
            .set_param_words(&mut instance, "shape#groups", &shape_offsets)
            .unwrap();
        engine.evaluate([&mut instance]);

        let rows = engine
            .read::<ReferenceRow>(&instance, "instances")
            .unwrap()
            .to_vec();
        assert_eq!(rows.len(), 4 * 2);
        assert_eq!(
            engine.groups(&instance, "instances"),
            Some(&[0, 2, 4, 6, 8][..])
        );
        let (elements, _) = engine.prototype_keys(&instance, "instances").unwrap();
        assert_eq!(
            engine
                .read::<CurveSegment>(&instance, "references")
                .unwrap()
                .len(),
            4 * shape.len()
        );
        assert!(engine.output_key(&instance, "frames").is_some());
        // The shape is referred to, stored once.
        assert_eq!(
            engine.fetch_key::<CurveSegment>(elements).unwrap(),
            &shape[..]
        );

        let poses = engine.read::<Pose>(&instance, "frames").unwrap().to_vec();
        let references = engine
            .read::<CurveSegment>(&instance, "references")
            .unwrap();
        let groups = engine.groups(&instance, "references").unwrap();
        let per = shape.len() as u32;
        let first = shape_offsets[1];
        assert_eq!(
            groups,
            [
                0,
                first,
                per,
                per + first,
                2 * per,
                2 * per + first,
                3 * per,
                3 * per + first,
                4 * per
            ]
        );
        let place = Placement::onto(&poses[2], 0.5);
        for (segment, reference) in shape.iter().zip(&references[2 * shape.len()..]) {
            let expected = Placeable::placed(segment, &place);
            for u in [0.0, 0.5, 1.0] {
                assert!(reference.evaluate(u).0.distance(expected.evaluate(u).0) < 1e-4);
            }
        }
    }

    /// Transforms of references come on top of where they are, and the
    /// shape stays where it was referred to.
    #[test]
    fn transforms_add_up() {
        let registry = registry();
        let mut b = ProgramBuilder::new("transforms");
        let circles = b.constant(&[Circle::new(1.0)]);
        let translate = b.constant(&[Vec3::new(1.0, 0.0, 0.0)]);
        let rotate = b.constant(&[Vec3::new(0.0, 0.0, 90.0)]);
        let scale = b.constant(&[2.0f32]);
        let once = b
            .generic(&registry, &TRANSFORM, &[circles, translate, rotate, scale])
            .unwrap()[0];
        let twice = b
            .generic(&registry, &TRANSFORM, &[once, translate, rotate, scale])
            .unwrap()[0];
        assert_eq!(b.slot(twice).prototype, b.slot(once).prototype);
        b.output("twice", twice);
        // Circles can not be copied anywhere, they have no place of their own.
        // But the curves of them can.
        assert!(b.generic(&registry, &REALIZE, &[twice]).is_err());
        let (conversion, to) = registry.conversion(&Circle::REFERENCES, |_| true).unwrap();
        assert_eq!((conversion.id, to), (TO_CURVE.id, CurveSegment::INFO));
        let (conversion, to) = registry
            .conversion(&TubePatch::REFERENCES, |_| true)
            .unwrap();
        assert_eq!((conversion.id, to), (REALIZE.id, TubePatch::INFO));

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        let row = engine.read::<ReferenceRow>(&instance, "twice").unwrap()[0];
        let point = row.transform.point(Vec3::X);
        assert!((row.transform.scale - 4.0).abs() < 1e-6);
        let expected = Similarity::new(quat_from_degrees(Vec3::new(0.0, 0.0, 90.0)), 2.0, Vec3::X);
        let expected = expected.then(&expected);
        assert!(point.distance(expected.point(Vec3::X)) < 1e-5);
    }
}

#[cfg(test)]
mod choice_tests {
    use super::*;

    #[test]
    fn an_alignment_is_the_choice_of_its_number() {
        for (align, name) in [
            (Align::Pose, "pose"),
            (Align::Upright, "upright"),
            (Align::Position, "position"),
        ] {
            assert_eq!(Align::CHOICES[align as usize], name);
            assert_eq!(Align::from_choice(align as usize), align);
        }
    }
}
