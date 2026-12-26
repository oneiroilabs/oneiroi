//! Free-form surfaces: rational bicubic patches, and the nodes which make
//! them out of curves, Revolve and Loft. Arc makes the exact circular
//! curves they are often made of.

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3, Vec4, Vec4Swizzles};
use oneiroi_core::{
    cost,
    node::{DeviceCaps, GpuKernel, GpuOutput, Inputs, NodeRegistry, Outputs, PortDecl},
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar, TypeInfo},
    wgsl, wgsl_words,
};

use crate::{
    bounds,
    curve::{nurbs::CurveSegment, shapes::beziers_to_curve},
    reference::{Placeable, Placement, Shape, register_placeable},
    surface::{Surface, register_surface},
};

/// One patch of a NURBS surface: a rational bicubic Bézier patch, the 16
/// homogeneous control points of it (`xyz` times the weight, and the
/// weight). Every span of a NURBS surface is one, so a surface is a slice
/// of them like any other.
///
/// It is exact for what NURBS are exact for: planes, cylinders, cones,
/// spheres and tori, and whatever a curve turned around an axis sweeps
/// out. Turning, scaling and moving it is done to its control points and
/// stays exact, and it lies inside of their hull.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct NurbsPatch {
    /// `points[i][j]`, the `i`th along `u` and the `j`th across `v`.
    points: [[[f32; 4]; 4]; 4],
    /// Where along and across the whole surface the patch is, for its
    /// texture coordinates: `u` maps to `along`, `v` to `across`.
    along: [f32; 2],
    across: [f32; 2],
}

impl DataType for NurbsPatch {
    const NAME: &'static str = "nurbs_patch";
    const WGSL: &'static str = "NurbsPatch";
    /// A surface is all of its patches.
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("u0", FieldType::Mat4),
        Field::new("u1", FieldType::Mat4),
        Field::new("u2", FieldType::Mat4),
        Field::new("u3", FieldType::Mat4),
        Field::new("along", FieldType::Vec2),
        Field::new("across", FieldType::Vec2),
    ]);
}

describe_type! {
    /// A piece of a free-form surface, like what Revolve and Loft make: a
    /// rational bicubic patch, exact for circles, cones and spheres too.
    NurbsPatch { label: "NURBS surface", kind: Surface }
}

/// The cubic Bernstein polynomials at `t`.
fn bernstein(t: f32) -> Vec4 {
    let s = 1.0 - t;
    Vec4::new(s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t)
}

/// Their derivatives at `t`.
fn bernstein_derivative(t: f32) -> Vec4 {
    let s = 1.0 - t;
    Vec4::new(
        -3.0 * s * s,
        3.0 * s * (s - 2.0 * t),
        3.0 * t * (2.0 * s - t),
        3.0 * t * t,
    )
}

/// What every point at one `u` of a [`NurbsPatch`] shares: the curve across
/// the patch there, as its four homogeneous control points, and how they
/// move along `u`.
#[derive(Debug, Clone, Copy)]
pub struct NurbsRow {
    points: [Vec4; 4],
    derivatives: [Vec4; 4],
}

impl NurbsPatch {
    /// A patch of control points `points[i][j]`, `i` along and `j` across.
    pub fn new(points: [[Vec4; 4]; 4], along: [f32; 2], across: [f32; 2]) -> Self {
        Self {
            points: points.map(|row| row.map(|point| point.to_array())),
            along,
            across,
        }
    }

    /// Control point `i` along and `j` across.
    pub fn control_point(&self, i: usize, j: usize) -> Vec4 {
        Vec4::from_array(self.points[i][j])
    }

    /// Where it is, its tangents along `u` and `v`, at `row` and `v`.
    fn derivatives(row: &NurbsRow, v: f32) -> (Vec3, Vec3, Vec3) {
        let (b, db) = (bernstein(v), bernstein_derivative(v));
        let combine = |points: &[Vec4; 4], w: Vec4| {
            points[0] * w.x + points[1] * w.y + points[2] * w.z + points[3] * w.w
        };
        let point = combine(&row.points, b);
        let along = combine(&row.derivatives, b);
        let across = combine(&row.points, db);
        let position = point.xyz() / point.w;
        let tangent = |derivative: Vec4| (derivative.xyz() - position * derivative.w) / point.w;
        (position, tangent(along), tangent(across))
    }

