//! The curve functionality as nodes of a graph.

use bytemuck::{Pod, Zeroable};

use crate::bounds;
use crate::parallel::{self, per_group};
use glam::{Vec3, Vec4};
use oneiroi_core::{
    cost::{self, ElementCost, Work},
    node::{
        DeviceCaps, Drawable, GenericPort, GpuKernel, GpuOutput, GpuStage, Inputs, Known, NodeDef,
        NodeRegistry, Outputs, PortDecl, Topology,
    },
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar},
};

use super::nurbs::{
    CurveSegment, Pose, RUN, SegmentRun, UnjoinedSegment, clamped_uniform_knots, extract_segments,
    spans,
};

impl DataType for Pose {
    // Part of the ids of nodes in saved graphs.
    const NAME: &'static str = "evaluated_frame";
    const WGSL: &'static str = "Pose";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("position", FieldType::Vec3),
        Field::new("tangent", FieldType::Vec3),
        Field::new("normal", FieldType::Vec3),
        Field::new("binormal", FieldType::Vec3),
    ]);
}

describe_type! {
    /// A place on a curve: where it is, the direction the curve heads
    /// there, and its normal and binormal across. Poses along a curve
    /// twist as little as they can.
    Pose { label: "Pose", kind: Points }
}

/// A control point of a curve: where it is, and how strongly it pulls
/// the curve towards itself.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub struct ControlPoint {
    pub position: Vec3,
    /// The larger, the closer the curve comes to the point. `1` unless
    /// the curve is a circle or another conic.
    pub weight: f32,
}

impl ControlPoint {
    pub const fn new(position: Vec3, weight: f32) -> Self {
        Self { position, weight }
    }

    /// A point of weight `1`.
    pub const fn at(position: Vec3) -> Self {
        Self::new(position, 1.0)
    }

    /// The point in homogeneous coordinates, which the curve is made of:
    /// its position scaled by its weight, and the weight.
    pub fn homogeneous(self) -> Vec4 {
        (self.position * self.weight).extend(self.weight)
    }
}

impl From<Vec3> for ControlPoint {
    fn from(position: Vec3) -> Self {
        Self::at(position)
    }
}

/// `x`, `y` and `z` of the position, and the weight.
impl From<[f32; 4]> for ControlPoint {
    fn from([x, y, z, weight]: [f32; 4]) -> Self {
        Self::new(Vec3::new(x, y, z), weight)
    }
}

impl DataType for ControlPoint {
    const NAME: &'static str = "control_point";
    const WGSL: &'static str = "ControlPoint";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("position", FieldType::Vec3),
        Field::new("weight", FieldType::F32),
    ]);
}

describe_type! {
    /// A control point of a curve: its `position`, and its `weight`, the
    /// larger the closer the curve comes to it.
    ControlPoint { label: "Control point", kind: Points }
}

