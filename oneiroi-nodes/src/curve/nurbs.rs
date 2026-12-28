use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat3A, Mat4, Vec2, Vec3, Vec3A, Vec4, Vec4Swizzles};
use oneiroi_core::types::{DataType, Field, FieldType, Layout, Scalar};

use crate::lanes::{LANES, Lanes, Lanes3};

// 5-Point Gauss–Legendre Quadrature
const GAUSS_NODES: [f32; 5] = [0.0, -0.538_469_3, 0.538_469_3, -0.906_179_85, 0.906_179_85];
const GAUSS_WEIGHTS: [f32; 5] = [
    0.568_888_9,
    0.478_628_67,
    0.478_628_67,
    0.236_926_89,
    0.236_926_89,
];

/// Where a segment is looked at to find its length up to `u`, as a part of `u`:
/// at the nodes, and at `u` itself in the lanes left.
const GAUSS_LANES: [f32; LANES] = {
    let mut lanes = [1.0; LANES];
    let mut node = 0;
    while node < GAUSS_NODES.len() {
        lanes[node] = 0.5 * (GAUSS_NODES[node] + 1.0);
        node += 1;
    }
    lanes
};

/// At most this many Newton steps find where a segment is how long.
pub const NEWTON_STEPS: u32 = 8;

/// How many double reflection steps carry the pose across one segment.
/// With the start they make 16 samples of each segment, on the GPU as well. The error
/// falls with the fourth power of the steps: on random segments it is below 0.03
/// degrees for 99 of 100.
pub const RMF_STEPS: u32 = 15;

/// How many segments are joined at once on the GPU, `NURBS_RUN` there.
pub const RUN: usize = 16;

/// A cubic segment of a curve, with what evaluating it needs kept next to its
/// coefficients: the normal of the rotation minimizing pose at both ends, its
/// length, and the length of the curve up to its end.
///
/// Plain floats, so it can live in the word pages of the store. The layout is
/// the one of the WGSL struct with the same name.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub struct CurveSegment {
    /// Columns are the coefficients of t^3, t^2, t and 1.
    coefficients: [[f32; 4]; 4],

    length: f32,
    cumulative_length: f32,

    /// The normal of the rotation minimizing pose at the start and at
    /// the end, as it is: no pose has to be rebuilt to read them.
    rmf_start_normal: [f32; 3],
    rmf_end_normal: [f32; 3],
}

impl DataType for CurveSegment {
    const NAME: &'static str = "cubic_nurbs_segment";
    const WGSL: &'static str = "CurveSegment";
    /// A curve is all of its segments.
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("coefficients", FieldType::Mat4),
        Field::new("length", FieldType::F32),
        Field::new("cumulative_length", FieldType::F32),
        Field::new("rmf_start_normal", FieldType::Vec3),
        Field::new("rmf_end_normal", FieldType::Vec3),
    ]);
}

describe_type! {
    /// A smooth curve, as the cubic segments it is made of. A group of
    /// segments is one curve.
    CurveSegment { label: "Curve", kind: Curve }
}

/// The normal a pose starts out with: at right angles to `tangent`, and to
/// the axis the tangent is furthest from.
fn start_normal(tangent: Vec3) -> Vec3 {
    let abs_t = tangent.abs();
    let axis = if abs_t.x < abs_t.y && abs_t.x < abs_t.z {
        Vec3::X
    } else if abs_t.y < abs_t.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    axis.cross(tangent).normalize_or_zero()
}

impl CurveSegment {
    fn from_basis(coefficients: Mat4) -> Self {
        Self {
            coefficients: coefficients.to_cols_array_2d(),
            ..Self::zeroed()
        }
    }

    /// The straight segment from `start` to `end`, which runs as fast
    /// everywhere. Its pose does not turn, so both normals are the one
    /// the direction is stored relative to. Where `start` is `end` it
    /// stands still there, with a length of `0` and no direction. The GPU
    /// makes it the same way for every edge, see `curve.polyline`.
    pub fn straight(start: Vec3, end: Vec3) -> Self {
        let along = end - start;
        let normal = start_normal(along.normalize_or_zero()).to_array();
        let length = along.length();
        Self {
            coefficients: [
                [0.0; 4],
                [0.0; 4],
                along.extend(0.0).to_array(),
                start.extend(1.0).to_array(),
            ],
            length,
            cumulative_length: length,
            rmf_start_normal: normal,
            rmf_end_normal: normal,
        }
    }

    pub fn length(&self) -> f32 {
        self.length
    }

    /// The length of the curve up to the end of this segment.
    pub fn cumulative_length(&self) -> f32 {
        self.cumulative_length
    }

    /// The same segment, moved by `offset`.
    pub fn translated(&self, offset: Vec3) -> Self {
        let mut moved = *self;
        // The columns are homogeneous, so the offset scales with the weight.
        for column in &mut moved.coefficients {
            let weight = column[3];
            for (value, offset) in column.iter_mut().zip(offset.to_array()) {
                *value += offset * weight;
            }
        }
        moved
    }

    /// The same segment turned by `rotation`, scaled by `scale` and then moved by
    /// `offset`, all about the origin. Its poses turn along. `rotation` must not
    /// scale or mirror.
    pub fn placed(&self, rotation: Mat3, scale: f32, offset: Vec3) -> Self {
        let mut placed = *self;
        for column in &mut placed.coefficients {
            // Homogeneous, so the offset is scaled by the weight.
            let point =
                rotation * Vec3::new(column[0], column[1], column[2]) * scale + offset * column[3];
            column[..3].copy_from_slice(&point.to_array());
        }
        placed.length *= scale;
        placed.cumulative_length *= scale;
        placed.rmf_start_normal = (rotation * Vec3::from_array(self.rmf_start_normal)).to_array();
        placed.rmf_end_normal = (rotation * Vec3::from_array(self.rmf_end_normal)).to_array();
        placed
    }

    /// Position, velocity and unit tangent at `u` in `0..=1`.
    pub fn evaluate(&self, u: f32) -> (Vec3, Vec3, Vec3) {
        let (position, velocity, tangent) = self.evaluate_wide(u);
        (position.into(), velocity.into(), tangent.into())
    }

