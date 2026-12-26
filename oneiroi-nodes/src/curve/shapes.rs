//! Curves made from a few numbers: lines, polylines, and the curves of
//! circles and rectangles. They are all NURBS curves like any other, so
//! everything which takes a curve takes them.

use std::f32::consts::FRAC_1_SQRT_2;

use glam::{Vec2, Vec3, Vec4};
use oneiroi_core::{
    cost::{self, Work},
    node::{
        DeviceCaps, GenericPort, GpuKernel, GpuOutput, GpuStage, Inputs, NodeDef, NodeRegistry,
        Outputs, PortDecl,
    },
    types::{DataType, ReferenceTotal},
    wgsl,
    wgsl::{ROTATE_WGSL, SIMILARITY_WGSL},
};

use super::nurbs::{CurveSegment, extract_segments, polyline_edges, polyline_segments};
use crate::{
    bounds,
    generic::variant,
    primitive::{Circle, Rectangle},
    reference::{Placement, Shape, many_references_example, references_example},
};

/// Cubic Bézier pieces, each its four homogeneous control points, as the
/// segments of one curve: every piece becomes a segment of its own, so
/// where two of them meet at an angle the curve has a sharp corner.
pub(crate) fn beziers_to_curve(beziers: &[[Vec4; 4]]) -> Vec<CurveSegment> {
    let Some(first) = beziers.first() else {
        return Vec::new();
    };
    let mut points = vec![first[0]];
    let mut knots = vec![0.0; 4];
    for (index, bezier) in beziers.iter().enumerate() {
        points.extend_from_slice(&bezier[1..]);
        // Every knot between two pieces three times: they only share the
        // point where they meet.
        let knot = (index + 1) as f32;
        let times = if index + 1 == beziers.len() { 4 } else { 3 };
        knots.extend(std::iter::repeat_n(knot, times));
    }
    extract_segments(&points, &knots)
}

/// The straight piece from `a` to `b`, which runs as fast everywhere.
fn straight(a: Vec3, b: Vec3) -> [Vec4; 4] {
    [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0].map(|t| a.lerp(b, t).extend(1.0))
}

/// The arc around `center` from `from` to `to`, both a quarter turn apart
/// at the same distance from it: a weighted quadratic, which is exact, as
/// the cubic it is the same as.
fn quarter_arc(center: Vec3, from: Vec3, to: Vec3) -> [Vec4; 4] {
    // The corner of the square the arc is inscribed in, with the weight
    // which makes it a circle.
    let corner = from + to - center;
    let quadratic = [
        from.extend(1.0),
        (corner * FRAC_1_SQRT_2).extend(FRAC_1_SQRT_2),
        to.extend(1.0),
    ];
    [
        quadratic[0],
        (quadratic[0] + quadratic[1] * 2.0) / 3.0,
        (quadratic[1] * 2.0 + quadratic[2]) / 3.0,
        quadratic[2],
    ]
}

/// The curve through `points` with straight edges between them, and one
/// back to the first if it is `closed`. Points which repeat the one before
/// them are left out: an edge of no length has no direction.
pub fn polyline(points: &[Vec3], closed: bool) -> Vec<CurveSegment> {
    let mut corners: Vec<Vec3> = Vec::with_capacity(points.len() + 1);
    for point in points {
        if corners
            .last()
            .is_none_or(|last| last.distance_squared(*point) > 0.0)
        {
            corners.push(*point);
        }
    }
    if closed && corners.len() > 2 && corners[0] != *corners.last().unwrap() {
        corners.push(corners[0]);
    }
    let beziers: Vec<_> = corners
        .windows(2)
        .map(|edge| straight(edge[0], edge[1]))
        .collect();
    beziers_to_curve(&beziers)
}

/// Something flat in the plane of `x` and `y` which is a closed curve as
/// well, like a circle.
pub trait Outline: DataType + Sync {
    /// The curve along it, counter-clockwise, as the segments of one curve.
    fn curve(&self) -> Vec<CurveSegment>;
}