node! {
    /// A smooth curve through the pull of its control points. It is cubic: each
    /// of its segments follows four of the points.
    pub static NURBS = "curve.nurbs" {
        label: "NURBS Curve",
        category: "Curve",
        version: 4,
        inputs {
            /// The control points. The larger the weight of a point, the closer the
            /// curve comes to it. Use `1` for all of them unless the curve has to be
            /// a circle or another conic.
            port PortDecl::new::<ControlPoint>("points").required(), "Control points";
            /// Where on the curve each control point pulls, four more than there are
            /// points.
            ///
            /// Left empty, the curve starts at its first point, ends at its last, and
            /// its segments are spread evenly. A knot repeated three times makes a sharp
            /// corner.
            port PortDecl::new::<f32>("knots");
        }
        outputs {
            /// The curve.
            port PortDecl::new::<CurveSegment>("segments").required().one(), "Curve";
        }
        cpu: nurbs,
        bounds: nurbs_bounds,
        gpu: &[GpuKernel {
            wgsl: NURBS_WGSL,
            outputs: &[GpuOutput {
                entry: "nurbs_segment",
                len: |inputs| segment_counts(inputs).sum(),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // The knots.
            reads: &[1],
            accepts: Some(nurbs_accepts),
            examples: &[
                || nurbs_example(&[9], &[]),
                || nurbs_example(&[7], &[&[0., 0., 0., 0., 0.3, 0.3, 0.3, 0.6, 1., 1., 1.]]),
                || nurbs_example(&[6], &[&clamped_uniform_knots(6)]),
                // Too few points for a curve, and knots which do not fit.
                || nurbs_example(&[3], &[&clamped_uniform_knots(3)]),
                || nurbs_example(&[6], &[&[0.0; 4]]),
                // Joined with runs, and without but more than one at a time.
                || nurbs_example(&[200], &[]),
                || nurbs_example(&[60], &[]),
                || {
                    let line: Vec<ControlPoint> = (0..6).map(|i| ControlPoint::at(Vec3::X * i as f32)).collect();
                    vec![bytemuck::cast_slice(&line).to_vec(), Vec::new()]
                },
                // Stays at a point for more than a segment, and goes on another way.
                || {
                    let stops = [0, 1, 2, 3, 4, 4, 4, 4, 4, 5, 6, 7, 8];
                    let points: Vec<ControlPoint> = stops
                        .iter()
                        .map(|&i| ControlPoint::at(Vec3::new((i % 3) as f32, i as f32, (i * i % 5) as f32)))
                        .collect();
                    vec![bytemuck::cast_slice(&points).to_vec(), Vec::new()]
                },
            ],
            work: nurbs_work,
            stages: NURBS_STAGES,
        }],
    }
}

/// [`NURBS`] for many curves at once, a group of points and of knots for
/// each, a group of segments for each curve. Not for the palette: it is
/// the batch the engine runs where it knows there are many, like the
/// benchmarks do. A curve takes the group of knots with its index, or the
/// last group if there are fewer.
pub static NURBS_BATCH: NodeDef = NodeDef {
    id: "curve.nurbs.batch",
    version: 2,
    inputs: &[
        PortDecl::new::<ControlPoint>("points").required().grouped(),
        PortDecl::new::<f32>("knots").grouped(),
    ],
    outputs: &[PortDecl::new::<CurveSegment>("segments").grouped()],
    cpu: nurbs,
    bounds: Some(nurbs_bounds),
    gpu: &[GpuKernel {
        wgsl: NURBS_WGSL,
        outputs: &[
            GpuOutput {
                entry: "nurbs_segment",
                len: |inputs| segment_counts(inputs).sum(),
                words: None,
            },
            GpuOutput {
                entry: "",
                len: |inputs| inputs.group_count(0) + 1,
                // Known from the knots, so the CPU has them right away.
                words: Some(|inputs| offsets(segment_counts(inputs))),
            },
        ],
        requires: DeviceCaps::NONE,
        // The knots, and where the points and the knots of each curve start.
        reads: &[1, 2, 3],
        accepts: Some(nurbs_accepts),
        examples: &[
            || nurbs_batch_example(&[9, 5], &[]),
            || {
                let uniform: Vec<f32> = (0..10).map(|k| k as f32 / 9.0).collect();
                nurbs_batch_example(&[6, 6], &[&clamped_uniform_knots(6), &uniform])
            },
            // No curve of 3 points, then knots which do not fit and ones
            // which do.
            || {
                nurbs_batch_example(
                    &[3, 6, 5],
                    &[
                        &clamped_uniform_knots(3),
                        &[0.0; 4],
                        &clamped_uniform_knots(5),
                    ],
                )
            },
            || nurbs_batch_example(&[200, 3, 120], &[]),
        ],
        work: nurbs_work,
        stages: NURBS_STAGES,
    }],
};

const NURBS_WGSL: &str = concat!(
    include_str!("curve.wgsl"),
    "const NURBS_RUN: u32 = 16u;\n",
    include_str!("nurbs.wgsl")
);

/// A curve stays between its control points as long as all of them pull.
fn nurbs_bounds(known: &Known<'_>) -> Option<Bounds> {
    let points = known.get::<ControlPoint>(0);
    // Points which are only on the GPU were made of vectors or poses, or their node
    // has no box for them.
    let pulls = points.is_none_or(|points| points.iter().all(|point| point.weight > 0.0));
    pulls.then(|| bounds::given(known, 0))?
}

/// A segment on the device goes over its curve before it, a run at a time.
fn nurbs_work(inputs: &Inputs<'_>, segments: usize) -> Work {
    Work {
        steps: segment_counts(inputs).max().unwrap_or(0).div_ceil(RUN) as u64,
        ..cost::measure(inputs, segments)
    }
}

/// Each segment joins the pieces of its curve before it, which is cheap but
/// still grows with the length of the curve.
fn nurbs_accepts(inputs: &Inputs<'_>) -> bool {
    (inputs.len(1) == 0 || !inputs.groups(1).is_empty())
        && segment_counts(inputs).all(|count| count <= MAX_GPU_SEGMENTS)
}

const NURBS_STAGES: &[GpuStage] = &[
    GpuStage {
        name: "starts",
        ty: u32::INFO,
        entry: "",
        len: |inputs| inputs.group_count(0) + 1,
        words: Some(|inputs| offsets(segment_counts(inputs))),
    },
    GpuStage {
        name: "spans",
        ty: u32::INFO,
        entry: "",
        len: |inputs| segment_counts(inputs).sum(),
        words: Some(span_words),
    },
    GpuStage {
        name: "unjoined",
        ty: UnjoinedSegment::INFO,
        entry: "unjoined_segment",
        len: |inputs| segment_counts(inputs).sum(),
        words: None,
    },
    GpuStage {
        name: "runs",
        ty: SegmentRun::INFO,
        entry: "nurbs_run",
        len: segment_runs,
        words: None,
    },
];

/// How many runs of segments are added up before joining. Without a long curve there are
/// none: the pass for them would cost more than it saves.
fn segment_runs(inputs: &Inputs<'_>) -> usize {
    let (longest, all) = segment_counts(inputs).fold((0, 0), |(longest, all), count| {
        (count.max(longest), all + count)
    });
    match longest > LONG_CURVE {
        true => all.div_ceil(RUN),
        false => 0,
    }
}

/// The most segments a curve has whose segments are joined without runs.
const LONG_CURVE: usize = 128;

/// The knot span of every segment of every curve.
fn span_words(inputs: &Inputs<'_>) -> Vec<u32> {
    let mut words = Vec::new();
    for curve in curve_spans(inputs) {
        match curve {
            CurveSpans::Uniform(points) => words.extend(3..points as u32),
            CurveSpans::Knots(points, knots) => {
                words.extend(spans(points, knots).map(|span| span as u32));
            }
            CurveSpans::None => {}
        }
    }
    words
}

/// Where each group starts, of groups this long, and where the last ends.
fn offsets(lengths: impl Iterator<Item = usize>) -> Vec<u32> {
    let mut offsets = vec![0];
    for len in lengths {
        offsets.push(offsets.last().unwrap() + len as u32);
    }
    offsets
}

/// Curves with more segments than this run on the CPU.
const MAX_GPU_SEGMENTS: usize = 4096;

/// The inputs of [`NURBS`] as words: a curve of as many `points`, with
/// `knots` or none at all.
fn nurbs_example(points: &[usize], knots: &[&[f32]]) -> Vec<Vec<u32>> {
    let mut words = nurbs_batch_example(points, knots);
    words.truncate(2);
    words
}

/// The inputs of [`NURBS_BATCH`] as words: curves with as many `points`
/// each, with a group of `knots` each or none at all.
fn nurbs_batch_example(points: &[usize], knots: &[&[f32]]) -> Vec<Vec<u32>> {
    let (points, offsets) = example_points(points);
    let points: Vec<ControlPoint> = points
        .iter()
        .map(|p| ControlPoint::new(p.truncate() / p.w, p.w))
        .collect();
    let mut knot_offsets = vec![0];
    let mut all = Vec::new();
    for group in knots {
        all.extend_from_slice(group);
        knot_offsets.push(all.len() as u32);
    }
    if knots.is_empty() {
        knot_offsets.clear();
    }
    vec![
        bytemuck::cast_slice(&points).to_vec(),
        bytemuck::cast_slice(&all).to_vec(),
        offsets,
        knot_offsets,
    ]
}

/// The knots of the curve of group `group` with `points` points.
fn curve_knots<'a>(
    points: usize,
    knots: &'a [f32],
    knot_groups: &[std::ops::Range<usize>],
    group: usize,
) -> std::borrow::Cow<'a, [f32]> {
    match knots.is_empty() {
        true => clamped_uniform_knots(points).into(),
        false => knots[knot_groups[group.min(knot_groups.len() - 1)].clone()].into(),
    }
}