    /// [`evaluate`](Self::evaluate) with every vector in a SIMD register. The
    /// store keeps them as plain floats, which load as fast from any address.
    #[inline(always)]
    fn evaluate_wide(&self, u: f32) -> (Vec3A, Vec3A, Vec3A) {
        let [a, b, c, d] = self.coefficients.map(Vec4::from_array);

        let us = Vec4::splat(u);
        let pos_hom = fused(fused(fused(a, us, b), us, c), us, d);
        let pos = Vec3A::from_vec4(pos_hom) / pos_hom.w;

        let dp_du_hom = fused(fused(a, Vec4::splat(u * 3.0), b * 2.0), us, c);
        let velocity = (Vec3A::from_vec4(dp_du_hom) - dp_du_hom.w * pos) / pos_hom.w;

        // The derivative vanishes where control points meet, as at clamped ends. The
        // tangent is the way the curve sets off then, or the way it came in the second
        // half, as rounding can leave `u` just short of the end: the first derivative
        // which is not 0.
        let still = self.standstill();
        let tangent = if (velocity * pos_hom.w).length_squared() > still {
            velocity.normalize_or_zero()
        } else {
            let projected = |hom: Vec4| Vec3A::from_vec4(hom) - hom.w * pos;
            let bend = projected(a * (3.0 * u) + b);
            let way = match bend.length_squared() > still {
                true if u < 0.5 => bend,
                true => -bend,
                false => projected(a),
            };
            way.normalize_or_zero()
        };

        (pos, velocity, tangent)
    }

    /// Below which square of a derivative, times the weight there, the curve stands
    /// still. The derivative is a sum which cancels out then, and what is left of it is
    /// rounding, so it is measured by what is summed up.
    #[inline(always)]
    fn standstill(&self) -> f32 {
        let [a, b, c, _] = self
            .coefficients
            .map(|column| Vec3A::from_vec4(Vec4::from_array(column)));
        1e-12 * (a * a * 9.0 + b * b * 4.0 + c * c).element_sum()
    }

    /// The four homogeneous control points of the segment as a cubic
    /// Bézier piece: `xyz` times the weight, and the weight.
    pub fn bezier(&self) -> [Vec4; 4] {
        let m = Mat4::from_cols_array_2d(&self.coefficients);
        let (a, b, c, d) = (m.col(0), m.col(1), m.col(2), m.col(3));
        [d, d + c / 3.0, d + (c * 2.0 + b) / 3.0, a + b + c + d]
    }

    /// The unit tangents at the start and at the end, the same as
    /// [`evaluate`](Self::evaluate) gives there. They come right out of the
    /// coefficients: the point and the derivative at `0` are the last two
    /// columns, and at `1` the sums of all of them.
    pub fn end_tangents(&self) -> (Vec3, Vec3) {
        let (start, end) = self.end_tangents_wide();
        (start.into(), end.into())
    }

    #[inline(always)]
    fn end_tangents_wide(&self) -> (Vec3A, Vec3A) {
        let [start, end] = self.end_directions();
        (start.0 / start.1, end.0 / end.1)
    }

    /// The directions of the curve at the start and at the end, and how long they are.
    #[inline(always)]
    fn end_directions(&self) -> [(Vec3A, f32); 2] {
        let [a, b, c, d] = self.coefficients.map(Vec4::from_array);
        // The derivative of the projected point, up to a positive factor.
        let still = self.standstill();
        let at = |point: Vec4, derivative: Vec4, u: f32| {
            let direction =
                Vec3A::from_vec4(derivative) * point.w - Vec3A::from_vec4(point) * derivative.w;
            let squared = direction.length_squared();
            match squared > still * point.w * point.w {
                true => (direction, squared.sqrt()),
                false => self.standing_direction(u),
            }
        };
        [at(d, c, 0.0), at(a + b + c + d, a * 3.0 + b * 2.0 + c, 1.0)]
    }

    /// [`end_directions`](Self::end_directions) where the curve stands still. A point
    /// heads nowhere, and that is 1 long.
    #[cold]
    fn standing_direction(&self, u: f32) -> (Vec3A, f32) {
        (self.evaluate_wide(u).2, 1.0)
    }

    /// The length of the segment between `0` and `u`.
    pub fn length_until(&self, u: f32) -> f32 {
        if u <= 0.0 {
            return 0.0;
        }

        self.length_and_speed(u).0
    }

    /// The length of the segment between `0` and `u`, and how fast it runs at
    /// `u`.
    #[inline(always)]
    fn length_and_speed(&self, u: f32) -> (f32, f32) {
        let samples = Lanes::from_array(GAUSS_LANES) * Lanes::splat(u);
        let speeds = self.evaluate_lanes(samples).1.length().to_array();
        let integral: f32 = GAUSS_WEIGHTS
            .iter()
            .zip(speeds)
            .map(|(weight, speed)| weight * speed)
            .sum();
        (integral * 0.5 * u, speeds[LANES - 1])
    }

    /// Position, velocity and weight at eight `u` at once.
    #[inline(always)]
    fn evaluate_lanes(&self, u: Lanes) -> (Lanes3, Lanes3, Lanes) {
        let [a, b, c, d] = self.coefficients;
        // One component of the homogeneous point and of its derivative.
        let point = |i: usize| {
            ((Lanes::splat(a[i]) * u + Lanes::splat(b[i])) * u + Lanes::splat(c[i])) * u
                + Lanes::splat(d[i])
        };
        let derivative = |i: usize| {
            (Lanes::splat(3.0 * a[i]) * u + Lanes::splat(2.0 * b[i])) * u + Lanes::splat(c[i])
        };
        let weight = point(3);
        let per_weight = Lanes::splat(1.0) / weight;
        let position = Lanes3([0, 1, 2].map(point)).scaled(per_weight);
        let velocity = Lanes3([0, 1, 2].map(derivative))
            .minus(position.scaled(derivative(3)))
            .scaled(per_weight);
        (position, velocity, weight)
    }