/// Four quarter arcs from the `x` axis on, like the circle runs.
impl Outline for Circle {
    fn curve(&self) -> Vec<CurveSegment> {
        let radius = self.radius().abs();
        if radius == 0.0 {
            return Vec::new();
        }
        let at = |quarter: usize| match quarter % 4 {
            0 => Vec3::X,
            1 => Vec3::Y,
            2 => -Vec3::X,
            _ => -Vec3::Y,
        } * radius;
        let beziers: Vec<_> = (0..4)
            .map(|quarter| quarter_arc(Vec3::ZERO, at(quarter), at(quarter + 1)))
            .collect();
        beziers_to_curve(&beziers)
    }
}

/// From the lower right corner up, with a quarter arc for every round
/// corner.
impl Outline for Rectangle {
    fn curve(&self) -> Vec<CurveSegment> {
        let half = self.size() * 0.5;
        if half.min_element() <= 0.0 {
            return Vec::new();
        }
        let radius = self.corner_radius();
        let mut beziers = Vec::with_capacity(8);
        // The corners counter-clockwise, each with the direction of the
        // side which leaves it.
        let corners = [
            (Vec2::new(half.x, -half.y), Vec2::Y),
            (Vec2::new(half.x, half.y), -Vec2::X),
            (Vec2::new(-half.x, half.y), -Vec2::Y),
            (Vec2::new(-half.x, -half.y), Vec2::X),
        ];
        for (index, (corner, along)) in corners.iter().enumerate() {
            let (next, _) = corners[(index + 1) % 4];
            // The side, cut short by the round corners at both ends.
            let (start, end) = (*corner + *along * radius, next - *along * radius);
            if start.distance_squared(end) > 0.0 {
                beziers.push(straight(start.extend(0.0), end.extend(0.0)));
            }
            if radius > 0.0 {
                let (_, turn) = corners[(index + 1) % 4];
                let center = next - *along * radius + turn * radius;
                beziers.push(quarter_arc(
                    center.extend(0.0),
                    end.extend(0.0),
                    (next + turn * radius).extend(0.0),
                ));
            }
        }
        beziers_to_curve(&beziers)
    }
}

describe_trait! {
    /// A flat closed shape which is a curve as well, like a circle or a
    /// rectangle. It becomes one wherever a curve is needed.
    pub const OUTLINE = "outline" { kinds: [Curve] }
}

generic_node! {
    /// The curve along a flat shape, like a circle or a rectangle: a curve for
    /// each shape, so a single one for a single shape.
    ///
    /// A shape linked to a port which takes a curve goes through this on its
    /// own, so it is only needed to make that visible.
    pub static TO_CURVE = "curve.to_curve" {
        label: "To Curve",
        category: "Curve",
        inputs {
            /// The shapes.
            port GenericPort::implementing("shape", OUTLINE), "Shapes";
        }
        outputs {
            /// Their curves, counter-clockwise, one for each shape.
            port GenericPort::exact::<CurveSegment>("curve").grouped(), "Curves";
        }
    }
}

/// Makes `T` an outline: [`TO_CURVE`] takes it, and so does every port
/// which takes a curve.
pub fn register_outline<T: Outline>(registry: &mut NodeRegistry) {
    let node = variant(&TO_CURVE, T::NAME, |id| NodeDef {
        id,
        inputs: OutlinePorts::<T>::INPUTS,
        outputs: OutlinePorts::<T>::OUTPUTS,
        version: 2,
        cpu: to_curve::<T>,
        bounds: Some(bounds::as_given),
        gpu: &[],
    });
    registry.register_variant(&TO_CURVE, node);
}

struct OutlinePorts<T>(std::marker::PhantomData<T>);

impl<T: Outline> OutlinePorts<T> {
    const INPUTS: &'static [PortDecl] = &[PortDecl::new::<T>("shape")];
    const OUTPUTS: &'static [PortDecl] = &[PortDecl::new::<CurveSegment>("curve")
        .grouped()
        .follows(&[0])];
}

fn to_curve<T: Outline>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (segments, offsets) = curves(inputs.get::<T>(0).iter().map(T::curve));
    outputs.set(0, &segments);
    outputs.set_groups(0, &offsets);
}