    /// The unit normal from both tangents. Where one of them vanishes, at a
    /// pole or where an edge shrinks to a point, it is the one of a point
    /// just inside of the patch instead, which tends to the same there.
    fn normal(&self, u: f32, v: f32, along: Vec3, across: Vec3) -> Vec3 {
        if !degenerate(along, across) {
            return across.cross(along).normalize();
        }
        const INSIDE: f32 = 1e-3;
        let inwards = |t: f32| if t < 0.5 { t + INSIDE } else { t - INSIDE };
        let (u, v) = (inwards(u), inwards(v));
        let (_, along, across) = Self::derivatives(&self.row(u), v);
        across.cross(along).normalize_or_zero()
    }

    /// The same patch with its control points turned, scaled and moved.
    pub fn placed(&self, place: &Placement) -> Self {
        Self {
            points: self.points.map(|row| {
                row.map(|point| {
                    let point = Vec4::from_array(point);
                    (place.rotation * point.xyz() * place.scale + place.offset * point.w)
                        .extend(point.w)
                        .to_array()
                })
            }),
            ..*self
        }
    }
}

/// Whether the tangents `along` and `across` span no plane: one of them
/// vanishes, at a pole or where an edge shrinks to a point, or they are
/// parallel. What is left of one which vanishes is rounding, so it is
/// measured against the other.
fn degenerate(along: Vec3, across: Vec3) -> bool {
    let (a, b) = (along.length(), across.length());
    a.min(b) <= 1e-5 * a.max(b)
        || across.cross(along).length() <= 1e-6 * a * b
        || !(a * b).is_finite()
}

impl Surface for NurbsPatch {
    type Row = NurbsRow;

    fn row(&self, u: f32) -> NurbsRow {
        let (b, db) = (bernstein(u), bernstein_derivative(u));
        let column = |j: usize, w: Vec4| {
            self.control_point(0, j) * w.x
                + self.control_point(1, j) * w.y
                + self.control_point(2, j) * w.z
                + self.control_point(3, j) * w.w
        };
        NurbsRow {
            points: [0, 1, 2, 3].map(|j| column(j, b)),
            derivatives: [0, 1, 2, 3].map(|j| column(j, db)),
        }
    }

    fn at(&self, row: &NurbsRow, u: f32, v: f32) -> (Vec3, Vec3) {
        let (position, along, across) = Self::derivatives(row, v);
        (position, self.normal(u, v, along, across))
    }

    /// Around its control points, which hold all of it where no weight is
    /// negative.
    fn extent(&self) -> (Vec3, Vec3) {
        let points = self
            .points
            .iter()
            .flatten()
            .map(|point| Vec4::from_array(*point));
        points.fold((Vec3::MAX, Vec3::MIN), |(min, max), point| {
            let point = point.xyz() / point.w;
            (min.min(point), max.max(point))
        })
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(lerp(self.across, v), lerp(self.along, u))
    }

    const WGSL: &'static str = include_str!("nurbs_surface.wgsl");
}

fn lerp(range: [f32; 2], t: f32) -> f32 {
    range[0] + (range[1] - range[0]) * t
}

impl Shape for NurbsPatch {
    const REFERENCES: TypeInfo =
        TypeInfo::references("instances<nurbs_patch>", &<NurbsPatch as DataType>::INFO);
    const REFERENCES_LABEL: &'static str = "NURBS surface references";

    fn examples() -> Vec<(Vec<Self>, Vec<u32>)> {
        let (curves, offsets) = crate::curve::example_curves(&[4, 5]);
        let mut patches = Vec::new();
        let mut patch_offsets = vec![0];
        for curve in offsets.windows(2) {
            patches.extend(revolve(
                &curves[curve[0] as usize..curve[1] as usize],
                Vec3::Y,
                250.0,
            ));
            patch_offsets.push(patches.len() as u32);
        }
        vec![(patches, patch_offsets)]
    }
}

impl Placeable for NurbsPatch {
    fn placed(&self, place: &Placement) -> Self {
        NurbsPatch::placed(self, place)
    }

