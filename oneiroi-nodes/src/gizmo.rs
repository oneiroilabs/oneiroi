//! The gizmos of the nodes of this crate: what an editor draws of their
//! inputs in its viewport, and how dragging changes them. See
//! [`oneiroi_meta::gizmo`].
//!
//! Only an editor needs them, so they are only there with the `meta`
//! feature, like the rest of what people see of the nodes.

use bytemuck::Pod;
use glam::{Vec2, Vec3};
use oneiroi_core::types::DataType;
use oneiroi_meta::{
    MetaRegistry,
    gizmo::{Constraint, Edit, Gizmo, GizmoInputs, GizmoMeta, Guide, Handle, HandleShape, Point},
};

use crate::{
    curve::{CURVE_2D, ControlPoint, NURBS, POLYLINE, TRANSLATE},
    nurbs_surface::ARC,
    points,
    primitive::{
        CIRCLE, RECTANGLE,
        dim3::{CONE, CYLINDER, DISK, PLANE, SPHERE, TORUS},
    },
    reference::{TRANSFORM, quat_from_degrees},
    value::{COMBINE_XYZ, VEC3},
};

/// A value which is somewhere in space, and can be dragged elsewhere.
pub trait Handled: DataType {
    /// Where it is.
    fn position(&self) -> Vec3;
    /// It, dragged to `to`. Whatever else it is stays as it is.
    fn moved(&mut self, to: Vec3);
    /// Where it can be dragged.
    const CONSTRAINT: Constraint = Constraint::Free;
}

impl Handled for Vec3 {
    fn position(&self) -> Vec3 {
        *self
    }

    fn moved(&mut self, to: Vec3) {
        *self = to;
    }
}

/// A point in the plane of `x` and `y`.
impl Handled for Vec2 {
    fn position(&self) -> Vec3 {
        self.extend(0.0)
    }

    fn moved(&mut self, to: Vec3) {
        *self = to.truncate();
    }

    const CONSTRAINT: Constraint = Constraint::Plane([0.0, 0.0, 1.0]);
}

/// Its position, which keeps its weight.
impl Handled for ControlPoint {
    fn position(&self) -> Vec3 {
        self.position
    }

    fn moved(&mut self, to: Vec3) {
        self.position = to;
    }
}

/// The elements of `words`, as many whole ones as there are.
fn read<T: Pod>(words: &[u32]) -> Vec<T> {
    let size = size_of::<T>() / 4;
    bytemuck::pod_collect_to_vec(&words[..words.len() / size * size])
}

fn words<T: Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

fn point(at: Vec3) -> Point {
    at.to_array()
}

/// The numbers of input `port`, or none if it is linked.
fn numbers(inputs: &GizmoInputs, port: &str) -> Option<Vec<f32>> {
    inputs.get(port).map(read::<f32>)
}

/// A handle for every element of input `port`, joined by straight lines one
/// after the other if it is a `polygon`, like the control points of a curve.
fn points<T: Handled>(inputs: &GizmoInputs, port: &'static str, polygon: bool) -> Gizmo {
    let Some(values) = inputs.get(port).map(read::<T>) else {
        return Gizmo::default();
    };
    let at: Vec<Point> = values.iter().map(|value| point(value.position())).collect();
    let handles = at
        .iter()
        .enumerate()
        .map(|(element, at)| Handle {
            at: *at,
            port,
            element,
            constraint: T::CONSTRAINT,
            shape: HandleShape::Dot,
        })
        .collect();
    let guides = match polygon && at.len() > 1 {
        true => vec![Guide::Polyline(at)],
        false => Vec::new(),
    };
    Gizmo { handles, guides }
}

/// The element of `handle` dragged to `to`.
fn moved<T: Handled>(inputs: &GizmoInputs, handle: &Handle, to: Point) -> Vec<Edit> {
    let Some(mut values) = inputs.get(handle.port).map(read::<T>) else {
        return Vec::new();
    };
    let Some(value) = values.get_mut(handle.element) else {
        return Vec::new();
    };
    value.moved(Vec3::from_array(to));
    vec![Edit {
        port: handle.port,
        words: words(&values),
    }]
}

/// The control points of a curve, joined as its control polygon.
fn nurbs(inputs: &GizmoInputs) -> Gizmo {
    points::<ControlPoint>(inputs, "points", true)
}

/// The corners of a polyline, and the edges between them.
fn polyline(inputs: &GizmoInputs) -> Gizmo {
    points::<Vec3>(inputs, "points", true)
}

/// The points of a Curve 2D, in the plane of `x` and `y`.
fn curve_2d(inputs: &GizmoInputs) -> Gizmo {
    points::<Vec2>(inputs, "points", true)
}