    /// Position and unit tangent at eight `u` at once.
    #[inline(always)]
    fn positions_and_tangents(&self, u: [f32; LANES]) -> (Lanes3, Lanes3) {
        let (positions, velocities, weights) = self.evaluate_lanes(Lanes::from_array(u));
        let derivatives = velocities.scaled(weights);
        let moves = derivatives.dot(derivatives).to_array();
        let still = self.standstill();
        let tangents = velocities.scaled(Lanes::splat(1.0) / velocities.length());
        let stands_still = |moves: &f32| !(*moves > still);
        if !moves.iter().any(stands_still) {
            return (positions, tangents);
        }
        // There the tangent is another derivative, see `evaluate`.
        let mut arrays = tangents.to_arrays();
        for lane in 0..LANES {
            if stands_still(&moves[lane]) {
                let tangent = self.evaluate(u[lane]).2.to_array();
                for axis in 0..3 {
                    arrays[axis][lane] = tangent[axis];
                }
            }
        }
        (positions, Lanes3(arrays.map(Lanes::from_array)))
    }

    /// The `u` at which the segment is `distance` long.
    pub fn u_at_distance(&self, distance: f32) -> f32 {
        if self.length <= 0.0 {
            return 0.0;
        }

        let mut u = (distance / self.length).clamp(0.0, 1.0);
        // The start is a guess which assumes the segment is as fast
        // everywhere. Where it is not, a few steps are needed.
        for _ in 0..NEWTON_STEPS {
            let (length, speed) = self.length_and_speed(u);
            if speed < 1e-5 {
                break;
            }

            let delta_u = (length - distance) / speed;
            u = (u - delta_u).clamp(0.0, 1.0);

            if delta_u.abs() < 1e-5 {
                break;
            }
        }
        u
    }

    /// The rotation minimizing pose at `u` in `0..=1`.
    ///
    /// Only the normals at both ends of the segment are stored. Each one is
    /// carried to `u` by the shortest rotation between the tangents and the
    /// two results are blended, so the pose is defined for every `u` and
    /// never depends on how finely the segment gets tessellated.
    pub fn pose(&self, u: f32) -> Pose {
        self.pose_and_velocity(u).0
    }

    /// The pose at `u` and the velocity there, out of one evaluation.
    pub fn pose_and_velocity(&self, u: f32) -> (Pose, Vec3) {
        let (position, velocity, tangent) = self.evaluate_wide(u);

        let [from_start, from_end] = self.end_directions();
        let start = carried(from_start, tangent, self.rmf_start_normal.into());
        let end = carried(from_end, tangent, self.rmf_end_normal.into());
        let blended = start.lerp(end, u);

        let normal = (blended - tangent * blended.dot(tangent))
            .try_normalize()
            .unwrap_or_else(|| start_normal(tangent.into()).into());
        let binormal = tangent.cross(normal);

        let pose = Pose {
            position: position.into(),
            tangent: tangent.into(),
            normal: normal.into(),
            binormal: binormal.into(),
        };
        (pose, velocity.into())
    }
}

/// Where the shortest rotation from the direction `from`, which is `long`, to the unit
/// `tangent` takes `normal`, up to a multiple of `tangent`. `normal` is orthogonal to
/// `from`, so all but one fraction of the rotation falls away.
#[inline(always)]
fn carried((from, long): (Vec3A, f32), tangent: Vec3A, normal: Vec3A) -> Vec3A {
    let whole = long + from.dot(tangent);
    // Half a turn: the normal is orthogonal to both, and stays.
    if whole <= 1e-6 * long {
        return normal;
    }
    normal - from * (tangent.dot(normal) / whole)
}

/// `a * b + c`, fused where the CPU has an instruction for it. Without one
/// a fused multiply-add is a call into software, slower than all the rest
/// of evaluating a curve, so it is a plain one there.
#[inline(always)]
fn fused(a: Vec4, b: Vec4, c: Vec4) -> Vec4 {
    #[cfg(target_feature = "fma")]
    return a.mul_add(b, c);
    #[cfg(not(target_feature = "fma"))]
    return a * b + c;
}

/// The knots of a curve which starts at its first and ends at its last
/// point, with every segment in between covering the same parameter range.
pub fn clamped_uniform_knots(num_points: usize) -> Vec<f32> {
    let num_segments = num_points.saturating_sub(3).max(1);
    (0..num_points + 4)
        .map(|i| (i.saturating_sub(3).min(num_segments)) as f32 / num_segments as f32)
        .collect()
}

/// Turns the control points (with their weight in `w`) and knots of a cubic
/// NURBS into its segments. Returns nothing if they do not describe a curve.
pub fn extract_segments(points: &[Vec4], knots: &[f32]) -> Vec<CurveSegment> {
    if points.len() < 4 || knots.len() != points.len() + 4 {
        return Vec::new();
    }

    let mut made: Vec<_> = spans(points.len(), knots)
        .map(|span| UnjoinedSegment::new(points, knots, span))
        .collect();
    for index in 1..made.len() {
        let next = made[index].start_tangent.into();
        let segment = &mut made[index - 1];
        let (end, normal) = (segment.end_tangent.into(), segment.end_normal.into());
        segment.turn = turn_to(end, normal, next).to_array();
    }
    join(&made)
}

/// What a segment is on its own, before it is joined with the segments
/// of its curve: its shape, its length, its tangents at both ends, and how
/// the rotation minimizing pose turns from its start to its end.
///
/// Turning with the tangent never changes the angle between two normals, so a normal is
/// known everywhere by how far it is turned from another one: the one which starts out as
/// [`start_normal`] and is `end_normal` at the end.
///
/// Each is made without looking at how any other turns, so all of them can be
/// made at once. The GPU makes them in a pass of their own.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub struct UnjoinedSegment {
    coefficients: [[f32; 4]; 4],
    /// Both are [`heads`].
    start_tangent: [f32; 3],
    end_tangent: [f32; 3],
    end_normal: [f32; 3],
    /// How far `end_normal` is turned from the [`start_normal`] of the next segment, see
    /// [`turn_to`]. The last segment has none.
    turn: [f32; 2],
    length: f32,
}