    const REALIZE_WGSL: &'static str = crate::reference::realize_wgsl!(
        without_curves "
alias Shape = NurbsPatch;

fn nurbs_placed(points: mat4x4<f32>, place: Placement) -> mat4x4<f32> {
    var placed = points;
    for (var j = 0; j < 4; j++) {
        let point = points[j];
        placed[j] = vec4<f32>(place.rotation * point.xyz * place.scale + place.offset * point.w, point.w);
    }
    return placed;
}

fn placed(value: Shape, place: Placement) -> Shape {
    var placed = value;
    placed.u0 = nurbs_placed(value.u0, place);
    placed.u1 = nurbs_placed(value.u1, place);
    placed.u2 = nurbs_placed(value.u2, place);
    placed.u3 = nurbs_placed(value.u3, place);
    return placed;
}
"
    );
}

/// A quadratic rational arc, the exact one, raised to the cubic it is the
/// same as: its homogeneous control points.
fn cubic(quadratic: [Vec4; 3]) -> [Vec4; 4] {
    [
        quadratic[0],
        (quadratic[0] + quadratic[1] * 2.0) / 3.0,
        (quadratic[1] * 2.0 + quadratic[2]) / 3.0,
        quadratic[2],
    ]
}

/// How many arcs of at most a quarter turn `degrees` is cut into. Each is
/// exact. Past a half turn an arc is no rational quadratic with positive
/// weights.
fn quarter_turns(degrees: f32) -> usize {
    ((degrees.abs() / 90.0).ceil() as usize).max(1)
}

/// The exact arc around `axis` through `point`, from `from` to `to` turns
/// (in radians, right-handed about `axis`): homogeneous control points of
/// a cubic, times `weight`. A point on the axis stays where it is.
pub(crate) fn arc_around(point: Vec3, axis: Vec3, from: f32, to: f32, weight: f32) -> [Vec4; 4] {
    let height = axis * point.dot(axis);
    let radial = point - height;
    let radius = radial.length();
    let half = (to - from) * 0.5;
    let middle = half.cos();
    let (e1, e2) = match radial.try_normalize() {
        Some(e1) => (e1, axis.cross(e1)),
        None => (Vec3::ZERO, Vec3::ZERO),
    };
    let at =
        |angle: f32, reach: f32| height + (e1 * angle.cos() + e2 * angle.sin()) * radius * reach;
    cubic([
        at(from, 1.0).extend(1.0) * weight,
        (at(from + half, 1.0 / middle) * middle).extend(middle) * weight,
        at(to, 1.0).extend(1.0) * weight,
    ])
}

/// The patches `curve` sweeps out turned `degrees` around `axis` through
/// the origin: one per segment and piece of at most a quarter turn, `u`
/// along the curve and `v` around. They face away from the axis where
/// the curve runs along the axis, turning right-handed about it.
pub fn revolve(curve: &[CurveSegment], axis: Vec3, degrees: f32) -> Vec<NurbsPatch> {
    let Some(axis) = axis.try_normalize() else {
        return Vec::new();
    };
    let turns = quarter_turns(degrees);
    curve
        .iter()
        .flat_map(|segment| {
            (0..turns).map(move |turn| revolved(segment, axis, degrees, turns, turn))
        })
        .collect()
}

/// Piece `turn` of `turns` of `segment` turned `degrees` around the unit
/// `axis`. The same as `revolve_patch` on the GPU.
fn revolved(
    segment: &CurveSegment,
    axis: Vec3,
    degrees: f32,
    turns: usize,
    turn: usize,
) -> NurbsPatch {
    let step = degrees.to_radians() / turns as f32;
    let (from, to) = (step * turn as f32, step * (turn + 1) as f32);
    let points = segment
        .bezier()
        .map(|point| arc_around(point.xyz() / point.w, axis, from, to, point.w));
    let end = segment.cumulative_length();
    let around = [turn as f32 / turns as f32, (turn + 1) as f32 / turns as f32];
    NurbsPatch::new(points, [end - segment.length(), end], around)
}