/// Vectors typed in, each a point on its own.
fn vectors(inputs: &GizmoInputs) -> Gizmo {
    points::<Vec3>(inputs, "values", false)
}

/// The radius, as a handle on `x` which only moves along it, and the circle.
fn circle(inputs: &GizmoInputs) -> Gizmo {
    let Some(radius) = numbers(inputs, "radius").and_then(|radius| radius.first().copied()) else {
        return Gizmo::default();
    };
    Gizmo {
        handles: vec![Handle {
            at: [radius.abs(), 0.0, 0.0],
            port: "radius",
            element: 0,
            constraint: Constraint::Axis([1.0, 0.0, 0.0]),
            shape: HandleShape::Dot,
        }],
        guides: vec![Guide::Circle {
            center: [0.0; 3],
            radius: radius.abs(),
            normal: [0.0, 0.0, 1.0],
        }],
    }
}

fn circle_dragged(_: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    vec![Edit {
        port: "radius",
        words: words(&[to[0].abs()]),
    }]
}

/// A corner, which sets the width and the height, and the rectangle.
fn rectangle(inputs: &GizmoInputs) -> Gizmo {
    let side = |port| numbers(inputs, port).and_then(|values| values.first().copied());
    let (Some(width), Some(height)) = (side("width"), side("height")) else {
        return Gizmo::default();
    };
    let (x, y) = (width.abs() * 0.5, height.abs() * 0.5);
    Gizmo {
        handles: vec![Handle {
            at: [x, y, 0.0],
            port: "width",
            element: 0,
            constraint: Constraint::Plane([0.0, 0.0, 1.0]),
            shape: HandleShape::Dot,
        }],
        guides: vec![Guide::Polyline(vec![
            [x, y, 0.0],
            [-x, y, 0.0],
            [-x, -y, 0.0],
            [x, -y, 0.0],
            [x, y, 0.0],
        ])],
    }
}

fn rectangle_dragged(_: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    vec![
        Edit {
            port: "width",
            words: words(&[to[0].abs() * 2.0]),
        },
        Edit {
            port: "height",
            words: words(&[to[1].abs() * 2.0]),
        },
    ]
}

/// The handles which move what is at `at`, the value of input `port`: anywhere,
/// along each axis and in each plane.
fn movers(port: &'static str, at: Vec3) -> impl Iterator<Item = Handle> {
    let handle = move |constraint, shape| Handle {
        at: point(at),
        port,
        element: 0,
        constraint,
        shape,
    };
    let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(point);
    [handle(Constraint::Free, HandleShape::Dot)]
        .into_iter()
        .chain(axes.map(|axis| handle(Constraint::Axis(axis), HandleShape::Arrow)))
        .chain(axes.map(|normal| handle(Constraint::Plane(normal), HandleShape::Patch)))
}

/// Moves, turns and scales a shape where it is put. Each ring turns around
/// the axis its own angle is around, which the angles before it have turned,
/// so that dragging it changes that angle and nothing else.
fn transform(inputs: &GizmoInputs) -> Gizmo {
    let vector = |port| {
        let words = inputs.get(port)?;
        read::<Vec3>(words).first().copied()
    };
    let Some(at) = vector("translate") else {
        return Gizmo::default();
    };
    let mut handles: Vec<Handle> = movers("translate", at).collect();
    if let Some(degrees) = vector("rotate") {
        let around = [
            Vec3::X,
            quat_from_degrees(degrees.with_y(0.0).with_z(0.0)) * Vec3::Y,
            quat_from_degrees(degrees.with_z(0.0)) * Vec3::Z,
        ];
        handles.extend((0..3).map(|word| Handle {
            at: point(at),
            port: "rotate",
            element: 0,
            constraint: Constraint::Turn {
                center: point(at),
                axis: point(around[word]),
                word,
                value: degrees[word],
            },
            shape: HandleShape::Ring,
        }));
    }
    if let Some(value) = number(inputs, "scale") {
        handles.push(Handle {
            at: point(at),
            port: "scale",
            element: 0,
            constraint: Constraint::Grow { word: 0, value },
            shape: HandleShape::Rim,
        });
    }
    Gizmo {
        handles,
        guides: Vec::new(),
    }
}