impl DataType for UnjoinedSegment {
    const NAME: &'static str = "unjoined_segment";
    const WGSL: &'static str = "UnjoinedSegment";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("coefficients", FieldType::Mat4),
        Field::new("start_tangent", FieldType::Vec3),
        Field::new("end_tangent", FieldType::Vec3),
        Field::new("end_normal", FieldType::Vec3),
        Field::new("turn", FieldType::Vec2),
        Field::new("length", FieldType::F32),
    ]);
}

/// How far [`RUN`] segments turn a normal, one after the other, and how long they are.
/// Only the GPU adds them up like that.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub struct SegmentRun {
    turn: [f32; 2],
    length: f32,
}

impl DataType for SegmentRun {
    const NAME: &'static str = "segment_run";
    const WGSL: &'static str = "SegmentRun";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("turn", FieldType::Vec2),
        Field::new("length", FieldType::F32),
    ]);
}

impl UnjoinedSegment {
    /// The span which starts at knot `span`, without its turn to the next one.
    pub fn new(points: &[Vec4], knots: &[f32], span: usize) -> Self {
        // Everything is measured on the segment relative to its origin,
        // where differences of small numbers keep their precision, and only
        // the shape is moved back to where it is.
        let (local, origin) = local_span_segment(points, knots, span);
        let segment = local.translated(origin);
        let transport = Transport::along(&local);
        Self {
            coefficients: segment.coefficients,
            start_tangent: transport.start_tangent.to_array(),
            end_tangent: transport.end_tangent.to_array(),
            end_normal: transport.end_normal.to_array(),
            turn: [1.0, 0.0],
            length: local.length_until(1.0),
        }
    }
}

/// The tangent a normal is carried along with: `x` where the curve is just a point.
fn heads(tangent: Vec3) -> Vec3 {
    match tangent == Vec3::ZERO {
        true => Vec3::X,
        false => tangent,
    }
}

/// How far `normal` is turned from the [`start_normal`] of `next`, once it is
/// carried there from the tangent `from`: the cosine and the sine.
fn turn_to(from: Vec3, normal: Vec3, next: Vec3) -> Vec2 {
    let reference = start_normal(next);
    let carried = Vec3::from(carried((from.into(), 1.0), next.into(), normal.into()));
    Vec2::new(carried.dot(reference), carried.dot(next.cross(reference)))
        .try_normalize()
        .unwrap_or(Vec2::X)
}

/// `normal` turned around `tangent`, with which it makes a right angle.
fn turned(tangent: Vec3, normal: Vec3, turn: Vec2) -> Vec3 {
    normal * turn.x + tangent.cross(normal) * turn.y
}

/// How many steps of a segment each lane carries a normal across.
const STEPS_PER_LANE: usize = (RMF_STEPS as usize).div_ceil(LANES);

/// The tangents at both ends of a segment, and the normal at its end which is the
/// [`start_normal`] at its start.
struct Transport {
    start_tangent: Vec3,
    end_tangent: Vec3,
    end_normal: Vec3,
}

impl Transport {
    /// By the double reflection method: every step from one sample to the next
    /// mirrors a normal twice, which does not twist it around the tangent. The
    /// samples are the ones of the GPU.
    ///
    /// Each lane takes a run of steps on its own, one after the other, and the
    /// runs are put together at the end. The last lane has fewer, and stays at
    /// the end of the segment then, which changes nothing.
    #[inline(always)]
    fn along(segment: &CurveSegment) -> Self {
        let samples = |step: usize| {
            segment.positions_and_tangents(std::array::from_fn(|lane| {
                let sample = (lane * STEPS_PER_LANE + step).min(RMF_STEPS as usize);
                sample as f32 / RMF_STEPS as f32
            }))
        };
        let (zero, one) = (Lanes::splat(0.0), Lanes::splat(1.0));
        let mut columns = [
            Lanes3([one, zero, zero]),
            Lanes3([zero, one, zero]),
            Lanes3([zero, zero, one]),
        ];
        let start = samples(0);
        let (mut position, mut tangent) = start;
        for step in 1..=STEPS_PER_LANE {
            let (next_position, next_tangent) = samples(step);
            // Both mirrors: the normal of the plane, and 2 over the square of
            // its length, or 0 for one which leaves everything as it is.
            let v1 = next_position.minus(position);
            let c1 = v1.dot(v1);
            let k1 = (Lanes::splat(2.0) / c1).where_above(c1, 1e-30);
            let v2 = next_tangent.minus(tangent.mirrored(v1, k1));
            let c2 = v2.dot(v2);
            // A step of no length does not turn anything.
            let k2 = (Lanes::splat(2.0) / c2)
                .where_above(c2, 1e-8)
                .where_above(c1, 1e-30);
            columns = columns.map(|column| column.mirrored(v1, k1).mirrored(v2, k2));
            (position, tangent) = (next_position, next_tangent);
        }

        let at = |lanes: Lanes3, lane: usize| Vec3::from(lanes.to_arrays().map(|axis| axis[lane]));
        let start_tangent = heads(at(start.1, 0));
        let end_tangent = heads(at(tangent, LANES - 1));
        let columns = columns.map(Lanes3::to_arrays);
        let normal = (0..LANES).fold(Vec3A::from(start_normal(start_tangent)), |normal, lane| {
            let [x, y, z] = columns.map(|column| Vec3A::from_array(column.map(|axis| axis[lane])));
            Mat3A::from_cols(x, y, z) * normal
        });
        Self {
            start_tangent,
            end_tangent,
            end_normal: across(end_tangent, normal.into()),
        }
    }
}

/// The segments of a curve out of its unjoined ones, in order: how long the curve
/// is up to the end of each, and the rotation minimizing pose at both of
/// its ends. The pose starts out from `start_normal`,
/// turns with the tangent where segments meet at a corner, and is carried
/// across each segment as its `end_normal` is.
pub fn join(segments: &[UnjoinedSegment]) -> Vec<CurveSegment> {
    // How far the normal is turned from the `start_normal` of the segment.
    let mut turn = Vec2::X;
    let mut total = 0.0;
    segments
        .iter()
        .map(|segment| {
            let start = Vec3::from_array(segment.start_tangent);
            let end = Vec3::from_array(segment.end_tangent);
            total += segment.length;
            let joined = CurveSegment {
                coefficients: segment.coefficients,
                length: segment.length,
                cumulative_length: total,
                rmf_start_normal: turned(start, start_normal(start), turn).to_array(),
                rmf_end_normal: turned(end, segment.end_normal.into(), turn).to_array(),
            };
            turn = turn.rotate(segment.turn.into()).normalize();
            joined
        })
        .collect()
}