/// The two halves of a cubic Bézier piece, cut at `t`.
fn split(bezier: [Vec4; 4], t: f32) -> ([Vec4; 4], [Vec4; 4]) {
    let [p0, p1, p2, p3] = bezier;
    let (a, b, c) = (p0.lerp(p1, t), p1.lerp(p2, t), p2.lerp(p3, t));
    let (d, e) = (a.lerp(b, t), b.lerp(c, t));
    let f = d.lerp(e, t);
    ([p0, a, d, f], [f, e, c, p3])
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Loft cuts its curves into at most this many pieces, so that they all
/// have as many: a few curves of awkward numbers of segments could else
/// ask for far too many.
pub const MAX_LOFT_PIECES: usize = 1024;

/// How [`loft`] gets from one curve to the next, the `shape` input as a
/// choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoftMode {
    /// Straight, a ruled surface: every curve meets the next at an edge.
    Ruled = 0,
    /// Smoothly through every curve, heading from the one before to the
    /// one after.
    Smooth = 1,
}

impl LoftMode {
    pub(crate) const WGSL: &str = wgsl_words!(LoftMode { Ruled, Smooth });

    pub const CHOICES: &[&str] = &["ruled", "smooth"];

    /// The mode of choice `index`, see [`Inputs::choice`](oneiroi_core::node::Inputs::choice).
    pub fn from_choice(index: usize) -> Self {
        match index {
            1 => Self::Smooth,
            _ => Self::Ruled,
        }
    }
}

/// The surface through `curves`, from the first to the last, `u` from
/// curve to curve and `v` along them. Curves of different numbers of
/// segments are cut into as many pieces, as many as the least common
/// multiple of them, which changes nothing about their shape. Empty if
/// that is more than [`MAX_LOFT_PIECES`].
pub fn loft(curves: &[&[CurveSegment]], how: LoftMode) -> Vec<NurbsPatch> {
    let columns = loft_columns(curves.iter().map(|curve| curve.len()));
    (0..columns * curves.len().saturating_sub(1))
        .map(|index| lofted_patch(curves, how, columns, index))
        .collect()
}

/// How many pieces every curve of a loft is cut into, for curves of as
/// many segments: the least common multiple of them. `0` where there is
/// no loft, with fewer than two curves, an empty one, or too many pieces.
fn loft_columns(segments: impl ExactSizeIterator<Item = usize>) -> usize {
    if segments.len() < 2 {
        return 0;
    }
    let mut common = 1;
    for count in segments {
        if count == 0 {
            return 0;
        }
        common = common / gcd(common, count) * count;
        if common > MAX_LOFT_PIECES {
            return 0;
        }
    }
    common
}

/// Column `column` of `columns` of `curve`, cut evenly out of its segments.
fn loft_column(curve: &[CurveSegment], columns: usize, column: usize) -> [Vec4; 4] {
    let count = columns / curve.len();
    let (segment, part) = (column / count, column % count);
    let mut rest = curve[segment].bezier();
    for done in 0..part {
        rest = split(rest, 1.0 / (count - done) as f32).1;
    }
    match part + 1 < count {
        true => split(rest, 1.0 / (count - part) as f32).0,
        false => rest,
    }
}

/// Patch `index` of a loft through `curves`, `columns` across: the same as
/// `loft_patch` on the GPU.
fn lofted_patch(
    curves: &[&[CurveSegment]],
    how: LoftMode,
    columns: usize,
    index: usize,
) -> NurbsPatch {
    let (k, column) = (index / columns, index % columns);
    let last = curves.len() - 1;
    let at = |k: usize| loft_column(curves[k], columns, column);
    let (a, b) = (at(k), at(k + 1));
    let control: [[Vec4; 4]; 4] = match how {
        LoftMode::Smooth => {
            // How every control point heads at a curve: from the one before
            // to the one after, or to and from the neighbour at the ends.
            let before = if k == 0 { a } else { at(k - 1) };
            let after = if k + 1 == last { b } else { at(k + 2) };
            let (from_a, from_b) = (
                if k == 0 { 1.0 } else { 0.5 },
                if k + 1 == last { 1.0 } else { 0.5 },
            );
            [0, 1, 2, 3].map(|j| {
                let heading_a = if k == 0 {
                    b[j] - a[j]
                } else {
                    (b[j] - before[j]) * from_a
                };
                let heading_b = if k + 1 == last {
                    b[j] - a[j]
                } else {
                    (after[j] - a[j]) * from_b
                };
                [a[j], a[j] + heading_a / 3.0, b[j] - heading_b / 3.0, b[j]]
            })
        }
        _ => [0, 1, 2, 3].map(|j| {
            [
                a[j],
                a[j].lerp(b[j], 1.0 / 3.0),
                a[j].lerp(b[j], 2.0 / 3.0),
                b[j],
            ]
        }),
    };
    let points = [0, 1, 2, 3].map(|i| [0, 1, 2, 3].map(|j| control[j][i]));
    // Along: from curve to curve. Across: where the column is along the
    // first curve.
    let along = [k as f32 / last as f32, (k + 1) as f32 / last as f32];
    let first = curves[0];
    let count = columns / first.len();
    let segment = &first[column / count];
    let start = segment.cumulative_length() - segment.length();
    let part = (column % count) as f32;
    let across = [part, part + 1.0].map(|part| start + segment.length() * part / count as f32);
    NurbsPatch::new(points, along, across)
}