/// The knot spans which become segments, of one curve.
enum CurveSpans<'a> {
    /// No knots of its own: clamped and uniform, so every span between
    /// the ends is a segment, of this many points.
    Uniform(usize),
    /// Knots of its own, for this many points.
    Knots(usize, &'a [f32]),
    /// No curve.
    None,
}

impl CurveSpans<'_> {
    fn count(&self) -> usize {
        match self {
            CurveSpans::Uniform(points) => points - 3,
            CurveSpans::Knots(points, knots) => spans(*points, knots).count(),
            CurveSpans::None => 0,
        }
    }
}

/// The spans of every curve, without making a knot vector for curves
/// which have none: that is asked for every call, and often.
fn curve_spans<'a>(inputs: &'a Inputs<'_>) -> impl Iterator<Item = CurveSpans<'a>> + 'a {
    let knots = inputs.get::<f32>(1);
    let knot_groups = inputs.groups(1);
    inputs
        .groups(0)
        .into_iter()
        .enumerate()
        .map(move |(group, curve)| {
            let points = curve.len();
            if points < 4 {
                return CurveSpans::None;
            }
            if knots.is_empty() {
                return CurveSpans::Uniform(points);
            }
            let knots = &knots[knot_groups[group.min(knot_groups.len() - 1)].clone()];
            match knots.len() == points + 4 {
                true => CurveSpans::Knots(points, knots),
                false => CurveSpans::None,
            }
        })
}

/// How many segments each curve gets, without making them.
fn segment_counts<'a>(inputs: &'a Inputs<'_>) -> impl Iterator<Item = usize> + 'a {
    curve_spans(inputs).map(|curve| curve.count())
}

fn nurbs(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<ControlPoint>(0);
    let knots = inputs.get::<f32>(1);
    let knot_groups = inputs.groups(1);

    let (segments, offsets) = per_group(
        inputs.tasks(),
        inputs.groups(0),
        ElementCost::Measure,
        std::ops::Range::len,
        |group, curve| {
            let points: Vec<_> = points[curve]
                .iter()
                .map(|point| point.homogeneous())
                .collect();
            let knots = curve_knots(points.len(), knots, &knot_groups, group);
            extract_segments(&points, &knots)
        },
    );
    outputs.set(0, &segments);
    outputs.set_groups(0, &offsets);
}

