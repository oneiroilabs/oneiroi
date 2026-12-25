//! The rules which say where a node's output is before anyone looks at it, see
//! [`BoundsRule`](oneiroi_core::node::BoundsRule), which several nodes share.

use glam::Vec3;
use oneiroi_core::{
    node::Known,
    types::{Bounds, DataType},
};

use crate::curve::{
    ControlPoint, EvaluatedFrame,
    nurbs::{CurveSegment, MovingFrame},
};

/// The box input `index` is in: the one its node said, or around the points
/// themselves where they are numbers the CPU has.
pub(crate) fn given(known: &Known<'_>, index: usize) -> Option<Bounds> {
    if let Some(bounds) = known.bounds(index) {
        return Some(bounds);
    }
    let ty = known.ty(index);
    if ty.stored_as(&Vec3::INFO) {
        Some(Bounds::around(known.get::<Vec3>(index)?.iter().copied()))
    } else if ty.stored_as(&ControlPoint::INFO) {
        let points = known.get::<ControlPoint>(index)?;
        Some(Bounds::around(points.iter().map(|point| point.position)))
    } else if ty.stored_as(&EvaluatedFrame::INFO) {
        let frames = known.get::<EvaluatedFrame>(index)?;
        Some(Bounds::around(
            frames
                .iter()
                .map(|frame| MovingFrame::from(*frame).position),
        ))
    } else if ty.stored_as(&CurveSegment::INFO) {
        let segments = known.get::<CurveSegment>(index)?;
        // A curve stays between its control points as long as all of them pull.
        let points = segments.iter().flat_map(CurveSegment::bezier);
        let pulls = points.clone().all(|point| point.w > 0.0);
        pulls.then(|| Bounds::around(points.map(|point| point.truncate() / point.w)))
    } else {
        None
    }
}

/// For a node whose output is where its first input is: another form of it, a
/// part of it, or something which lies on it.
pub(crate) fn as_given(known: &Known<'_>) -> Option<Bounds> {
    given(known, 0)
}

/// Around everything in `bounds` however it is turned around `y`.
pub(crate) fn around_y(bounds: Bounds) -> Bounds {
    if bounds.is_empty() {
        return bounds;
    }
    let far = bounds.farthest();
    let radius = far.x.hypot(far.z);
    Bounds {
        min: Vec3::new(-radius, bounds.min.y, -radius),
        max: Vec3::new(radius, bounds.max.y, radius),
    }
}

/// Around everything in `bounds` however it is turned around the origin.
pub(crate) fn around_origin(bounds: Bounds) -> Bounds {
    match bounds.is_empty() {
        true => bounds,
        false => Bounds::centered(Vec3::splat(bounds.farthest().length())),
    }
}