/// The exact arc of `radius` around the origin in the plane of `x` and
/// `y`, from `start` to `end` degrees, counter-clockwise from `x`.
pub fn arc(radius: f32, start: f32, end: f32) -> Vec<CurveSegment> {
    if radius <= 0.0 || start == end {
        return Vec::new();
    }
    let turns = quarter_turns(end - start);
    let step = (end - start).to_radians() / turns as f32;
    let start = start.to_radians();
    let beziers: Vec<_> = (0..turns)
        .map(|turn| {
            let from = start + step * turn as f32;
            arc_around(Vec3::X * radius, Vec3::Z, from, from + step, 1.0)
        })
        .collect();
    beziers_to_curve(&beziers)
}

node! {
    /// An arc of a circle, exact: a piece of a circle around the origin in
    /// the plane of `x` and `y`, counter-clockwise from `start` to `end`.
    /// Half a circle turned around `y` makes a sphere.
    pub static ARC = "curve.arc" {
        label: "Arc",
        category: "Curve",
        version: 1,
        inputs {
            /// How far it is from the middle.
            port PortDecl::new::<f32>("radius").with_default(&[1.0f32]).one() => Size;
            /// Where it starts, in degrees from `x` towards `y`.
            port PortDecl::new::<f32>("start").with_default(&[-90.0f32]).one() => Angle;
            /// Where it ends, in degrees. More than a whole turn from the
            /// start goes around again.
            port PortDecl::new::<f32>("end").with_default(&[90.0f32]).one() => Angle;
        }
        outputs {
            /// The arc.
            port PortDecl::new::<CurveSegment>("curve").one();
        }
        cpu: arc_node,
        bounds: |known| {
            let [radius, start, end] = [0, 1, 2].map(|index| known.value(index, 0.0));
            Some(arc_bounds(radius?, start?, end?))
        },
        gpu: &[],
    }
}

/// The box around the [`arc`]: its ends, and where it is the furthest out along
/// an axis, if it gets there.
fn arc_bounds(radius: f32, start: f32, end: f32) -> Bounds {
    let (from, to) = (start.min(end), start.max(end));
    // A whole turn passes all four axes, and more of them say no more.
    let first = (from / 90.0).ceil();
    let axes = (0..4)
        .map(|step| (first + step as f32) * 90.0)
        .take_while(|degrees| *degrees <= to);
    let at = |degrees: f32| {
        let (y, x) = degrees.to_radians().sin_cos();
        Vec3::new(x, y, 0.0) * radius
    };
    Bounds::around([from, to].into_iter().chain(axes).map(at))
}

fn arc_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    outputs.set(0, &arc(inputs.value(0), inputs.value(1), inputs.value(2)));
}