node! {
    /// Poses along every curve: where it is, where it heads and which way is
    /// up there. Where they are is told by the first of these which is given:
    ///
    /// - `t`: at these fractions of the length of the curve,
    /// - `spacing`: every `spacing` along the curve, starting at its start,
    /// - `count`: as many as `count`, from the start to the end, with the same
    ///   distance between them.
    ///
    /// Every place is measured along the curve, so the poses do not bunch up
    /// where its control points do.
    pub static SAMPLE_CURVE = "curve.sample" {
        label: "Sample Curve",
        category: "Curve",
        version: 4,
        inputs {
            /// The curve to put poses on.
            port PortDecl::new::<CurveSegment>("segments").required().one(), "Curve";
            /// How many poses, from the start of the curve to its end. Used only
            /// without `t` and `spacing`.
            port PortDecl::new::<u32>("count").with_default(&[32u32]).one() => Count;
            /// The distance between two poses along the curve, from its start. A
            /// longer curve gets more poses. `0` turns it off.
            port PortDecl::new::<f32>("spacing").with_default(&[0.0f32]).one() => Size;
            /// Where the poses are, as fractions of the length of the curve: `0` is
            /// its start, `1` its end.
            port PortDecl::new::<f32>("t"), "Positions" => Fraction;
        }
        outputs {
            /// The poses, from the start of the curve to its end.
            port PortDecl::new::<Pose>("frames"), "Poses";
        }
        cpu: sample_curve,
        bounds: bounds::as_given,
        gpu: &[GpuKernel {
            wgsl: SAMPLE_WGSL,
            outputs: &[GpuOutput {
                entry: "sample_curve_poses",
                len: |inputs| per_curve(inputs),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // The count and the spacing.
            reads: &[1, 2],
            accepts: Some(sample_accepts),
            examples: &[
                || sample_example(&[9], 8, 0.0, &[]),
                || sample_example(&[6], 3, 0.0, &[0.0, 0.25, 1.0, 1.5, -1.0]),
                || sample_example(&[4], 1, 0.0, &[]),
                || sample_example(&[5], 0, 0.0, &[]),
                || sample_example(&[7], 4, 0.5, &[]),
                || sample_example(&[0], 4, 0.0, &[]),
            ],
            work: cost::evaluate,
            stages: &[],
        }],
    }
}

/// [`SAMPLE_CURVE`] on many curves at once, a group of poses for each.
/// Not for the palette, see [`NURBS_BATCH`]. `t` is the same for every
/// curve.
pub static SAMPLE_CURVE_BATCH: NodeDef = NodeDef {
    id: "curve.sample.batch",
    version: 2,
    inputs: &[
        PortDecl::new::<CurveSegment>("segments")
            .required()
            .grouped(),
        PortDecl::new::<u32>("count").with_default(&[32u32]).one(),
        PortDecl::new::<f32>("spacing")
            .with_default(&[0.0f32])
            .one(),
        PortDecl::new::<f32>("t"),
    ],
    outputs: &[PortDecl::new::<Pose>("frames").grouped()],
    cpu: sample_curve,
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: SAMPLE_WGSL,
        outputs: &[
            GpuOutput {
                entry: "sample_curve_poses",
                len: |inputs| inputs.group_count(0) * per_curve(inputs),
                words: None,
            },
            GpuOutput {
                entry: "sample_curve_offsets",
                len: |inputs| inputs.group_count(0) + 1,
                words: Some(|inputs| {
                    offsets((0..inputs.group_count(0)).map(|_| per_curve(inputs)))
                }),
            },
        ],
        requires: DeviceCaps::NONE,
        // The count, the spacing and the offsets of the curves.
        reads: &[1, 2, 4],
        accepts: Some(sample_accepts),
        examples: &[
            || sample_batch_example(&[9, 5], 5, 0.0, &[]),
            || sample_batch_example(&[6, 4], 3, 0.0, &[0.0, 0.25, 1.0, 1.5, -1.0]),
            || sample_batch_example(&[7, 0], 4, 0.0, &[]),
        ],
        work: cost::evaluate,
        stages: &[],
    }],
};

const SAMPLE_WGSL: &str = concat!(include_str!("curve.wgsl"), include_str!("sample.wgsl"));

/// How many poses come of a spacing depends on how long the curves are,
/// which only the CPU knows before they are made.
fn sample_accepts(inputs: &Inputs<'_>) -> bool {
    inputs.value::<f32>(2) <= 0.0 && inputs.groups(0).iter().all(|curve| !curve.is_empty())
}

/// Control points of curves with as many `points` each, which bend in
/// every direction, and the offsets where each curve starts.
pub(crate) fn example_points(points: &[usize]) -> (Vec<Vec4>, Vec<u32>) {
    let mut all = Vec::new();
    let mut offsets = vec![0];
    for (curve, points) in points.iter().enumerate() {
        all.extend((0..*points).map(|i| {
            let t = i as f32 + curve as f32 * 0.3;
            Vec4::new(
                (t * 0.9).sin() * 2.0,
                t * 0.7,
                (t * 1.3).cos(),
                1.0 + t * 0.1,
            )
        }));
        offsets.push(all.len() as u32);
    }
    (all, offsets)
}

/// The segments of [`example_points`], and the offsets where the
/// segments of each curve start.
pub(crate) fn example_curves(points: &[usize]) -> (Vec<CurveSegment>, Vec<u32>) {
    let (all, point_offsets) = example_points(points);
    let mut segments = Vec::new();
    let mut offsets = vec![0];
    for curve in point_offsets.windows(2) {
        let points = &all[curve[0] as usize..curve[1] as usize];
        segments.extend(extract_segments(
            points,
            &clamped_uniform_knots(points.len()),
        ));
        offsets.push(segments.len() as u32);
    }
    (segments, offsets)
}

/// The inputs of [`SAMPLE_CURVE`] as words, along a curve of as many
/// `points`.
fn sample_example(points: &[usize], count: u32, spacing: f32, t: &[f32]) -> Vec<Vec<u32>> {
    let mut words = sample_batch_example(points, count, spacing, t);
    words.truncate(4);
    words
}

/// The inputs of [`SAMPLE_CURVE_BATCH`] as words, along curves of as many
/// `points` each.
fn sample_batch_example(points: &[usize], count: u32, spacing: f32, t: &[f32]) -> Vec<Vec<u32>> {
    let (segments, offsets) = example_curves(points);
    vec![
        bytemuck::cast_slice(&segments).to_vec(),
        vec![count],
        vec![spacing.to_bits()],
        bytemuck::cast_slice(t).to_vec(),
        offsets,
    ]
}

/// How many poses every curve gets unless they are spaced.
fn per_curve(inputs: &Inputs<'_>) -> usize {
    match inputs.len(3) {
        0 => inputs.value::<u32>(1) as usize,
        given => given,
    }
}

/// No more poses than these on a single curve, however small the spacing.
const MAX_SPACED: usize = 1 << 16;