/// Both ends of an arc, which go around its middle, and its radius halfway
/// between them.
fn arc(inputs: &GizmoInputs) -> Gizmo {
    let sizes = (
        number(inputs, "radius"),
        number(inputs, "start"),
        number(inputs, "end"),
    );
    let (Some(radius), Some(start), Some(end)) = sizes else {
        return Gizmo::default();
    };
    let towards = |degrees: f32| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Vec3::new(cos, sin, 0.0)
    };
    let turn = |port, value| Handle {
        at: point(towards(value) * radius),
        port,
        element: 0,
        constraint: Constraint::Turn {
            center: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            word: 0,
            value,
        },
        shape: HandleShape::Dot,
    };
    let middle = towards((start + end) * 0.5);
    let steps = 0..=48;
    Gizmo {
        handles: vec![
            along("radius", middle * radius, middle),
            turn("start", start),
            turn("end", end),
        ],
        guides: vec![Guide::Polyline(
            steps
                .map(|step| start + (end - start) * step as f32 / 48.0)
                .map(|degrees| point(towards(degrees) * radius))
                .collect(),
        )],
    }
}

/// The radius of what is around the origin, as far as it is dragged away.
fn radius_dragged(_: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    vec![set("radius", Vec3::from_array(to).length())]
}

/// Both ends of a line of points, and the line.
fn line(inputs: &GizmoInputs) -> Gizmo {
    let mut gizmo = Gizmo::default();
    for port in ["from", "to"] {
        let end = points::<Vec3>(inputs, port, false);
        gizmo.handles.extend(end.handles);
    }
    if let [from, to] = &gizmo.handles[..] {
        gizmo.guides = vec![Guide::Polyline(vec![from.at, to.at])];
    }
    gizmo
}

/// The corner of a grid of points `1` apart, unless there is a single one.
fn grid_corner(inputs: &GizmoInputs) -> Option<Vec3> {
    let count = |port| {
        let count = inputs.get(port)?.first()?;
        Some(count.saturating_sub(1) as f32 * 0.5)
    };
    let corner = Vec3::new(count("count_x")?, 0.0, count("count_z")?);
    (corner != Vec3::ZERO).then_some(corner)
}

/// The corner of a grid of points, which sets how far apart they are, and the
/// rectangle they are in.
fn grid(inputs: &GizmoInputs) -> Gizmo {
    let Some((corner, spacing)) = grid_corner(inputs).zip(number(inputs, "spacing")) else {
        return Gizmo::default();
    };
    let Vec3 { x, z, .. } = corner * spacing.abs();
    Gizmo {
        handles: vec![along("spacing", Vec3::new(x, 0.0, z), corner.normalize())],
        guides: vec![Guide::Polyline(vec![
            [x, 0.0, z],
            [-x, 0.0, z],
            [-x, 0.0, -z],
            [x, 0.0, -z],
            [x, 0.0, z],
        ])],
    }
}

fn grid_dragged(inputs: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    let Some(corner) = grid_corner(inputs) else {
        return Vec::new();
    };
    vec![set(
        "spacing",
        Vec3::from_array(to).length() / corner.length(),
    )]
}

/// How far a curve is moved: an arrow from where it was.
fn translate(inputs: &GizmoInputs) -> Gizmo {
    let Some(offset) = inputs
        .get("offset")
        .and_then(|words| read::<Vec3>(words).first().copied())
    else {
        return Gizmo::default();
    };
    Gizmo {
        handles: movers("offset", offset).collect(),
        guides: vec![Guide::Polyline(vec![[0.0; 3], point(offset)])],
    }
}

/// The vectors made of the numbers, element by element. Only when none of
/// the numbers is linked: what a vector is depends on all of them.
fn combine_xyz(inputs: &GizmoInputs) -> Gizmo {
    let Some(axes) = xyz(inputs) else {
        return Gizmo::default();
    };
    let count = match axes.iter().any(Vec::is_empty) {
        true => 0,
        false => axes.iter().map(Vec::len).max().unwrap_or(0),
    };
    let handles = (0..count)
        .map(|element| Handle {
            at: [0, 1, 2].map(|axis| axes[axis][element.min(axes[axis].len() - 1)]),
            port: "x",
            element,
            constraint: Constraint::Free,
            shape: HandleShape::Dot,
        })
        .collect();
    Gizmo {
        handles,
        guides: Vec::new(),
    }
}

fn xyz(inputs: &GizmoInputs) -> Option<[Vec<f32>; 3]> {
    Some([
        numbers(inputs, "x")?,
        numbers(inputs, "y")?,
        numbers(inputs, "z")?,
    ])
}

/// Sets the element in every list, made long enough to hold it by repeating its
/// last number.
fn combine_xyz_dragged(inputs: &GizmoInputs, handle: &Handle, to: Point) -> Vec<Edit> {
    let Some(mut axes) = xyz(inputs) else {
        return Vec::new();
    };
    ["x", "y", "z"]
        .into_iter()
        .zip(axes.iter_mut())
        .zip(to)
        .map(|((port, values), to)| {
            let last = values.last().copied().unwrap_or(0.0);
            if values.len() <= handle.element {
                values.resize(handle.element + 1, last);
            }
            values[handle.element] = to;
            Edit {
                port,
                words: words(values),
            }
        })
        .collect()
}