node! {
    /// The surface a curve sweeps out when it is turned around an axis, like
    /// on a lathe: columns, vases, balusters, wheels. It is exact, a sphere
    /// made of half a circle is a sphere.
    ///
    /// The axis goes through the origin. Draw the profile in the plane of
    /// the axis, on one side of it.
    pub static REVOLVE = "surface.revolve" {
        label: "Revolve",
        category: "Surface",
        version: 1,
        inputs {
            /// The curves to turn, each makes a surface of its own.
            port PortDecl::new::<CurveSegment>("profile").required().grouped();
            /// The direction of the axis they turn around.
            port PortDecl::new::<Vec3>("axis").with_default(&[Vec3::Y]).one();
            /// How far they turn, in degrees: 360 all the way around.
            port PortDecl::new::<f32>("angle").with_default(&[360.0f32]).one() => Angle;
        }
        outputs {
            /// A surface for each curve.
            port PortDecl::new::<NurbsPatch>("surface").grouped();
        }
        cpu: revolve_node,
        bounds: |known| {
            let profile = bounds::given(known, 0)?;
            // Around another axis it is only known how far away it gets.
            Some(match known.value(1, Vec3::ZERO)?.normalize_or_zero().abs() == Vec3::Y {
                true => bounds::around_y(profile),
                false => bounds::around_origin(profile),
            })
        },
        gpu: &[GpuKernel {
            wgsl: concat!(include_str!("nurbs_kernels.wgsl"), include_str!("nurbs_arc.wgsl"), "
fn revolve_turns() -> u32 {
    return nurbs_quarter_turns(in_angle(0u));
}

fn revolve_patch(index: u32) -> NurbsPatch {
    let turns = revolve_turns();
    let segment = in_profile(index / turns);
    let turn = index % turns;
    let axis = normalize(in_axis(0u));
    let degrees = in_angle(0u);
    let step = radians(degrees) / f32(turns);
    let from_ = step * f32(turn);
    let to = step * f32(turn + 1u);
    let profile = nurbs_bezier(segment);
    var rows: array<mat4x4<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        let point = profile[i];
        rows[i] = nurbs_mat(nurbs_arc(point.xyz / point.w, axis, from_, to, point.w));
    }
    let end = segment.cumulative_length;
    let around = vec2<f32>(f32(turn) / f32(turns), f32(turn + 1u) / f32(turns));
    return NurbsPatch(rows[0], rows[1], rows[2], rows[3], vec2<f32>(end - segment.length, end), around);
}

fn revolve_offset(group: u32) -> u32 {
    return in_profile_offset(group) * revolve_turns();
}
"),
            outputs: &[
                GpuOutput {
                    entry: "revolve_patch",
                    len: |inputs| match inputs.value::<Vec3>(1).try_normalize() {
                        Some(_) => inputs.len(0) * quarter_turns(inputs.value::<f32>(2)),
                        None => 0,
                    },
                    words: None,
                },
                GpuOutput {
                    entry: "revolve_offset",
                    len: |inputs| inputs.group_count(0) + 1,
                    words: Some(|inputs| {
                        let turns = match inputs.value::<Vec3>(1).try_normalize() {
                            Some(_) => quarter_turns(inputs.value::<f32>(2)) as u32,
                            None => 0,
                        };
                        let mut offsets = vec![0];
                        for curve in inputs.groups(0) {
                            offsets.push(offsets.last().unwrap() + curve.len() as u32 * turns);
                        }
                        offsets
                    }),
                },
            ],
            requires: DeviceCaps::NONE,
            // The axis and the angle say how many patches there are, and
            // where the curves start where they come out.
            reads: &[1, 2, 3],
            accepts: None,
            examples: &[
                || revolve_example(&[5, 4], Vec3::Y, 360.0),
                || revolve_example(&[6], Vec3::new(0.3, 1.0, -0.2), 135.0),
                || revolve_example(&[4, 7], Vec3::X, -200.0),
                || revolve_example(&[], Vec3::Y, 360.0),
            ],
            work: cost::evaluate,
            stages: &[],
        }],
    }
}

/// The inputs of [`REVOLVE`] as words: curves of as many `points`.
fn revolve_example(points: &[usize], axis: Vec3, degrees: f32) -> Vec<Vec<u32>> {
    let (curves, offsets) = crate::curve::example_curves(points);
    vec![
        bytemuck::cast_slice(&curves).to_vec(),
        bytemuck::cast_slice(&[axis]).to_vec(),
        bytemuck::cast_slice(&[degrees]).to_vec(),
        offsets,
    ]
}