fn sample_curve(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let segments = inputs.get::<CurveSegment>(0);
    let spacing = inputs.value::<f32>(2);
    let ts = inputs.get::<f32>(3);
    let per = per_curve(inputs);

    // As many poses as there will be, roughly, without finding them.
    let poses_of = |curve: &std::ops::Range<usize>| {
        let curve = &segments[curve.clone()];
        let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
            return 0;
        };
        let length = last.cumulative_length() - (first.cumulative_length() - first.length());
        match (ts.is_empty(), spacing > 0.0) {
            (false, _) => ts.len(),
            (true, true) => ((length / spacing) as usize + 1).min(MAX_SPACED),
            (true, false) => per,
        }
    };
    let (poses, offsets) = per_group(
        inputs.tasks(),
        inputs.groups(0),
        ElementCost::Evaluate,
        poses_of,
        |_, curve| {
            let curve = &segments[curve];
            let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
                return Vec::new();
            };
            let start = first.cumulative_length() - first.length();
            let length = last.cumulative_length() - start;
            let at = |distance: f32| pose_at(curve, distance);
            if !ts.is_empty() {
                ts.iter()
                    .map(|t| at(t.clamp(0.0, 1.0) * length + start))
                    .collect()
            } else if spacing > 0.0 {
                let count = ((length / spacing) as usize + 1).min(MAX_SPACED);
                (0..count).map(|i| at(i as f32 * spacing + start)).collect()
            } else {
                let fraction = |i: usize| match per {
                    0 | 1 => 0.0,
                    _ => i as f32 / (per - 1) as f32,
                };
                (0..per).map(|i| at(fraction(i) * length + start)).collect()
            }
        },
    );
    outputs.set(0, &poses);
    outputs.set_groups(0, &offsets);
}

/// The pose `distance` along the segments of a curve, measured as their
/// lengths are: from the start of the whole curve.
fn pose_at(curve: &[CurveSegment], distance: f32) -> Pose {
    let index = curve
        .partition_point(|segment| distance >= segment.cumulative_length())
        .min(curve.len() - 1);
    let segment = &curve[index];
    let local = distance - (segment.cumulative_length() - segment.length());
    segment.pose(segment.u_at_distance(local))
}