/// How many edges a polyline through `points` points has: one between
/// each two, and one back to the first if it is `closed` and has more
/// than two. It depends on the count alone, so the GPU makes room for
/// them without reading any point.
pub fn polyline_edges(points: usize, closed: bool) -> usize {
    match points {
        0 | 1 => 0,
        2 => 1,
        points if closed => points,
        points => points - 1,
    }
}

/// The straight edges of a polyline through `points`, one segment each,
/// see [`polyline_edges`]. A point which repeats the one before it makes
/// an edge of no length, which stands still and keeps the pose of the
/// edge before it. The GPU makes them the same way, see `curve.polyline`.
pub fn polyline_segments(points: &[Vec3], closed: bool) -> Vec<CurveSegment> {
    let count = polyline_edges(points.len(), closed);
    let edge = |index: usize| (points[index], points[(index + 1) % points.len()]);
    // The pose starts at the first edge which heads somewhere.
    let mut tangent = (0..count)
        .map(|index| {
            let (start, end) = edge(index);
            (end - start).normalize_or_zero()
        })
        .find(|direction| *direction != Vec3::ZERO)
        .unwrap_or(Vec3::ZERO);
    let mut normal = start_normal(tangent);
    let mut total = 0.0;
    (0..count)
        .map(|index| {
            let (start, end) = edge(index);
            let mut segment = CurveSegment::straight(start, end);
            let direction = (end - start).normalize_or_zero();
            if direction != Vec3::ZERO {
                normal = turn(tangent, direction, normal);
                tangent = direction;
            }
            total += segment.length;
            segment.cumulative_length = total;
            segment.rmf_start_normal = normal.to_array();
            segment.rmf_end_normal = normal.to_array();
            segment
        })
        .collect()
}

/// `normal` turned from where the tangent was `from` to where it is `to`,
/// and made a unit normal of `to` again. That keeps the error of carrying
/// it from adding up over many segments.
fn turn(from: Vec3, to: Vec3, normal: Vec3) -> Vec3 {
    across(
        to,
        carried((from.into(), 1.0), to.into(), normal.into()).into(),
    )
}

/// What of `normal` is across `tangent`, as a unit vector.
fn across(tangent: Vec3, normal: Vec3) -> Vec3 {
    normal
        .reject_from_normalized(tangent)
        .try_normalize()
        .unwrap_or_else(|| start_normal(tangent))
}

/// The knot spans of a curve of `points` with these knots which are no
/// shorter than nothing: one segment of the curve each. A span is known by
/// the knot it starts at.
pub fn spans(points: usize, knots: &[f32]) -> impl Iterator<Item = usize> + '_ {
    (3..points).filter(move |span| knots[*span] < knots[span + 1])
}

/// Where a span is computed relative to: its first control point. A curve
/// can be far from the origin while its segments are small, and then the
/// numbers of a segment lose their precision in what all of them share.
fn span_origin(points: &[Vec4], span: usize) -> Vec3 {
    let first = points[span - 3];
    match first.w != 0.0 {
        true => first.xyz() / first.w,
        false => Vec3::ZERO,
    }
}

/// The segment of the span which starts at knot `span`, moved by minus
/// its origin, and that origin. Moved back by it, it is the segment.
fn local_span_segment(points: &[Vec4], knots: &[f32], span: usize) -> (CurveSegment, Vec3) {
    let origin = span_origin(points, span);
    let bezier = bezier_points(points, knots, span, origin);
    let bezier_basis = Mat4::from_cols(
        Vec4::new(-1.0, 3.0, -3.0, 1.0),
        Vec4::new(3.0, -6.0, 3.0, 0.0),
        Vec4::new(-3.0, 3.0, 0.0, 0.0),
        Vec4::new(1.0, 0.0, 0.0, 0.0),
    );
    let points = Mat4::from_cols(bezier[0], bezier[1], bezier[2], bezier[3]);
    (CurveSegment::from_basis(points * bezier_basis), origin)
}

/// The Bézier points of a span relative to `origin`: its blossom at `(a, a, a)`,
/// `(a, a, b)`, `(a, b, b)` and `(b, b, b)` for the knots `a` and `b` at its ends. A
/// control point is the blossom at the three knots after it, so each of them
/// comes from two others by moving one parameter to `a` or `b`.
fn bezier_points(points: &[Vec4], knots: &[f32], span: usize, origin: Vec3) -> [Vec4; 4] {
    // The points are homogeneous, so moving them scales with the weight.
    let moved = |index: usize| points[index] - (origin * points[index].w).extend(0.0);
    let [p0, p1, p2, p3] = [span - 3, span - 2, span - 1, span].map(moved);
    let [k0, k1, a, b, k4, k5] = std::array::from_fn(|k| knots[span - 2 + k]);
    // `a` is less than `b`, so nothing is divided by 0.
    let between = |from: Vec4, to: Vec4, at: f32| from + (to - from) * at;
    let aab = between(p1, p2, (a - k1) / (k4 - k1));
    let abb = between(p1, p2, (b - k1) / (k4 - k1));
    let k1aa = between(p0, p1, (a - k0) / (b - k0));
    let bbk4 = between(p2, p3, (b - a) / (k5 - a));
    let aaa = between(k1aa, aab, (a - k1) / (b - k1));
    let bbb = between(abb, bbk4, (b - a) / (k4 - a));
    [aaa, aab, abb, bbb]
}

/// Splits `t` in `0..=1` into the index of a segment and the `u` inside it.
/// Every segment covers the same share of `t`.
pub fn locate(num_segments: usize, t: f32) -> (usize, f32) {
    let scaled = t.clamp(0.0, 1.0) * num_segments as f32;
    let index = (scaled as usize).min(num_segments.saturating_sub(1));
    (index, scaled - index as f32)
}

/// A Cubic Nurbs curve that can be evaluated extremly efficiently on the CPU and GPU.
#[derive(Debug, Clone)]
pub struct CubicNurbs {
    segments: Vec<CurveSegment>,
}