/// The segments of a circle as a curve, a quarter each.
const QUARTERS: usize = 4;

/// The variant of [`TO_CURVE`] for circles which were put somewhere. A circle
/// has no place of its own, but its curve has.
static PLACED_CIRCLES: NodeDef = NodeDef {
    id: "curve.to_curve<instances<circle>>",
    version: 2,
    inputs: &[PortDecl::of("shape", Circle::REFERENCES)],
    outputs: &[PortDecl::new::<CurveSegment>("curve")
        .grouped()
        .follows(&[0])],
    cpu: placed_circles,
    bounds: Some(bounds::as_given),
    gpu: &[GpuKernel {
        wgsl: wgsl!(
            include_str!("curve.wgsl"),
            include_str!("../placement.wgsl"),
            include_str!("place.wgsl"),
            ROTATE_WGSL,
            SIMILARITY_WGSL,
            include_str!("placed_circle.wgsl")
        ),
        outputs: &[
            GpuOutput {
                entry: "placed_circle",
                len: |inputs| inputs.total(0).elements as usize * QUARTERS,
                words: None,
            },
            GpuOutput {
                entry: "",
                len: |inputs| inputs.total(0).elements as usize + 1,
                words: Some(|inputs| {
                    let circles = inputs.total(0).elements;
                    (0..=circles)
                        .map(|circle| circle * QUARTERS as u32)
                        .collect()
                }),
            },
        ],
        requires: DeviceCaps::NONE,
        // The total of the references.
        reads: &[3],
        accepts: None,
        examples: &[
            || {
                let (rows, _, shape, offsets, total) = references_example::<Circle>(0);
                vec![rows, shape, offsets, total]
            },
            || {
                let (_, _, shape, offsets, _) = references_example::<Circle>(0);
                vec![
                    Vec::new(),
                    shape,
                    offsets,
                    ReferenceTotal::default().words(),
                ]
            },
            || {
                let (rows, shape, offsets, total) = many_references_example::<Circle>(4, 3);
                vec![rows, shape, offsets, total]
            },
        ],
        work: cost::evaluate,
        stages: &[],
    }],
};

/// A circle without a radius is four segments of no length here: how many
/// there are must not depend on what only the device knows.
fn placed_circles(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let circles = inputs.prototype::<Circle>(0);
    let groups = inputs.prototype_groups(0);
    let unit = Circle::new(1.0).curve();
    let (segments, offsets) = curves(inputs.reference_table(0).iter().flat_map(|row| {
        let place = Placement::of(&row.transform);
        let group = groups.get(row.group as usize).cloned().unwrap_or(0..0);
        let unit = &unit;
        circles[group].iter().map(move |circle| {
            let scale = place.scale * circle.radius().abs();
            unit.iter()
                .map(|quarter| quarter.placed(place.rotation, scale, place.offset))
                .collect()
        })
    }));
    outputs.set(0, &segments);
    outputs.set_groups(0, &offsets);
}

/// Curves one after the other, and where each starts.
fn curves(curves: impl Iterator<Item = Vec<CurveSegment>>) -> (Vec<CurveSegment>, Vec<u32>) {
    let mut segments = Vec::new();
    let mut offsets = vec![0];
    for curve in curves {
        segments.extend(curve);
        offsets.push(segments.len() as u32);
    }
    (segments, offsets)
}

/// Whether a polyline leads back to its first point, as a choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closure {
    Open = 0,
    /// With an edge from the last point back to the first.
    Closed = 1,
}

impl Closure {
    pub const CHOICES: &[&str] = &["open", "closed"];

    /// The closure of choice `index`, see
    /// [`Inputs::choice`](oneiroi_core::node::Inputs::choice). Like the
    /// shader, anything beyond the last is the last.
    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Open,
            _ => Self::Closed,
        }
    }

    fn of(inputs: &Inputs<'_>) -> Self {
        Self::from_choice(inputs.choice(1))
    }

    fn closed(self) -> bool {
        match self {
            Self::Open => false,
            Self::Closed => true,
        }
    }
}