/// The first number of input `port`, or none if it is linked.
fn number(inputs: &GizmoInputs, port: &str) -> Option<f32> {
    numbers(inputs, port).and_then(|values| values.first().copied())
}

/// A handle for the number of input `port`, at `at`, which moves along
/// `axis`.
fn along(port: &'static str, at: Vec3, axis: Vec3) -> Handle {
    Handle {
        at: point(at),
        port,
        element: 0,
        constraint: Constraint::Axis(point(axis)),
        shape: HandleShape::Dot,
    }
}

/// A circle around `y` at `height`.
fn ring(height: f32, radius: f32) -> Guide {
    Guide::Circle {
        center: [0.0, height, 0.0],
        radius: radius.abs(),
        normal: [0.0, 1.0, 0.0],
    }
}

/// An edit which sets input `port` to `value`.
fn set(port: &'static str, value: f32) -> Edit {
    Edit {
        port,
        words: words(&[value]),
    }
}

/// The direction of the diagonal handle of a sphere.
const DIAGONAL: Vec3 = Vec3::new(0.577_350_3, 0.577_350_3, 0.577_350_3);

/// The radii of a sphere: its radius times its scale, and both.
fn sphere_radii(inputs: &GizmoInputs) -> Option<(f32, Vec3)> {
    let radius = number(inputs, "radius")?;
    let scale = inputs.get("scale").map(read::<Vec3>)?.first().copied()?;
    Some((radius, scale))
}

/// Where the ellipsoid of `radii` is along `direction`.
fn on_ellipsoid(radii: Vec3, direction: Vec3) -> Vec3 {
    let reach = (direction / radii).length();
    match reach > 0.0 && reach.is_finite() {
        true => direction / reach,
        false => Vec3::ZERO,
    }
}

/// A handle on each axis for the scale along it, and one on the diagonal
/// for the radius; the ellipses around `y` and in the plane of `x` and
/// `y`.
fn sphere(inputs: &GizmoInputs) -> Gizmo {
    let Some((radius, scale)) = sphere_radii(inputs) else {
        return Gizmo::default();
    };
    let radii = (scale * radius).abs();
    let mut handles: Vec<Handle> = [Vec3::X, Vec3::Y, Vec3::Z]
        .into_iter()
        .map(|axis| along("scale", axis * radii, axis))
        .collect();
    let diagonal = on_ellipsoid(radii, DIAGONAL);
    handles.push(along("radius", diagonal, diagonal.normalize_or(DIAGONAL)));
    let ellipse = |a: Vec3, b: Vec3| {
        Guide::Polyline(
            (0..=48)
                .map(|step| {
                    let (sin, cos) = (step as f32 / 48.0 * std::f32::consts::TAU).sin_cos();
                    point((a * cos + b * sin) * radii)
                })
                .collect(),
        )
    };
    Gizmo {
        handles,
        guides: vec![ellipse(Vec3::X, Vec3::Z), ellipse(Vec3::X, Vec3::Y)],
    }
}

/// The diagonal handle scales the radius by how far it is dragged out; an
/// axis handle sets the scale along its axis to reach where it is dragged.
fn sphere_dragged(inputs: &GizmoInputs, handle: &Handle, to: Point) -> Vec<Edit> {
    let Some((radius, mut scale)) = sphere_radii(inputs) else {
        return Vec::new();
    };
    let (from, to) = (Vec3::from_array(handle.at), Vec3::from_array(to));
    if handle.port == "radius" {
        let length = from.length();
        return match length > 0.0 {
            true => vec![set(
                "radius",
                radius.abs() * to.dot(from).abs() / (length * length),
            )],
            false => vec![set("radius", to.length())],
        };
    }
    if radius == 0.0 {
        return Vec::new();
    }
    let axis = from.abs().max_position();
    scale[axis] = to[axis].abs() / radius.abs();
    vec![Edit {
        port: "scale",
        words: words(&[scale]),
    }]
}

/// The radius of the ring along `x` and the one of the tube above it, and
/// both circles.
fn torus(inputs: &GizmoInputs) -> Gizmo {
    let (Some(major), Some(minor)) = (number(inputs, "major"), number(inputs, "minor")) else {
        return Gizmo::default();
    };
    let (major, minor) = (major.abs(), minor.abs());
    Gizmo {
        handles: vec![
            along("major", Vec3::X * major, Vec3::X),
            along("minor", Vec3::new(major, minor, 0.0), Vec3::Y),
        ],
        guides: vec![
            ring(0.0, major),
            Guide::Circle {
                center: [major, 0.0, 0.0],
                radius: minor,
                normal: [0.0, 0.0, 1.0],
            },
        ],
    }
}