impl CubicNurbs {
    /// The curve of `points`, with their weights in `w`.
    pub fn new(points: Vec<Vec4>, knots: Vec<f32>) -> Self {
        assert!(points.len() >= 4, "A cubic curve needs at least 4 points");
        assert_eq!(
            knots.len(),
            points.len() + 4,
            "Knots length must be equal to num_points + degree + 1"
        );

        Self {
            segments: extract_segments(&points, &knots),
        }
    }

    pub fn segments(&self) -> &[CurveSegment] {
        &self.segments
    }

    pub fn length(&self) -> f32 {
        self.segments
            .last()
            .map_or(0.0, |seg| seg.cumulative_length)
    }

    pub fn evaluate(&self, t: f32) -> Vec3 {
        let (index, u) = locate(self.segments.len(), t);
        self.segments[index].evaluate(u).0
    }

    pub fn pose(&self, t: f32) -> Pose {
        let (index, u) = locate(self.segments.len(), t);
        self.segments[index].pose(u)
    }

    /// The `t` at which the curve is `distance` long.
    pub fn t_at_distance(&self, distance: f32) -> f32 {
        let distance = distance.clamp(0.0, self.length());
        let index = self
            .segments
            .partition_point(|seg| distance >= seg.cumulative_length)
            .min(self.segments.len() - 1);
        let segment = &self.segments[index];

        let local_distance = distance - (segment.cumulative_length - segment.length);
        (index as f32 + segment.u_at_distance(local_distance)) / self.segments.len() as f32
    }

    /// `count` poses with the same distance along the curve between them.
    pub fn sample_equidistant(&self, count: usize) -> Vec<Pose> {
        let step = self.length() / count.saturating_sub(1).max(1) as f32;
        (0..count)
            .map(|i| self.pose(self.t_at_distance(i as f32 * step)))
            .collect()
    }
}

/// A position and the way it is turned, in the layout of the WGSL struct
/// with the same name.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Pose {
    pub position: Vec3,
    pub tangent: Vec3,
    pub normal: Vec3,
    pub binormal: Vec3,
}

#[cfg(test)]
mod tests {
    use glam::Quat;

    use super::*;

    /// One step of the double reflection method as a matrix: carries a normal
    /// from one sample of the curve to the next without twisting it around the
    /// tangent.
    fn double_reflection(
        position: Vec3,
        tangent: Vec3,
        next_position: Vec3,
        next_tangent: Vec3,
    ) -> Mat3 {
        let v1 = next_position - position;
        let c1 = v1.length_squared();
        if c1 <= 1e-30 {
            return Mat3::IDENTITY;
        }
        let reflect = |v: Vec3, c: f32| {
            let k = 2.0 / c;
            Mat3::from_cols(
                Vec3::X - (k * v.x) * v,
                Vec3::Y - (k * v.y) * v,
                Vec3::Z - (k * v.z) * v,
            )
        };
        let first = reflect(v1, c1);
        let v2 = next_tangent - first * tangent;
        let c2 = v2.length_squared();
        if c2 <= 1e-8 {
            return first;
        }
        reflect(v2, c2) * first
    }

    fn points() -> Vec<Vec4> {
        vec![
            Vec4::new(0.0, 0.0, 0.0, 1.),
            Vec4::new(1.0, 2.0, 0.5, 1.),
            Vec4::new(2.0, -1.0, 1.0, 1.),
            Vec4::new(3.0, 3.0, 0.0, 1.),
            Vec4::new(4.0, 0.0, -1.0, 1.),
            Vec4::new(5.0, 2.0, 0.0, 1.),
            Vec4::new(6.0, 1.0, 2.0, 1.),
            Vec4::new(7.0, 4.0, 0.0, 1.),
        ]
    }

    fn curve() -> CubicNurbs {
        CubicNurbs::new(points(), clamped_uniform_knots(8))
    }

    /// The textbook definition of a B-Spline basis function.
    fn basis(i: usize, degree: usize, x: f32, knots: &[f32]) -> f32 {
        if degree == 0 {
            return (knots[i] <= x && x < knots[i + 1]) as u32 as f32;
        }
        let term = |numerator: f32, denominator: f32, basis: f32| {
            if denominator == 0.0 {
                0.0
            } else {
                numerator / denominator * basis
            }
        };
        term(
            x - knots[i],
            knots[i + degree] - knots[i],
            basis(i, degree - 1, x, knots),
        ) + term(
            knots[i + degree + 1] - x,
            knots[i + degree + 1] - knots[i + 1],
            basis(i + 1, degree - 1, x, knots),
        )
    }

    fn expected_point(points: &[Vec4], knots: &[f32], x: f32) -> Vec3 {
        let hom: Vec4 = points
            .iter()
            .enumerate()
            .map(|(i, point)| *point * basis(i, 3, x, knots))
            .sum();
        hom.xyz() / hom.w
    }

    /// The tangents read off the coefficients are the ones `evaluate` gives
    /// at both ends, for weighted curves too, and where the curve stands
    /// still at an end because a control point repeats.
    #[test]
    fn end_tangents_are_the_evaluated_ones() {
        let mut weighted = points();
        weighted[2] *= 3.0;
        weighted[5] *= 0.25;
        let mut repeated = points();
        repeated[1] = repeated[0];
        for points in [points(), weighted, repeated] {
            let curve = CubicNurbs::new(points, clamped_uniform_knots(8));
            for (index, segment) in curve.segments().iter().enumerate() {
                let (start, end) = segment.end_tangents();
                for (found, u) in [(start, 0.0), (end, 1.0)] {
                    let expected = segment.evaluate(u).2;
                    assert!(
                        found.distance(expected) < 1e-4,
                        "segment {index} at {u}: {found} != {expected}"
                    );
                }
            }
        }
    }