fn revolve_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let curves = inputs.get::<CurveSegment>(0);
    let (axis, degrees) = (inputs.value::<Vec3>(1), inputs.value::<f32>(2));
    let mut patches = Vec::new();
    let mut offsets = vec![0];
    for curve in inputs.groups(0) {
        patches.extend(revolve(&curves[curve], axis, degrees));
        offsets.push(patches.len() as u32);
    }
    outputs.set(0, &patches);
    outputs.set_groups(0, &offsets);
}

node! {
    /// A surface through several curves, one after the other: from a
    /// circle to a square, the hull of a boat through its frames. Straight
    /// from curve to curve, or smoothly through all of them.
    ///
    /// Each curve is cut into as many pieces as every other has, which
    /// changes nothing about its shape. Curves which run the other way
    /// twist the surface.
    pub static LOFT = "surface.loft" {
        label: "Loft",
        category: "Surface",
        version: 1,
        inputs {
            /// The curves, at least two, in the order the surface goes through
            /// them.
            port PortDecl::new::<CurveSegment>("curves").required().grouped();
            /// Straight from one curve to the next (`ruled`), or smoothly
            /// through all of them (`smooth`).
            port PortDecl::new::<u32>("shape").choices(LoftMode::CHOICES);
        }
        outputs {
            /// The surface.
            port PortDecl::new::<NurbsPatch>("surface").one();
        }
        cpu: loft_node,
        bounds: |known| {
            let curves = bounds::given(known, 0)?;
            Some(match LoftMode::from_choice(known.choice(1)?) {
                LoftMode::Ruled => curves,
                // Heading for the curve after the next one, it goes past one by at most
                // a sixth of how far apart they are.
                LoftMode::Smooth if curves.is_empty() => curves,
                LoftMode::Smooth => curves.plus(Bounds::centered(curves.size() / 6.0)),
            })
        },
        gpu: &[GpuKernel {
            wgsl: wgsl!(LoftMode::WGSL, include_str!("nurbs_kernels.wgsl"), include_str!("nurbs_arc.wgsl"), "
const MAX_LOFT_PIECES: u32 = 1024u;

fn loft_split_first(p: array<vec4<f32>, 4>, t: f32) -> array<vec4<f32>, 4> {
    let a = mix(p[0], p[1], t);
    let b = mix(p[1], p[2], t);
    let c = mix(p[2], p[3], t);
    let d = mix(a, b, t);
    let e = mix(b, c, t);
    return array<vec4<f32>, 4>(p[0], a, d, mix(d, e, t));
}

fn loft_split_second(p: array<vec4<f32>, 4>, t: f32) -> array<vec4<f32>, 4> {
    let a = mix(p[0], p[1], t);
    let b = mix(p[1], p[2], t);
    let c = mix(p[2], p[3], t);
    let d = mix(a, b, t);
    let e = mix(b, c, t);
    return array<vec4<f32>, 4>(mix(d, e, t), e, c, p[3]);
}

fn loft_count(curve: u32) -> u32 {
    return in_curves_end(curve) - in_curves_start(curve);
}

fn loft_gcd(a: u32, b: u32) -> u32 {
    var x = a;
    var y = b;
    while (y != 0u) {
        let r = x % y;
        x = y;
        y = r;
    }
    return x;
}

// The same as `loft_columns` on the CPU, for as many curves as there are.
fn loft_columns() -> u32 {
    let curves = in_curves_groups();
    if (curves < 2u) {
        return 0u;
    }
    var multiple = 1u;
    for (var curve = 0u; curve < curves; curve++) {
        let count = loft_count(curve);
        if (count == 0u) {
            return 0u;
        }
        multiple = multiple / loft_gcd(multiple, count) * count;
        if (multiple > MAX_LOFT_PIECES) {
            return 0u;
        }
    }
    return multiple;
}

// The same as `loft_column` on the CPU.
fn loft_column(curve: u32, columns: u32, column: u32) -> array<vec4<f32>, 4> {
    let count = columns / loft_count(curve);
    let part = column % count;
    var rest = nurbs_bezier(in_curves(in_curves_start(curve) + column / count));
    for (var done = 0u; done < part; done++) {
        rest = loft_split_second(rest, 1.0 / f32(count - done));
    }
    if (part + 1u < count) {
        return loft_split_first(rest, 1.0 / f32(count - part));
    }
    return rest;
}

fn loft_patch(index: u32) -> NurbsPatch {
    let columns = loft_columns();
    let k = index / columns;
    let column = index % columns;
    let last = in_curves_groups() - 1u;
    let a = loft_column(k, columns, column);
    let b = loft_column(k + 1u, columns, column);
    var control: array<array<vec4<f32>, 4>, 4>;
    if (in_shape(0u) == LoftMode_Smooth) {
        var before = a;
        if (k > 0u) {
            before = loft_column(k - 1u, columns, column);
        }
        var after = b;
        if (k + 1u != last) {
            after = loft_column(k + 2u, columns, column);
        }
        for (var j = 0u; j < 4u; j++) {
            var heading_a = (b[j] - before[j]) * 0.5;
            if (k == 0u) {
                heading_a = b[j] - a[j];
            }
            var heading_b = (after[j] - a[j]) * 0.5;
            if (k + 1u == last) {
                heading_b = b[j] - a[j];
            }
            control[j] = array<vec4<f32>, 4>(a[j], a[j] + heading_a / 3.0, b[j] - heading_b / 3.0, b[j]);
        }
    } else {
        for (var j = 0u; j < 4u; j++) {
            control[j] = array<vec4<f32>, 4>(a[j], mix(a[j], b[j], 1.0 / 3.0), mix(a[j], b[j], 2.0 / 3.0), b[j]);
        }
    }
    var rows: array<mat4x4<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        rows[i] = mat4x4<f32>(control[0][i], control[1][i], control[2][i], control[3][i]);
    }
    let along = vec2<f32>(f32(k) / f32(last), f32(k + 1u) / f32(last));
    let count = columns / loft_count(0u);
    let segment = in_curves(in_curves_start(0u) + column / count);
    let start = segment.cumulative_length - segment.length;
    let part = f32(column % count);
    let across = vec2<f32>(
        start + segment.length * part / f32(count),
        start + segment.length * (part + 1.0) / f32(count),
    );
    return NurbsPatch(rows[0], rows[1], rows[2], rows[3], along, across);
}
"),
            outputs: &[GpuOutput {
                entry: "loft_patch",
                len: |inputs| {
                    let groups = inputs.groups(0);
                    loft_columns(groups.iter().map(|curve| curve.len())) * groups.len().saturating_sub(1)
                },
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // How many segments each curve has says how many patches
            // there are.
            reads: &[2],
            accepts: None,
            examples: &[
                || loft_example(&[5, 6, 5], LoftMode::Ruled),
                || loft_example(&[5, 6, 5, 7], LoftMode::Smooth),
                || loft_example(&[6, 6], LoftMode::Smooth),
                || loft_example(&[6], LoftMode::Ruled),
            ],
            work: cost::evaluate,
            stages: &[],
        }],
    }
}

/// The inputs of [`LOFT`] as words: curves of as many `points`, moved
/// apart along `z`.
fn loft_example(points: &[usize], how: LoftMode) -> Vec<Vec<u32>> {
    let (curves, offsets) = crate::curve::example_curves(points);
    let curves: Vec<_> = offsets
        .windows(2)
        .enumerate()
        .flat_map(|(k, curve)| {
            curves[curve[0] as usize..curve[1] as usize]
                .iter()
                .map(move |segment| segment.translated(Vec3::Z * 2.0 * k as f32))
        })
        .collect();
    vec![
        bytemuck::cast_slice(&curves).to_vec(),
        vec![how as u32],
        offsets,
    ]
}

fn loft_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let curves = inputs.get::<CurveSegment>(0);
    let sections: Vec<&[CurveSegment]> = inputs
        .groups(0)
        .into_iter()
        .map(|curve| &curves[curve])
        .collect();
    outputs.set(0, &loft(&sections, LoftMode::from_choice(inputs.choice(1))));
}

pub fn register(registry: &mut NodeRegistry) {
    register_surface::<NurbsPatch>(registry);
    register_placeable::<NurbsPatch>(registry);
    registry.register(&ARC);
    registry.register(&REVOLVE);
    registry.register(&LOFT);
}

#[cfg(test)]
mod tests;

const _: () = assert!(size_of::<NurbsPatch>() == 68 * 4);