fn torus_dragged(_: &GizmoInputs, handle: &Handle, to: Point) -> Vec<Edit> {
    match handle.port {
        "major" => vec![set("major", to[0].abs())],
        _ => vec![set("minor", to[1].abs())],
    }
}

/// The radius along `x` at the bottom and the height up `y`, the circles
/// at both ends and the line of the side between them.
fn cylinder(inputs: &GizmoInputs) -> Gizmo {
    let (Some(radius), Some(height)) = (number(inputs, "radius"), number(inputs, "height")) else {
        return Gizmo::default();
    };
    let (radius, height) = (radius.abs(), height.abs());
    Gizmo {
        handles: vec![
            along("radius", Vec3::X * radius, Vec3::X),
            along("height", Vec3::Y * height, Vec3::Y),
        ],
        guides: vec![
            ring(0.0, radius),
            ring(height, radius),
            Guide::Polyline(vec![[radius, 0.0, 0.0], [radius, height, 0.0]]),
        ],
    }
}

/// What a handle of a cylinder or a cone is dragged to: the radii along
/// `x`, the height up `y`.
fn round_dragged(_: &GizmoInputs, handle: &Handle, to: Point) -> Vec<Edit> {
    match handle.port {
        "height" => vec![set("height", to[1].abs())],
        port => vec![set(port, to[0].abs())],
    }
}

/// The radius at the bottom, the one at the top and the height, the
/// circles at both ends and the line of the side between them.
fn cone(inputs: &GizmoInputs) -> Gizmo {
    let sizes = (
        number(inputs, "bottom"),
        number(inputs, "top"),
        number(inputs, "height"),
    );
    let (Some(bottom), Some(top), Some(height)) = sizes else {
        return Gizmo::default();
    };
    let (bottom, top, height) = (bottom.abs(), top.abs(), height.abs());
    Gizmo {
        handles: vec![
            along("bottom", Vec3::X * bottom, Vec3::X),
            along("top", Vec3::new(top, height, 0.0), Vec3::X),
            along("height", Vec3::Y * height, Vec3::Y),
        ],
        guides: vec![
            ring(0.0, bottom),
            ring(height, top),
            Guide::Polyline(vec![[bottom, 0.0, 0.0], [top, height, 0.0]]),
        ],
    }
}

/// The radius along `x`, and the rim.
fn disk(inputs: &GizmoInputs) -> Gizmo {
    let Some(radius) = number(inputs, "radius") else {
        return Gizmo::default();
    };
    Gizmo {
        handles: vec![along("radius", Vec3::X * radius.abs(), Vec3::X)],
        guides: vec![ring(0.0, radius)],
    }
}

fn disk_dragged(_: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    vec![set("radius", to[0].abs())]
}

/// A corner, which sets the width and the depth, and the rectangle.
fn plane(inputs: &GizmoInputs) -> Gizmo {
    let (Some(width), Some(depth)) = (number(inputs, "width"), number(inputs, "depth")) else {
        return Gizmo::default();
    };
    let (x, z) = (width.abs() * 0.5, depth.abs() * 0.5);
    Gizmo {
        handles: vec![Handle {
            at: [x, 0.0, z],
            port: "width",
            element: 0,
            constraint: Constraint::Plane([0.0, 1.0, 0.0]),
            shape: HandleShape::Dot,
        }],
        guides: vec![Guide::Polyline(vec![
            [x, 0.0, z],
            [-x, 0.0, z],
            [-x, 0.0, -z],
            [x, 0.0, -z],
            [x, 0.0, z],
        ])],
    }
}

fn plane_dragged(_: &GizmoInputs, _: &Handle, to: Point) -> Vec<Edit> {
    vec![
        set("width", to[0].abs() * 2.0),
        set("depth", to[2].abs() * 2.0),
    ]
}