/// No more edges than these on the GPU: every segment walks the edges
/// before it, which grows with the length of the polyline.
const MAX_GPU_EDGES: usize = 4096;

fn polyline_len(inputs: &Inputs<'_>) -> usize {
    polyline_edges(inputs.len(0), Closure::of(inputs).closed())
}

node! {
    /// Straight edges through points, with sharp corners where they meet. A
    /// point which repeats the one before it makes an edge of no length.
    pub static POLYLINE = "curve.polyline" {
        label: "Polyline",
        category: "Curve",
        version: 4,
        inputs {
            /// The points, one after the other.
            port PortDecl::new::<Vec3>("points").required() => Length;
            /// Whether an edge leads from the last point back to the first.
            port PortDecl::new::<u32>("closed").choices(Closure::CHOICES);
        }
        outputs {
            /// The polyline.
            port PortDecl::new::<CurveSegment>("curve").one();
        }
        cpu: polyline_node,
        bounds: bounds::as_given,
        gpu: &[GpuKernel {
            wgsl: concat!(include_str!("curve.wgsl"), include_str!("polyline.wgsl")),
            outputs: &[GpuOutput {
                entry: "polyline_segment",
                // From how many points there are, so none is read back.
                len: polyline_len,
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // Whether it is closed, which is a parameter where it is not
            // linked to anything.
            reads: &[1],
            accepts: Some(|inputs| polyline_len(inputs) <= MAX_GPU_EDGES),
            examples: &[
                || polyline_example(&[Vec3::ZERO, Vec3::X, Vec3::new(1.0, 2.0, 0.0)], Closure::Open),
                || polyline_example(&[Vec3::ZERO, Vec3::X, Vec3::new(1.0, 2.0, 0.0)], Closure::Closed),
                // Corners in every direction, and back the way it came.
                || {
                    let points: Vec<Vec3> = (0..40)
                        .map(|i| {
                            let t = i as f32;
                            Vec3::new((t * 0.9).sin() * 2.0, t * 0.3, (t * 1.3).cos())
                        })
                        .chain([Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -5.0)])
                        .collect();
                    polyline_example(&points, Closure::Closed)
                },
                // Points which repeat, at the start, in the middle and at
                // the end where it closes.
                || {
                    let p = [Vec3::ZERO, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)];
                    polyline_example(&[p[0], p[0], p[1], p[1], p[2], p[0]], Closure::Closed)
                },
                || polyline_example(&[Vec3::ONE; 3], Closure::Closed),
                || polyline_example(&[Vec3::ONE, Vec3::X], Closure::Closed),
                || polyline_example(&[Vec3::ONE], Closure::Open),
                || polyline_example(&[], Closure::Open),
            ],
            work: polyline_work,
            stages: &[GpuStage {
                name: "directions",
                ty: <[f32; 4]>::INFO,
                entry: "polyline_direction",
                len: polyline_len,
                words: None,
            }],
        }],
    }
}

/// A segment on the device goes over all of the polyline before it.
fn polyline_work(inputs: &Inputs<'_>, segments: usize) -> Work {
    Work {
        steps: segments as u64,
        ..cost::place(inputs, segments)
    }
}

fn polyline_node(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let closed = Closure::of(inputs).closed();
    outputs.set(0, &polyline_segments(inputs.get::<Vec3>(0), closed));
}

fn polyline_example(points: &[Vec3], closure: Closure) -> Vec<Vec<u32>> {
    vec![bytemuck::cast_slice(points).to_vec(), vec![closure as u32]]
}