node! {
    /// The curves moved by an offset, without changing their shape.
    pub static TRANSLATE = "curve.translate" {
        label: "Translate Curve",
        category: "Curve",
        version: 2,
        inputs {
            /// The curves to move.
            port PortDecl::new::<CurveSegment>("segments").required().grouped(), "Curves";
            /// How far to move them, the same for every curve.
            port PortDecl::new::<Vec3>("offset").with_default(&[Vec3::ZERO]).one() => Length;
        }
        outputs {
            /// The moved curves, grouped like the ones which came in.
            port PortDecl::new::<CurveSegment>("segments").grouped_like(0), "Curves";
        }
        cpu: translate,
        bounds: |known| {
            let offset = known.value(1, Vec3::ZERO)?;
            Some(bounds::given(known, 0)?.plus(Bounds::around([offset])))
        },
        gpu: &[GpuKernel {
            wgsl: "
fn translate(index: u32) -> CurveSegment {
        var segment = in_segments(index);
        if (in_offset_len() == 0u) {
            return segment;
        }
        // The columns are homogeneous, so the offset scales with the weight.
        let offset = in_offset(0u);
        let m = segment.coefficients;
        segment.coefficients = mat4x4<f32>(
            m[0] + vec4<f32>(offset * m[0].w, 0.0),
            m[1] + vec4<f32>(offset * m[1].w, 0.0),
            m[2] + vec4<f32>(offset * m[2].w, 0.0),
            m[3] + vec4<f32>(offset * m[3].w, 0.0),
        );
        return segment;
}",
            outputs: &[GpuOutput {
                entry: "translate",
                len: |inputs| inputs.len(0),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[
                || translate_example(&[9, 5], Vec3::new(1.0, -2.0, 0.5)),
                || translate_example(&[6], Vec3::ZERO),
                || translate_example(&[], Vec3::X * 3.0),
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn translate_example(points: &[usize], offset: Vec3) -> Vec<Vec<u32>> {
    let (segments, offsets) = example_curves(points);
    vec![
        bytemuck::cast_slice(&segments).to_vec(),
        bytemuck::cast_slice(&[offset]).to_vec(),
        offsets,
    ]
}

fn translate(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let offset = inputs.value::<Vec3>(1);
    let segments = inputs.get::<CurveSegment>(0);
    let moved = outputs.alloc_unset::<CurveSegment>(0, segments.len());
    let tasks = inputs.tasks();
    let runs = parallel::even(
        segments.len(),
        parallel::chunks(tasks, segments.len(), segments.len(), ElementCost::Write),
    );
    let parts = parallel::cut(moved, runs.iter().map(ExactSizeIterator::len));
    parallel::run(
        tasks,
        parts.into_iter().zip(runs).collect(),
        |(moved, run)| {
            for (moved, segment) in moved.iter_mut().zip(&segments[run]) {
                *moved = segment.translated(offset);
            }
        },
    );
}

/// A sphere around the segments in `words`, found by looking at a few
/// points of each of them.
fn curve_bounds(words: &[u32]) -> Option<(Vec3, f32)> {
    const STEPS: usize = 8;

    let segments: &[CurveSegment] = bytemuck::try_cast_slice(words).ok()?;
    let points = segments.iter().flat_map(|segment| {
        (0..=STEPS).map(move |step| segment.evaluate(step as f32 / STEPS as f32).0)
    });
    let (min, max) = points.fold((Vec3::MAX, Vec3::MIN), |(min, max), point| {
        (min.min(point), max.max(point))
    });
    (min.x <= max.x).then(|| ((min + max) * 0.5, (max - min).length() * 0.5))
}

generic_node! {
    /// Poses at points, each where its point is and not turned at all: its
    /// tangent along `z`, its normal along `x` and its binormal along `y`.
    ///
    /// Points linked to a port which takes poses go through this on their own,
    /// so shapes can be put onto any points.
    pub static TO_POSES = "curve.to_frames" {
        label: "Points to Poses",
        category: "Curve",
        inputs {
            /// The points.
            port GenericPort::exact::<Vec3>("points").required();
        }
        outputs {
            /// A pose at each point.
            port GenericPort::exact::<Pose>("frames"), "Poses";
        }
    }
}

/// The only variant of [`TO_POSES`].
static TO_POSES_VEC3: NodeDef = NodeDef {
    id: "curve.to_frames<vec3>",
    version: 1,
    inputs: &[PortDecl::new::<Vec3>("points").required()],
    outputs: &[PortDecl::new::<Pose>("frames").follows(&[0])],
    cpu: to_poses,
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: "
fn to_pose(index: u32) -> Pose {
    return Pose(in_points(index), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0));
}",
        outputs: &[GpuOutput {
            entry: "to_pose",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || vec![bytemuck::cast_slice(&[Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO]).to_vec()],
            || vec![Vec::new()],
        ],
        work: cost::write,
        stages: &[],
    }],
};

generic_node! {
    /// Where poses are, without which way they are turned.
    ///
    /// Poses linked to a port which takes vectors go through this on their
    /// own.
    pub static TO_POINTS = "curve.to_points" {
        label: "Poses to Points",
        category: "Curve",
        inputs {
            /// The poses.
            port GenericPort::exact::<Pose>("frames").required(), "Poses";
        }
        outputs {
            /// The point of each pose.
            port GenericPort::exact::<Vec3>("points");
        }
    }
}

/// The only variant of [`TO_POINTS`].
static TO_POINTS_POSE: NodeDef = NodeDef {
    id: "curve.to_points<evaluated_frame>",
    version: 1,
    inputs: &[PortDecl::new::<Pose>("frames").required()],
    outputs: &[PortDecl::new::<Vec3>("points").follows(&[0])],
    cpu: |inputs, outputs| {
        let poses = inputs.get::<Pose>(0);
        let points: Vec<Vec3> = poses.iter().map(|pose| pose.position).collect();
        outputs.set(0, &points);
    },
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: "fn to_point(index: u32) -> vec3<f32> { return in_frames(index).position; }",
        outputs: &[GpuOutput {
            entry: "to_point",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[|| vec![example_poses()], || vec![Vec::new()]],
        work: cost::write,
        stages: &[],
    }],
};

generic_node! {
    /// Control points of weight `1` at points, which pull a curve as strongly
    /// as each other.
    ///
    /// Points linked to the control points of a NURBS Curve go through this
    /// on their own.
    pub static TO_CONTROL_POINTS = "curve.to_control_points" {
        label: "Points to Control Points",
        category: "Curve",
        inputs {
            /// Vectors, or poses.
            port GenericPort::implementing("points", LOCATED).required();
        }
        outputs {
            /// A control point at each.
            port GenericPort::exact::<ControlPoint>("control_points");
        }
    }
}

describe_trait! {
    /// Something which is at a place: a vector or a pose.
    pub const LOCATED = "located" { kinds: [Points] }
}

/// [`TO_CONTROL_POINTS`] of vectors.
static TO_CONTROL_POINTS_VEC3: NodeDef = NodeDef {
    id: "curve.to_control_points<vec3>",
    version: 1,
    inputs: &[PortDecl::new::<Vec3>("points").required()],
    outputs: &[PortDecl::new::<ControlPoint>("control_points").follows(&[0])],
    cpu: |inputs, outputs| {
        let points = inputs.get::<Vec3>(0);
        let points: Vec<_> = points
            .iter()
            .map(|point| ControlPoint::at(*point))
            .collect();
        outputs.set(0, &points);
    },
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: "
fn to_control_point(index: u32) -> ControlPoint {
    return ControlPoint(in_points(index), 1.0);
}",
        outputs: &[GpuOutput {
            entry: "to_control_point",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || vec![bytemuck::cast_slice(&[Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO]).to_vec()],
            || vec![Vec::new()],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`TO_CONTROL_POINTS`] of poses.
static TO_CONTROL_POINTS_POSE: NodeDef = NodeDef {
    id: "curve.to_control_points<evaluated_frame>",
    version: 1,
    inputs: &[PortDecl::new::<Pose>("points").required()],
    outputs: &[PortDecl::new::<ControlPoint>("control_points").follows(&[0])],
    cpu: |inputs, outputs| {
        let poses = inputs.get::<Pose>(0);
        let points: Vec<_> = poses
            .iter()
            .map(|pose| ControlPoint::at(pose.position))
            .collect();
        outputs.set(0, &points);
    },
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: "
fn to_control_point(index: u32) -> ControlPoint {
    return ControlPoint(in_points(index).position, 1.0);
}",
        outputs: &[GpuOutput {
            entry: "to_control_point",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[|| vec![example_poses()], || vec![Vec::new()]],
        work: cost::write,
        stages: &[],
    }],
};

/// Two poses as words, to compare kernels with.
fn example_poses() -> Vec<u32> {
    let poses = [Vec3::new(1.0, 2.0, 3.0), Vec3::NEG_Y].map(Pose::at);
    bytemuck::cast_slice(&poses).to_vec()
}

impl Pose {
    /// The pose at `position` which is not turned, see [`TO_POSES`].
    pub fn at(position: Vec3) -> Self {
        Pose {
            position,
            tangent: Vec3::Z,
            normal: Vec3::X,
            binormal: Vec3::Y,
        }
    }
}

fn to_poses(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let poses: Vec<_> = inputs
        .get::<Vec3>(0)
        .iter()
        .map(|point| Pose::at(*point))
        .collect();
    outputs.set(0, &poses);
}

pub fn register(registry: &mut NodeRegistry) {
    // A curve can be looked at as it is: a line through its segments.
    registry.register_drawable(Drawable {
        ty: CurveSegment::INFO,
        topology: Topology::Line,
        wgsl: concat!(include_str!("curve.wgsl"), include_str!("curve_line.wgsl")),
        bounds: curve_bounds,
        detail: |_| None,
        quad: |_| None,
        split: false,
        meters: false,
        scatter: None,
        placed: false,
    });
    registry.register_drawable(crate::primitive::CIRCLE_LINE);

    registry.register(&NURBS);
    registry.register(&SAMPLE_CURVE);
    // The batches the engine runs where it knows there are many.
    for batch in [&NURBS_BATCH, &SAMPLE_CURVE_BATCH] {
        registry.register(batch);
        registry.hide(batch.id);
    }
    registry.register(&TRANSLATE);
    registry.register_variant(&TO_POSES, &TO_POSES_VEC3);
    registry.add_conversion(&TO_POSES);
    registry.register_variant(&TO_POINTS, &TO_POINTS_POSE);
    registry.add_conversion(&TO_POINTS);
    registry.register_variant(&TO_CONTROL_POINTS, &TO_CONTROL_POINTS_VEC3);
    registry.register_variant(&TO_CONTROL_POINTS, &TO_CONTROL_POINTS_POSE);
    registry.add_conversion(&TO_CONTROL_POINTS);
    // Links do these on their own, nobody has to place them.
    registry.hide(TO_POSES.id);
    registry.hide(TO_POINTS.id);
    registry.hide(TO_CONTROL_POINTS.id);
    registry.register(&crate::primitive::CIRCLE);
    super::register_profile::<crate::primitive::Circle>(registry);
    super::register_profile::<CurveSegment>(registry);
    super::shapes::register(registry);
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{
        compute::{Memory, compute},
        engine::Engine,
        program::ProgramBuilder,
    };

    use super::*;
    use crate::curve::nurbs::{CubicNurbs, clamped_uniform_knots};

    #[test]
    fn a_run_is_as_long_on_the_gpu() {
        assert!(NURBS_WGSL.contains(&format!("const NURBS_RUN: u32 = {RUN}u;")));
        let steps = crate::curve::nurbs::RMF_STEPS;
        assert!(NURBS_WGSL.contains(&format!("const NURBS_STEPS: u32 = {steps}u;")));
    }

    fn points() -> Vec<ControlPoint> {
        [
            [0.0, 0.0, 0.0, 1.],
            [1.0, 2.0, 0.5, 1.],
            [2.0, -1.0, 1.0, 1.],
            [3.0, 3.0, 0.0, 1.],
            [4.0, 0.0, -1.0, 1.],
            [5.0, 2.0, 0.0, 1.],
        ]
        .map(ControlPoint::from)
        .into()
    }

    /// The control points are exposed, the knots are fixed. Poses by
    /// count and at a few places.
    fn program() -> oneiroi_core::program::Program {
        let mut b = ProgramBuilder::new("tube spine");
        let points = b.param("points", &points());
        let count = b.param_one_of::<u32>("count", 8);
        let knots = b.constant(&clamped_uniform_knots(6));
        let no_spacing = b.constant::<f32>(&[0.0]);
        let no_ts = b.constant::<f32>(&[]);
        let ts = b.constant::<f32>(&[0.0, 0.5, 1.0]);

        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let poses = b
            .node(&SAMPLE_CURVE, &[segments, count, no_spacing, no_ts])
            .unwrap()[0];
        let at = b
            .node(&SAMPLE_CURVE, &[segments, count, no_spacing, ts])
            .unwrap()[0];
        b.output("frames", poses);
        b.output("at", at);
        b.finish()
    }

    fn curve() -> CubicNurbs {
        CubicNurbs::new(
            points()
                .into_iter()
                .map(ControlPoint::homogeneous)
                .collect(),
            clamped_uniform_knots(6),
        )
    }

    fn close(a: Pose, b: Pose) -> bool {
        a.position.distance(b.position) < 1e-4 && a.tangent.distance(b.tangent) < 1e-4
    }

    #[test]
    fn the_graph_matches_the_direct_api() {
        let mut engine = Engine::default();
        let id = engine.add_program(program());
        let mut instance = engine.instantiate(id);
        assert_eq!(engine.evaluate([&mut instance]), 3);
        let curve = curve();

        // Places are measured along the curve, the same as the curve does.
        let at = engine.read::<Pose>(&instance, "at").unwrap();
        let length = curve.length();
        for (pose, t) in at.iter().zip([0.0, 0.5, 1.0]) {
            let expected = curve.pose(curve.t_at_distance(t * length));
            assert!(close(*pose, expected), "{t}");
        }

        let poses = engine.read::<Pose>(&instance, "frames").unwrap();
        let expected = curve.sample_equidistant(8);
        assert_eq!(poses.len(), 8);
        for (pose, expected) in poses.iter().zip(expected) {
            assert!(close(*pose, expected));
        }
    }

    #[test]
    fn poses_can_be_spaced() {
        let mut b = ProgramBuilder::new("spaced");
        let points = b.param("points", &points());
        let knots = b.constant(&clamped_uniform_knots(6));
        let count = b.constant::<u32>(&[8]);
        let spacing = b.param_one_of::<f32>("spacing", 0.5);
        let no_ts = b.constant::<f32>(&[]);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let poses = b
            .node(&SAMPLE_CURVE, &[segments, count, spacing, no_ts])
            .unwrap()[0];
        b.output("frames", poses);

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);

        let length = curve().length();
        let poses = engine.read::<Pose>(&instance, "frames").unwrap();
        assert_eq!(poses.len(), (length / 0.5) as usize + 1);
        // Along a single curve, so no groups.
        assert_eq!(engine.groups(&instance, "frames"), None);
        // Neighbours are about as far apart as asked, a bit less where the
        // curve bends between them.
        for pair in poses.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let distance = a.position.distance(b.position);
            assert!(distance <= 0.5 + 1e-3 && distance > 0.4, "{distance}");
        }
    }

    #[test]
    fn the_curve_is_only_rebuilt_when_its_points_change() {
        let mut engine = Engine::default();
        let id = engine.add_program(program());
        let mut a = engine.instantiate(id);
        let mut b = engine.instantiate(id);
        engine.set_param(&mut b, "count", &[16u32]).unwrap();

        // Both share the segments, b samples them anew.
        assert_eq!(engine.evaluate([&mut a, &mut b]), 3 + 2);

        let mut moved = points();
        moved[2].position.y = 4.0;
        engine.set_param(&mut a, "points", &moved).unwrap();
        assert_eq!(engine.evaluate([&mut a, &mut b]), 3);
    }

    #[test]
    fn invalid_curves_are_empty_instead_of_a_panic() {
        let mut engine = Engine::default();
        let id = engine.add_program(program());
        let mut instance = engine.instantiate(id);
        engine
            .set_param(&mut instance, "points", &points()[..3])
            .unwrap();
        engine.evaluate([&mut instance]);

        assert_eq!(engine.read::<Pose>(&instance, "frames"), Some(&[][..]));
        assert_eq!(engine.read::<Pose>(&instance, "at"), Some(&[][..]));
    }

    #[test]
    fn gpu_kernels_compile() {
        let mut registry = NodeRegistry::new();
        crate::register(&mut registry);
        let mut checked = 0;
        for node in registry.iter() {
            for kernel in node.gpu {
                for memory in [Memory::Pages, Memory::Arena] {
                    compute(node, kernel, memory).unwrap_or_else(|e| panic!("{e}"));
                }
                checked += 1;
            }
        }
        // 32 before NURBS surfaces, which add Revolve, Loft, and Instance on
        // Points, Transform both ways and Realize for their patches. Each of
        // the 6 primitives has its node, the same 5 and To NURBS Surface.
        // Polyline came later, then Distribute Points for each of the 9
        // surfaces and Reference on Points of each of the 11 shapes on them,
        // and Separate XYZ, Mix and Noise of lists. Then what links do on
        // their own: points of poses, control points of vectors and of
        // poses, and the curve of placed circles. Then points on a line, a
        // grid and a circle, Random Value, and Map Range, Vector Math and
        // Distance of lists.
        assert_eq!(
            checked,
            32 + 2 + 5 + 6 * (1 + 5 + 1) + 1 + 9 * (1 + 11) + 3 + 4 + 3 + 4
        );
    }

    #[test]
    fn every_node_is_registered_once() {
        let mut registry = NodeRegistry::new();
        crate::register(&mut registry);
        crate::register(&mut registry);
        // 8 nodes of curves and the batches of 2 of them, poses of points,
        // a curve of each of the 2 outlines, a mesh for each of the 2
        // surfaces, a sweep and its batch for each of the 2 profiles and 4
        // values. For each of the 4 shapes Reference on Points and
        // Transform, given the shape or references to it, and Realize for
        // the 3 which can be copied. And for NURBS surfaces Arc, Revolve,
        // Loft, a mesh, Reference on Points and Transform both ways, and
        // Realize. And for each of the 6 primitives its node, a mesh, the
        // same 5 as well and To NURBS Surface. And for each of the 9
        // surfaces Distribute Points, and Reference on Points of each of the
        // 11 shapes on its points. Math, Combine XYZ, Separate XYZ, Mix and
        // Noise come of lists and per pixel, which adds 8 values, and there
        // are 7 inputs of materials, Material Output, Standard Material,
        // Image Texture, Triplanar Texture and Set Material for each of the
        // 121 types which can be drawn. The conversions which only links use
        // are points of poses, control points of 2 types, the curve of placed
        // circles, whole numbers and numbers of them. Points come on 3 simple
        // shapes, and of values there are Random Value, and Map Range, Vector
        // Math and Distance of lists and per pixel.
        assert_eq!(
            registry.iter().count(),
            6 + 22
                + 4 * 4
                + 3
                + 3
                + 1
                + 4
                + 1
                + 6 * (1 + 1 + 5 + 1)
                + 9 * (1 + 11)
                + 8
                + 7
                + 1
                + 1
                + 1
                + 1
                + 3
                + (1 + 3 * 2)
                + (10 + 12 + 9 * 11)
        );
        assert!(registry.get("curve.nurbs").is_some());
    }
}
