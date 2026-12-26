//! What is painted of a gizmo.

use std::f32::consts::TAU;

use glam::{Vec2, Vec3};
use oneiroi_nodes::meta::gizmo::{Constraint, Guide, Handle, HandleShape};

use super::{GizmoState, GizmoView, Part, outline::outline, track::main_axis};
use crate::{Host, Lens};

/// Something to paint over the picture, with the colors of the interface.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub paint: Paint,
    pub tint: Tint,
    /// From 0, which is not seen.
    pub alpha: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    /// Through all points, with a width in pixels.
    Line(Vec<Vec2>, f32),
    /// All within these corners.
    Area(Vec<Vec2>),
}

/// What a color is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tint {
    /// What is behind a dot, so it is seen on everything.
    Outline,
    /// A handle which is about no axis.
    Plain,
    /// What is not dragged.
    Guide,
    /// What is under the mouse, dragged or selected.
    Active,
    /// `x`, `y` or `z`.
    Axis(usize),
}

impl Mark {
    fn line(points: Vec<Vec2>, width: f32, tint: Tint) -> Self {
        Self {
            paint: Paint::Line(points, width),
            tint,
            alpha: 1.0,
        }
    }

    fn area(corners: Vec<Vec2>, tint: Tint) -> Self {
        Self {
            paint: Paint::Area(corners),
            tint,
            alpha: 1.0,
        }
    }

    fn faded(self, alpha: f32) -> Self {
        Self { alpha, ..self }
    }
}

impl<H: Host> GizmoView<'_, H> {
    /// All of it, in the order to paint it. The mouse is at `position`.
    pub fn marks(&self, state: &GizmoState, position: Option<Vec2>) -> Vec<Mark> {
        let mut marks = Vec::new();
        for shown in &self.gizmo.guides {
            guide(&mut marks, &self.lens, shown);
        }
        let dragged = state.drag.as_ref().map(|drag| drag.part);
        let active = state.active();
        let selected = self.selected(state);
        let around = self.around(selected);
        let handles = self.gizmo.handles.iter().enumerate();
        let handles = handles.map(|(index, handle)| (Part::Handle(index), handle));
        let around = around.iter().enumerate();
        let around = around.map(|(index, handle)| (Part::Around(index), handle));
        let mut seen = Vec::new();
        for (part, handle) in around.chain(handles) {
            let is_active = active == Some(part);
            // While one is dragged, the rest of what is around it is in the way.
            if dragged.is_some() && !is_active && handle.shape != HandleShape::Dot {
                continue;
            }
            outline(&self.lens, handle, &mut seen);
            let is_selected = matches!(part, Part::Handle(index) if selected.contains(&index));
            let tint = match is_active || is_selected {
                true => Tint::Active,
                false => tint(handle),
            };
            mark(&mut marks, handle.shape, &seen, tint, is_active);
        }
        if let Some((start, end)) = state.rectangle.zip(position) {
            let mut corners = rectangle(start.min(end), start.max(end));
            marks.push(Mark::area(corners.clone(), Tint::Active).faded(0.15));
            corners.push(corners[0]);
            marks.push(Mark::line(corners, 1.0, Tint::Active));
        }
        marks
    }
}

fn rectangle(min: Vec2, max: Vec2) -> Vec<Vec2> {
    vec![min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)]
}

/// The color of the axis `handle` is about, if it is about one.
fn tint(handle: &Handle) -> Tint {
    match (handle.shape, handle.constraint) {
        (HandleShape::Dot | HandleShape::Rim, _) => Tint::Plain,
        // What was turned before does not change what it turns.
        (HandleShape::Ring, Constraint::Turn { word, .. }) => Tint::Axis(word % 3),
        (_, Constraint::Axis(axis) | Constraint::Plane(axis) | Constraint::Turn { axis, .. }) => {
            Tint::Axis(main_axis(Vec3::from_array(axis)).max_position())
        }
        (_, Constraint::Free | Constraint::Grow { .. }) => Tint::Plain,
    }
}

fn guide(marks: &mut Vec<Mark>, lens: &Lens, guide: &Guide) {
    let mut line = |points: Vec<Vec2>| {
        if points.len() > 1 {
            marks.push(Mark::line(points, 1.5, Tint::Guide).faded(0.8));
        }
    };
    let mut draw = |points: &mut dyn Iterator<Item = Vec3>| {
        // In pieces, where some of it is behind the camera.
        let mut seen: Vec<Vec2> = Vec::new();
        for point in points {
            match lens.project(point) {
                Some(point) => seen.push(point),
                None => line(std::mem::take(&mut seen)),
            }
        }
        line(seen);
    };
    match guide {
        Guide::Point(at) => {
            if let Some(at) = lens.project(Vec3::from_array(*at)) {
                let around = (0..=16).map(|step| Vec2::from_angle(step as f32 / 16.0 * TAU));
                line(around.map(|to| at + to * 4.0).collect());
            }
        }
        Guide::Polyline(points) => draw(&mut points.iter().map(|point| Vec3::from_array(*point))),
        Guide::Circle {
            center,
            radius,
            normal,
        } => {
            let (center, normal) = (
                Vec3::from_array(*center),
                Vec3::from_array(*normal).normalize_or(Vec3::Z),
            );
            let (u, v) = normal.any_orthonormal_pair();
            draw(&mut (0..=64).map(|step| {
                let (sin, cos) = (step as f32 / 64.0 * TAU).sin_cos();
                center + (u * cos + v * sin) * *radius
            }));
        }
    }
}

fn mark(marks: &mut Vec<Mark>, shape: HandleShape, seen: &[Vec2], tint: Tint, active: bool) {
    let width = if active { 3.0 } else { 2.0 };
    match (shape, seen) {
        (HandleShape::Dot, [at, ..]) => {
            let half = if active { 5.0 } else { 4.0 };
            let square = |half: f32| rectangle(*at - half, *at + half);
            marks.push(Mark::area(square(half), Tint::Outline));
            marks.push(Mark::area(square(half - 1.0), tint));
        }
        (HandleShape::Arrow, [from, to]) => {
            let along = (*to - *from).normalize_or_zero();
            let base = *to - along * 10.0;
            let side = along.perp() * 5.0;
            marks.push(Mark::line(vec![*from, base], width, tint));
            marks.push(Mark::area(vec![*to, base + side, base - side], tint));
        }
        (HandleShape::Patch, [_, _, _, _]) => {
            let alpha = if active { 0.9 } else { 0.5 };
            marks.push(Mark::area(seen.to_vec(), tint).faded(alpha));
        }
        (HandleShape::Ring | HandleShape::Rim, [_, _, ..]) => {
            marks.push(Mark::line(seen.to_vec(), width, tint));
        }
        // It is not seen.
        (
            HandleShape::Dot
            | HandleShape::Arrow
            | HandleShape::Patch
            | HandleShape::Ring
            | HandleShape::Rim,
            _,
        ) => {}
    }
}