/// Makes the gizmos of the nodes of this crate known to `meta`.
pub fn describe(meta: &mut MetaRegistry) {
    for gizmo in [
        GizmoMeta {
            node: NURBS.id,
            show: nurbs,
            drag: moved::<ControlPoint>,
        },
        GizmoMeta {
            node: POLYLINE.id,
            show: polyline,
            drag: moved::<Vec3>,
        },
        GizmoMeta {
            node: VEC3.id,
            show: vectors,
            drag: moved::<Vec3>,
        },
        GizmoMeta {
            node: CURVE_2D.id,
            show: curve_2d,
            drag: moved::<Vec2>,
        },
        GizmoMeta {
            node: CIRCLE.id,
            show: circle,
            drag: circle_dragged,
        },
        GizmoMeta {
            node: RECTANGLE.id,
            show: rectangle,
            drag: rectangle_dragged,
        },
        GizmoMeta {
            node: TRANSLATE.id,
            show: translate,
            drag: moved::<Vec3>,
        },
        GizmoMeta {
            node: COMBINE_XYZ.id,
            show: combine_xyz,
            drag: combine_xyz_dragged,
        },
        GizmoMeta {
            node: SPHERE.id,
            show: sphere,
            drag: sphere_dragged,
        },
        GizmoMeta {
            node: TORUS.id,
            show: torus,
            drag: torus_dragged,
        },
        GizmoMeta {
            node: CYLINDER.id,
            show: cylinder,
            drag: round_dragged,
        },
        GizmoMeta {
            node: CONE.id,
            show: cone,
            drag: round_dragged,
        },
        GizmoMeta {
            node: DISK.id,
            show: disk,
            drag: disk_dragged,
        },
        GizmoMeta {
            node: PLANE.id,
            show: plane,
            drag: plane_dragged,
        },
        GizmoMeta {
            node: TRANSFORM.id,
            show: transform,
            drag: moved::<Vec3>,
        },
        GizmoMeta {
            node: ARC.id,
            show: arc,
            drag: radius_dragged,
        },
        GizmoMeta {
            node: points::LINE.id,
            show: line,
            drag: moved::<Vec3>,
        },
        GizmoMeta {
            node: points::CIRCLE.id,
            show: disk,
            drag: radius_dragged,
        },
        GizmoMeta {
            node: points::GRID.id,
            show: grid,
            drag: grid_dragged,
        },
    ] {
        meta.add_gizmo(gizmo);
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_meta::gizmo::Move;

    use super::*;

    fn gizmo_of(id: &str) -> GizmoMeta {
        let mut meta = MetaRegistry::new();
        describe(&mut meta);
        *meta.gizmo(id).unwrap()
    }

    #[test]
    fn control_points_are_dragged_and_keep_their_weight() {
        let nurbs = gizmo_of("curve.nurbs");
        let points = [
            ControlPoint::at(Vec3::ZERO),
            ControlPoint::new(Vec3::X, 2.0),
            ControlPoint::at(Vec3::Y),
        ];
        let inputs = GizmoInputs::new().with("points", words(&points));
        let gizmo = (nurbs.show)(&inputs);
        assert_eq!(gizmo.handles.len(), 3);
        assert_eq!(gizmo.handles[1].at, [1.0, 0.0, 0.0]);
        // Joined as the control polygon.
        assert_eq!(
            gizmo.guides,
            [Guide::Polyline(vec![
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0]
            ])]
        );

        let edits = (nurbs.drag)(&inputs, &gizmo.handles[1], [1.0, 2.0, 3.0]);
        let moved: Vec<ControlPoint> = read(&edits[0].words);
        assert_eq!(moved[1], ControlPoint::new(Vec3::new(1.0, 2.0, 3.0), 2.0));
        assert_eq!((moved[0], moved[2]), (points[0], points[2]));

        // Linked, the points are not the node's to show.
        assert_eq!((nurbs.show)(&GizmoInputs::new()), Gizmo::default());
    }

    #[test]
    fn a_curve_2d_stays_flat() {
        let curve = gizmo_of("curve.curve_2d");
        let inputs = GizmoInputs::new().with("points", words(&[Vec2::ZERO, Vec2::ONE]));
        let gizmo = (curve.show)(&inputs);
        assert_eq!(
            gizmo.handles[1].constraint,
            Constraint::Plane([0.0, 0.0, 1.0])
        );
        let edits = (curve.drag)(&inputs, &gizmo.handles[1], [0.5, 2.0, 7.0]);
        assert_eq!(
            read::<Vec2>(&edits[0].words),
            [Vec2::ZERO, Vec2::new(0.5, 2.0)]
        );
    }

    #[test]
    fn shapes_are_changed_by_their_handles() {
        let circle = gizmo_of("curve.circle");
        let inputs = GizmoInputs::new().with("radius", words(&[0.5f32]));
        let gizmo = (circle.show)(&inputs);
        assert_eq!(
            gizmo.handles[0].constraint,
            Constraint::Axis([1.0, 0.0, 0.0])
        );
        let edits = (circle.drag)(&inputs, &gizmo.handles[0], [-2.0, 1.0, 0.0]);
        assert_eq!(read::<f32>(&edits[0].words), [2.0]);

        let rectangle = gizmo_of("curve.rectangle");
        let inputs = GizmoInputs::new()
            .with("width", words(&[1.0f32]))
            .with("height", words(&[3.0f32]));
        let gizmo = (rectangle.show)(&inputs);
        assert_eq!(gizmo.handles[0].at, [0.5, 1.5, 0.0]);
        let edits = (rectangle.drag)(&inputs, &gizmo.handles[0], [1.0, 0.25, 0.0]);
        assert_eq!(
            edits
                .iter()
                .map(|edit| read::<f32>(&edit.words)[0])
                .collect::<Vec<_>>(),
            [2.0, 0.5]
        );
    }

    #[test]
    fn a_sphere_is_stretched_by_its_axes_and_grown_by_its_diagonal() {
        let sphere = gizmo_of("surface.sphere");
        let inputs = GizmoInputs::new()
            .with("radius", words(&[2.0f32]))
            .with("scale", words(&[Vec3::new(1.0, 0.5, 1.0)]));
        let gizmo = (sphere.show)(&inputs);
        let at: Vec<_> = gizmo.handles.iter().map(|handle| handle.at).collect();
        assert_eq!(
            &at[..3],
            [[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 2.0]]
        );
        // The diagonal handle is on the ellipsoid.
        let diagonal = Vec3::from_array(at[3]);
        let on = (diagonal / Vec3::new(2.0, 1.0, 2.0)).length();
        assert!((on - 1.0).abs() < 1e-5, "{diagonal}");

        // Dragging the handle on `y` to 3 stretches `y` to 3 of the radius 2.
        let edits = (sphere.drag)(&inputs, &gizmo.handles[1], [0.0, 3.0, 0.0]);
        assert_eq!(edits[0].port, "scale");
        assert_eq!(read::<Vec3>(&edits[0].words), [Vec3::new(1.0, 1.5, 1.0)]);
        // Dragging the diagonal out twice as far doubles the radius.
        let edits = (sphere.drag)(&inputs, &gizmo.handles[3], (diagonal * 2.0).to_array());
        assert_eq!(edits[0].port, "radius");
        assert!((read::<f32>(&edits[0].words)[0] - 4.0).abs() < 1e-5);
    }

    #[test]
    fn a_cone_is_shaped_by_its_radii_and_height() {
        let cone = gizmo_of("surface.cone");
        let inputs = GizmoInputs::new()
            .with("bottom", words(&[1.0f32]))
            .with("top", words(&[0.25f32]))
            .with("height", words(&[2.0f32]));
        let gizmo = (cone.show)(&inputs);
        let ports: Vec<_> = gizmo.handles.iter().map(|handle| handle.port).collect();
        assert_eq!(ports, ["bottom", "top", "height"]);
        assert_eq!(gizmo.handles[1].at, [0.25, 2.0, 0.0]);
        for (handle, to, port, value) in [
            (1, [-0.5, 2.0, 0.0], "top", 0.5),
            (2, [0.0, 3.0, 0.0], "height", 3.0),
        ] {
            let edits = (cone.drag)(&inputs, &gizmo.handles[handle], to);
            assert_eq!(
                (edits[0].port, read::<f32>(&edits[0].words)[0]),
                (port, value)
            );
        }
        // Linked, the sizes are not the node's to show.
        assert_eq!(
            (cone.show)(&GizmoInputs::new().with("bottom", words(&[1.0f32]))),
            Gizmo::default()
        );
    }

    /// Where the transform of `inputs` puts the point `at`.
    fn placed(inputs: &GizmoInputs, at: Vec3) -> Vec3 {
        let vector = |port| read::<Vec3>(inputs.get(port).unwrap())[0];
        let scale = number(inputs, "scale").unwrap();
        vector("translate") + quat_from_degrees(vector("rotate")) * at * scale
    }

    #[test]
    fn a_ring_turns_a_shape_around_the_axis_it_shows() {
        let transform = gizmo_of("instance.transform");
        let degrees = Vec3::new(30.0, -50.0, 70.0);
        let center = Vec3::new(1.0, 2.0, 3.0);
        let with = |degrees: Vec3| {
            GizmoInputs::new()
                .with("translate", words(&[center]))
                .with("rotate", words(&[degrees]))
                .with("scale", words(&[2.0f32]))
        };
        let inputs = with(degrees);
        let rings: Vec<Handle> = (transform.show)(&inputs)
            .handles
            .into_iter()
            .filter(|handle| handle.shape == HandleShape::Ring)
            .collect();
        assert_eq!(rings.len(), 3);
        for (index, ring) in rings.iter().enumerate() {
            let Constraint::Turn { axis, value, .. } = ring.constraint else {
                panic!("a ring turns");
            };
            let edits = transform.moved(&inputs, ring, Move::Value(value + 25.0));
            let turned: Vec3 = read(&edits[0].words)[0];
            let mut expected = degrees;
            expected[index] += 25.0;
            assert_eq!((edits[0].port, turned), ("rotate", expected));
            // What the shape does then is a turn of as much around the axis
            // which is drawn.
            let turn = glam::Quat::from_axis_angle(Vec3::from_array(axis), 25f32.to_radians());
            for at in [Vec3::X, Vec3::Y, Vec3::Z] {
                let around = center + turn * (placed(&inputs, at) - center);
                let now = placed(&with(turned), at);
                assert!(around.distance(now) < 1e-4, "{around} is not {now}");
            }
        }
    }

    #[test]
    fn the_ends_of_an_arc_go_around_its_middle() {
        let arc = gizmo_of("curve.arc");
        let inputs = GizmoInputs::new()
            .with("radius", words(&[2.0f32]))
            .with("start", words(&[0.0f32]))
            .with("end", words(&[180.0f32]));
        let gizmo = (arc.show)(&inputs);
        let at = |index: usize| Vec3::from_array(gizmo.handles[index].at);
        assert!(at(0).distance(Vec3::Y * 2.0) < 1e-5);
        assert!(at(1).distance(Vec3::X * 2.0) < 1e-5);
        assert!(at(2).distance(Vec3::X * -2.0) < 1e-5);
        let edits = arc.moved(&inputs, &gizmo.handles[2], Move::Value(400.0));
        assert_eq!(edits[0].port, "end");
        assert_eq!(read::<f32>(&edits[0].words), [400.0]);
        let edits = arc.moved(&inputs, &gizmo.handles[0], Move::To([0.0, 3.0, 0.0]));
        assert_eq!(edits, [set("radius", 3.0)]);
    }

    #[test]
    fn the_corner_of_a_grid_spaces_its_points() {
        let grid = gizmo_of("points.grid");
        let with = |x: u32, z: u32| {
            GizmoInputs::new()
                .with("count_x", vec![x])
                .with("count_z", vec![z])
                .with("spacing", words(&[2.0f32]))
        };
        let inputs = with(7, 9);
        let gizmo = (grid.show)(&inputs);
        assert_eq!(gizmo.handles[0].at, [6.0, 0.0, 8.0]);
        let edits = (grid.drag)(&inputs, &gizmo.handles[0], [3.0, 0.0, 4.0]);
        assert_eq!(edits, [set("spacing", 1.0)]);
        // A single point is as far apart from the others as it wants.
        assert_eq!((grid.show)(&with(1, 1)), Gizmo::default());
    }

    #[test]
    fn a_plane_is_sized_by_its_corner() {
        let plane = gizmo_of("surface.plane");
        let inputs = GizmoInputs::new()
            .with("width", words(&[2.0f32]))
            .with("depth", words(&[4.0f32]));
        let gizmo = (plane.show)(&inputs);
        assert_eq!(gizmo.handles[0].at, [1.0, 0.0, 2.0]);
        assert_eq!(
            gizmo.handles[0].constraint,
            Constraint::Plane([0.0, 1.0, 0.0])
        );
        let edits = (plane.drag)(&inputs, &gizmo.handles[0], [-3.0, 0.0, 0.5]);
        let sizes: Vec<_> = edits
            .iter()
            .map(|edit| (edit.port, read::<f32>(&edit.words)[0]))
            .collect();
        assert_eq!(sizes, [("width", 6.0), ("depth", 1.0)]);
    }

    #[test]
    fn vectors_of_numbers_grow_where_they_are_dragged() {
        let combine = gizmo_of("value.combine_xyz");
        let inputs = GizmoInputs::new()
            .with("x", words(&[0.0f32, 1.0, 2.0]))
            .with("y", words(&[5.0f32]))
            .with("z", words(&[0.0f32]));
        let gizmo = (combine.show)(&inputs);
        assert_eq!(
            gizmo
                .handles
                .iter()
                .map(|handle| handle.at)
                .collect::<Vec<_>>(),
            [[0.0, 5.0, 0.0], [1.0, 5.0, 0.0], [2.0, 5.0, 0.0]]
        );
        // The third vector gets a `y` and a `z` of its own; the others keep
        // theirs.
        let edits = (combine.drag)(&inputs, &gizmo.handles[2], [2.0, 6.0, 1.0]);
        let axes: Vec<Vec<f32>> = edits.iter().map(|edit| read(&edit.words)).collect();
        assert_eq!(
            axes,
            [
                vec![0.0, 1.0, 2.0],
                vec![5.0, 5.0, 6.0],
                vec![0.0, 0.0, 1.0]
            ]
        );
        // One linked axis and there is nothing to drag.
        assert!(
            (combine.show)(&GizmoInputs::new().with("x", words(&[0.0f32])))
                .handles
                .is_empty()
        );
    }
}