    /// Where control points meet at an end, the curve sets off to the next one which is
    /// somewhere else, and comes from the last one which was.
    #[test]
    fn a_curve_which_stands_still_heads_to_its_next_point() {
        let points = [
            Vec3::new(0.3, -1.0, 2.0),
            Vec3::new(1.0, 0.57, -0.23),
            Vec3::new(-0.7, 2.0, 1.1),
        ];
        // Which of the points the four control points are at.
        for (at, from, to) in [
            ([0, 0, 1, 2], (0, 1), (1, 2)),
            ([0, 1, 2, 2], (0, 1), (1, 2)),
            ([0, 0, 0, 1], (0, 1), (0, 1)),
            ([0, 1, 1, 1], (0, 1), (0, 1)),
        ] {
            let mut weight = 0.7;
            let control = at.map(|at| {
                weight *= 1.3;
                (points[at] * weight).extend(weight)
            });
            let control = control.to_vec();
            let curve = CubicNurbs::new(control, clamped_uniform_knots(4));
            let segment = &curve.segments()[0];
            let heads = |(from, to): (usize, usize)| (points[to] - points[from]).normalize();
            let short = 1.0 - f32::EPSILON / 2.0;
            for (u, expected) in [(0.0, heads(from)), (short, heads(to)), (1.0, heads(to))] {
                let found = segment.evaluate(u).2;
                assert!(
                    found.distance(expected) < 1e-3,
                    "{at:?} at {u}: {found} != {expected}"
                );
            }
        }
    }

    /// At any angle, from a direction of any length: the same as turning by the
    /// quaternion, once what is along the tangent is taken out.
    #[test]
    fn a_normal_is_carried_by_the_shortest_rotation() {
        for from in [Vec3::X, Vec3::NEG_Z, Vec3::new(0.3, -0.8, 0.5).normalize()] {
            let (across, axis) = from.any_orthonormal_pair();
            let normal = (across * 0.8 + axis * 0.6).normalize();
            for degrees in [0.0f32, 0.01, 30.0, 90.0, 150.0, 175.0] {
                let turn = Quat::from_axis_angle(axis, degrees.to_radians());
                let tangent = turn * from;
                for long in [1e-3, 1.0, 1e3] {
                    let found =
                        carried(((from * long).into(), long), tangent.into(), normal.into());
                    let found = Vec3::from(found).reject_from_normalized(tangent);
                    assert!(
                        found.distance(turn * normal) < 1e-4,
                        "{from} by {degrees} degrees: {found} != {}",
                        turn * normal
                    );
                }
            }
            // Half a turn can go about any axis across, also about the normal.
            assert_eq!(
                carried((from.into(), 1.0), (-from).into(), normal.into()),
                normal.into()
            );
        }
        // A curve which stands still heads nowhere, and turns nothing.
        let normal = Vec3A::new(0.2, 0.7, -1.1);
        assert_eq!(carried((Vec3A::ZERO, 1.0), Vec3A::ZERO, normal), normal);
    }

    /// Segments of curves which are weighted, tiny, a point or stand still at
    /// their ends, against walking over them a sample at a time.
    #[test]
    fn samples_made_together_are_the_ones_made_alone() {
        let mut weighted = points();
        weighted[2] *= 3.0;
        weighted[5] *= 0.25;
        let mut repeated = points();
        repeated[1] = repeated[0];
        repeated[2] = repeated[0];
        let sized = |size: f32| -> Vec<Vec4> {
            points()
                .iter()
                .map(|point| (point.xyz() * size).extend(1.0))
                .collect()
        };
        let knots = clamped_uniform_knots(8);
        for points in [points(), weighted, repeated, sized(1e-3), sized(0.0)] {
            for span in spans(points.len(), &knots) {
                let (local, _) = local_span_segment(&points, &knots, span);
                let at = |step: u32| local.evaluate(step as f32 / RMF_STEPS as f32);
                let mut transport = Mat3::IDENTITY;
                for step in 0..RMF_STEPS {
                    let ((from, _, tangent), (to, _, next)) = (at(step), at(step + 1));
                    transport = double_reflection(from, tangent, to, next) * transport;
                }
                let length: f32 = (0..5)
                    .map(|i| {
                        let u = 0.5 * (GAUSS_NODES[i] + 1.0);
                        0.5 * GAUSS_WEIGHTS[i] * local.evaluate(u).1.length()
                    })
                    .sum();

                let made = UnjoinedSegment::new(&points, &knots, span);
                let start = Vec3::from_array(made.start_tangent);
                let expected = transport * start_normal(start);
                assert!(
                    Vec3::from_array(made.end_normal).distance(expected) < 1e-4,
                    "span {span}"
                );
                assert!((made.length - length).abs() <= 1e-5 * length, "span {span}");
                for (found, step) in [(made.start_tangent, 0), (made.end_tangent, RMF_STEPS)] {
                    assert!(Vec3::from_array(found).distance(heads(at(step).2)) < 1e-5);
                }
            }
        }
    }

    /// The pose at either end of a segment has the normal it keeps, so
    /// where two segments meet their poses agree.
    #[test]
    fn poses_start_and_end_at_the_kept_normals() {
        let curve = curve();
        let segments = curve.segments();
        for (index, segment) in segments.iter().enumerate() {
            let start = segment.pose(0.0).normal;
            let end = segment.pose(1.0).normal;
            assert!(
                start.distance(Vec3::from_array(segment.rmf_start_normal)) < 1e-4,
                "segment {index}"
            );
            assert!(
                end.distance(Vec3::from_array(segment.rmf_end_normal)) < 1e-4,
                "segment {index}"
            );
            if let Some(next) = segments.get(index + 1) {
                assert!(
                    end.distance(next.pose(0.0).normal) < 1e-4,
                    "between {index} and the next"
                );
            }
        }
    }

    #[test]
    fn knots_are_clamped_and_uniform() {
        assert_eq!(
            clamped_uniform_knots(6),
            [0., 0., 0., 0., 1. / 3., 2. / 3., 1., 1., 1., 1.]
        );
    }

    #[test]
    fn segments_match_the_basis_functions() {
        let knots = clamped_uniform_knots(8);
        let curve = curve();
        assert_eq!(curve.segments().len(), 5);

        for (index, segment) in curve.segments().iter().enumerate() {
            for step in 0..10 {
                let u = step as f32 / 10.0;
                let x = knots[3 + index] + u * (knots[4 + index] - knots[3 + index]);
                let expected = expected_point(&points(), &knots, x);
                let found = segment.evaluate(u).0;
                assert!(
                    found.distance(expected) < 1e-4,
                    "segment {index} at {u}: {found} != {expected}"
                );
            }
        }
    }