pub fn register(registry: &mut NodeRegistry) {
    registry.register(&POLYLINE);
    registry.register(&super::CURVE_2D);
    registry.register(&crate::primitive::RECTANGLE);
    register_outline::<Circle>(registry);
    register_outline::<Rectangle>(registry);
    registry.register_variant(&TO_CURVE, &PLACED_CIRCLES);
    registry.add_conversion(&TO_CURVE);
    registry.hide(TO_CURVE.id);
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn length(curve: &[CurveSegment]) -> f32 {
        curve
            .last()
            .map_or(0.0, |segment| segment.cumulative_length())
    }

    /// Points all along `curve`, a few on every segment.
    fn points(curve: &[CurveSegment]) -> Vec<Vec3> {
        curve
            .iter()
            .flat_map(|segment| (0..=16).map(|step| segment.evaluate(step as f32 / 16.0).0))
            .collect()
    }

    #[test]
    fn a_polyline_goes_straight_from_point_to_point() {
        let corners = [
            Vec3::ZERO,
            Vec3::new(3.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
        ];
        let open = polyline(&corners, false);
        assert_eq!(open.len(), 2);
        assert!((length(&open) - 7.0).abs() < 1e-4);
        for (segment, (from, to)) in open
            .iter()
            .zip([(corners[0], corners[1]), (corners[1], corners[2])])
        {
            assert!(segment.evaluate(0.0).0.distance(from) < 1e-5);
            assert!(segment.evaluate(1.0).0.distance(to) < 1e-5);
            // As fast everywhere, so halfway is in the middle.
            assert!(segment.evaluate(0.5).0.distance((from + to) * 0.5) < 1e-5);
        }

        let closed = polyline(&corners, true);
        assert_eq!(closed.len(), 3);
        assert!((length(&closed) - 12.0).abs() < 1e-4);
        assert!(closed[2].evaluate(1.0).0.distance(Vec3::ZERO) < 1e-5);
        assert!(polyline(&corners[..1], true).is_empty());
    }

    #[test]
    fn a_straight_segment_is_the_bezier_piece_between_its_ends() {
        for (start, end) in [
            (Vec3::ZERO, Vec3::X),
            (Vec3::new(1.0, -2.0, 0.5), Vec3::new(-3.0, 4.0, 2.5)),
            (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 0.0, -2.0)),
        ] {
            let line = CurveSegment::straight(start, end);
            let [through] = polyline(&[start, end], false)[..] else {
                panic!("two points make one segment");
            };
            assert!((line.length() - through.length()).abs() < 1e-5);
            assert!((line.length() - start.distance(end)).abs() < 1e-6);
            assert_eq!(line.length(), line.cumulative_length());
            for step in 0..=8 {
                let u = step as f32 / 8.0;
                let (a, b) = (line.evaluate(u), through.evaluate(u));
                assert!(a.0.distance(b.0) < 1e-5 && a.0.distance(start.lerp(end, u)) < 1e-6);
                assert!(a.2.distance(b.2) < 1e-5);
                let (pose, expected) = (line.pose(u), through.pose(u));
                assert!(pose.normal.distance(expected.normal) < 1e-4, "{u}");
            }
        }
    }

    #[test]
    fn a_closure_is_the_choice_of_its_number() {
        for (closure, name) in [(Closure::Open, "open"), (Closure::Closed, "closed")] {
            assert_eq!(Closure::CHOICES[closure as usize], name);
            assert_eq!(Closure::from_choice(closure as usize), closure);
        }
    }

    /// The polyline node is the curve the corners make, the way it was
    /// made before it had a kernel: Bézier pieces, joined.
    #[test]
    fn polyline_segments_are_the_pieces_through_the_points() {
        let points: Vec<Vec3> = (0..12)
            .map(|i| {
                let t = i as f32;
                Vec3::new((t * 0.9).sin() * 2.0, t * 0.3, (t * 1.3).cos())
            })
            .collect();
        for closed in [false, true] {
            let segments = polyline_segments(&points, closed);
            let expected = polyline(&points, closed);
            assert_eq!(segments.len(), expected.len());
            for (segment, expected) in segments.iter().zip(&expected) {
                assert!((segment.cumulative_length() - expected.cumulative_length()).abs() < 1e-4);
                for step in 0..=4 {
                    let u = step as f32 / 4.0;
                    let (a, b) = (segment.pose(u), expected.pose(u));
                    assert!(a.position.distance(b.position) < 1e-5);
                    assert!(a.tangent.distance(b.tangent) < 1e-5);
                    assert!(a.normal.distance(b.normal) < 1e-3, "{u}: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn a_repeated_point_is_an_edge_of_no_length_in_the_pose_before() {
        let p = [Vec3::ZERO, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)];
        let segments = polyline_segments(&[p[0], p[0], p[1], p[1], p[2]], false);
        assert_eq!(segments.len(), 4);
        let lengths: Vec<f32> = segments.iter().map(|s| s.length()).collect();
        assert_eq!(lengths, [0.0, 1.0, 0.0, 1.0]);
        // The first stands still in the pose of the first edge which heads
        // anywhere, the other in the pose of the edge before it.
        assert_eq!(segments[0].pose(0.5).normal, segments[1].pose(0.0).normal);
        assert_eq!(segments[2].pose(0.5).normal, segments[1].pose(1.0).normal);
        assert_eq!(segments[3].cumulative_length(), 2.0);
        // Closed it runs back from the last point to the first.
        assert_eq!(polyline_segments(&p, true).len(), 3);
        assert_eq!(polyline_segments(&p[..2], true).len(), 1);
        assert!(polyline_segments(&p[..1], true).is_empty());
    }

    #[test]
    fn a_line_of_no_length_stands_still() {
        let point = Vec3::new(1.0, 2.0, 3.0);
        let line = CurveSegment::straight(point, point);
        assert_eq!(line.length(), 0.0);
        for u in [0.0, 0.5, 1.0] {
            let (position, _, tangent) = line.evaluate(u);
            assert_eq!(position, point);
            assert_eq!(tangent, Vec3::ZERO);
        }
    }

    #[test]
    fn a_circle_is_exact_as_a_curve() {
        let curve = Circle::new(2.0).curve();
        assert_eq!(curve.len(), 4);
        assert!(
            (length(&curve) - TAU * 2.0).abs() < 1e-3,
            "{}",
            length(&curve)
        );
        for point in points(&curve) {
            assert!((point.length() - 2.0).abs() < 1e-5 && point.z == 0.0);
        }
        // Counter-clockwise from the x axis, like the circle runs.
        assert!(curve[0].evaluate(0.0).0.distance(Vec3::new(2.0, 0.0, 0.0)) < 1e-5);
        assert!(curve[0].evaluate(1.0).0.distance(Vec3::new(0.0, 2.0, 0.0)) < 1e-5);
        assert!(Circle::new(0.0).curve().is_empty());
    }

    #[test]
    fn a_rectangle_has_sharp_or_round_corners() {
        let sharp = Rectangle::new(4.0, 2.0, 0.0).curve();
        assert_eq!(sharp.len(), 4);
        assert!((length(&sharp) - 12.0).abs() < 1e-4);
        assert!(sharp[0].evaluate(0.0).0.distance(Vec3::new(2.0, -1.0, 0.0)) < 1e-5);
        assert!(sharp[3].evaluate(1.0).0.distance(Vec3::new(2.0, -1.0, 0.0)) < 1e-5);

        let round = Rectangle::new(4.0, 2.0, 0.5).curve();
        assert_eq!(round.len(), 8);
        let expected = 12.0 - 8.0 * 0.5 + TAU * 0.5;
        assert!(
            (length(&round) - expected).abs() < 1e-3,
            "{}",
            length(&round)
        );
        for point in points(&round) {
            // Inside the rectangle, and on the arc where it is round.
            assert!(point.x.abs() <= 2.0 + 1e-5 && point.y.abs() <= 1.0 + 1e-5);
            let center = Vec2::new(point.x.signum() * 1.5, point.y.signum() * 0.5);
            if point.x.abs() > 1.5 && point.y.abs() > 0.5 {
                assert!((point.truncate().distance(center) - 0.5).abs() < 1e-4);
            }
        }
        // A side as long as both corners together is only the corners.
        assert_eq!(Rectangle::new(1.0, 2.0, 0.5).curve().len(), 6);
        assert!(Rectangle::new(0.0, 2.0, 0.0).curve().is_empty());
    }
}