    #[test]
    fn weights_scale_out() {
        let heavy: Vec<_> = points().iter().map(|point| *point * 2.0).collect();
        let heavy = CubicNurbs::new(heavy, clamped_uniform_knots(8));
        let curve = curve();
        for step in 0..=20 {
            let t = step as f32 / 20.0;
            assert!(heavy.evaluate(t).distance(curve.evaluate(t)) < 1e-4);
        }
    }

    #[test]
    fn the_curve_starts_and_ends_at_its_outer_points() {
        let curve = curve();
        assert!(curve.evaluate(0.0).distance(Vec3::ZERO) < 1e-5);
        assert!(curve.evaluate(1.0).distance(Vec3::new(7.0, 4.0, 0.0)) < 1e-4);
    }

    #[test]
    fn lengths_of_a_straight_line() {
        let line = (0..6).map(|i| Vec4::new(i as f32 * 2.0, 0.0, 0.0, 1.0));
        let line = CubicNurbs::new(line.collect(), clamped_uniform_knots(6));

        assert!((line.length() - 10.0).abs() < 1e-3);
        let cumulative: Vec<_> = line
            .segments()
            .iter()
            .map(|segment| segment.cumulative_length())
            .collect();
        assert!(cumulative.is_sorted());

        let middle = line.evaluate(line.t_at_distance(5.0));
        assert!(middle.distance(Vec3::new(5.0, 0.0, 0.0)) < 1e-3);
    }

    #[test]
    fn equidistant_samples_are_equidistant_along_the_curve() {
        let curve = curve();
        let samples = curve.sample_equidistant(9);
        assert!(samples[0].position.distance(curve.evaluate(0.0)) < 1e-4);
        assert!(samples[8].position.distance(curve.evaluate(1.0)) < 1e-3);

        let step = curve.length() / 8.0;
        for i in 0..9 {
            let t = curve.t_at_distance(i as f32 * step);
            let (index, u) = locate(curve.segments().len(), t);
            let segment = &curve.segments()[index];
            let distance = segment.cumulative_length() - segment.length() + segment.length_until(u);
            assert!((distance - i as f32 * step).abs() < 1e-2 * curve.length());
        }
    }

    #[test]
    fn poses_are_orthonormal_and_continuous() {
        let curve = curve();
        for segment in curve.segments() {
            for step in 0..=16 {
                let pose = segment.pose(step as f32 / 16.0);
                assert!((pose.normal.length() - 1.0).abs() < 1e-4);
                assert!(pose.normal.dot(pose.tangent).abs() < 1e-4);
                assert!(pose.binormal.distance(pose.tangent.cross(pose.normal)) < 1e-4);
            }
        }
        for pair in curve.segments().windows(2) {
            let (end, start) = (pair[0].pose(1.0), pair[1].pose(0.0));
            assert!(end.position.distance(start.position) < 1e-4);
            assert!(end.normal.distance(start.normal) < 1e-3);
        }
    }

    #[test]
    fn interpolated_poses_stay_close_to_the_walked_ones() {
        let curve = curve();
        let mut worst: f32 = 0.0;
        for segment in curve.segments() {
            let (mut position, _, mut tangent) = segment.evaluate(0.0);
            let mut normal = segment.pose(0.0).normal;
            for step in 1..=RMF_STEPS {
                let u = step as f32 / RMF_STEPS as f32;
                let (next_position, _, next_tangent) = segment.evaluate(u);
                normal = double_reflection(position, tangent, next_position, next_tangent) * normal;
                (position, tangent) = (next_position, next_tangent);
                worst = worst.max(normal.angle_between(segment.pose(u).normal));
            }
        }
        assert!(worst.to_degrees() < 8.0, "{} degrees", worst.to_degrees());
    }

    #[test]
    fn a_flat_curve_keeps_its_normal_in_the_plane() {
        let flat: Vec<_> = points()
            .iter()
            .map(|point| Vec4::new(point.x, point.y, 0.0, 1.0))
            .collect();
        let flat = CubicNurbs::new(flat, clamped_uniform_knots(8));
        for step in 0..=50 {
            assert!(flat.pose(step as f32 / 50.0).normal.z.abs() < 1e-3);
        }
    }

    #[test]
    fn repeated_knots_make_a_corner() {
        // A knot of full multiplicity splits the curve into two Béziers.
        let knots = vec![0., 0., 0., 0., 0.5, 0.5, 0.5, 1., 1., 1., 1.];
        let corner = CubicNurbs::new(points()[..7].to_vec(), knots);
        assert_eq!(corner.segments().len(), 2);
        assert!(corner.evaluate(0.5).distance(points()[3].xyz()) < 1e-4);

        let (end, start) = (
            corner.segments()[0].pose(1.0),
            corner.segments()[1].pose(0.0),
        );
        assert!(start.normal.dot(start.tangent).abs() < 1e-4);
        assert!(end.normal.dot(end.tangent).abs() < 1e-4);
    }

    #[test]
    fn a_moved_curve_is_the_same_curve_somewhere_else() {
        let offset = Vec3::new(1.0, -2.0, 3.0);
        let weighted: Vec<_> = points()
            .iter()
            .enumerate()
            .map(|(i, point)| *point * (1.0 + i as f32 * 0.3))
            .collect();
        let curve = CubicNurbs::new(weighted, clamped_uniform_knots(8));
        for segment in curve.segments() {
            let moved = segment.translated(offset);
            for step in 0..=8 {
                let u = step as f32 / 8.0;
                assert!((moved.evaluate(u).0 - segment.evaluate(u).0 - offset).length() < 1e-4);
                assert!(moved.pose(u).normal.distance(segment.pose(u).normal) < 1e-4);
            }
            assert_eq!(moved.length(), segment.length());
        }
    }

    #[test]
    fn nonsense_is_not_a_curve() {
        assert!(extract_segments(&points()[..3], &[0.0; 7]).is_empty());
        assert!(extract_segments(&points(), &[0.0; 5]).is_empty());
    }
}
