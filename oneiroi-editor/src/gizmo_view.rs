//! Gizmos drawn over the preview: the handles and guides of the selected
//! node, seen through the camera of the preview, and dragged in space.
//!
//! The overlay is a canvas of its own on top of the preview, so the
//! renderer of the preview knows nothing of it. It only takes the left
//! button where it hits a handle; orbiting and zooming go through to the
//! preview.

use std::f32::consts::{PI, TAU};

use glam::{Quat, Vec2, Vec3, Vec3Swizzles};
use iced::{
    Color, Point, Rectangle, Renderer, Size, Theme, keyboard, mouse,
    widget::canvas::{self, Event, Frame, Geometry, Path, Stroke, Text},
    window,
};
use oneiroi_core::types::Similarity;
use oneiroi_graph::NodeId;
use oneiroi_nodes::meta::gizmo::{Constraint, Gizmo, Guide, Handle, Move, Shape};

use crate::{document::Document, lens::Lens, style};

/// How close to a handle a click picks it, in pixels.
const PICK: f32 = 8.0;
/// Where the arrow of a handle starts and ends, in pixels from the handle.
const ARROW: [f32; 2] = [14.0, 84.0];
/// Where the square of a handle starts and ends along both of its sides.
const PATCH: [f32; 2] = [22.0, 36.0];
/// The radius of the rings, in pixels.
const RING: f32 = 64.0;
/// The radius of the circle around all of it, in pixels.
const RIM: f32 = 98.0;
/// A ring is dragged around its middle while it is seen from this far off its
/// side, as the cosine of the angle, and along the screen from closer to it.
const ROUND: f32 = 0.3;
/// What the angle, and the size, of a handle are multiples of while they snap.
const TURN_STEP: f64 = 15.0;
const GROW_STEP: f64 = 0.1;
/// How many pixels a step of a handle which moves is at least, while it snaps.
const SNAP: f32 = 12.0;

/// The gizmo of the selected node, over the preview. It publishes which
/// handles are dragged where, once a frame at most: every edit runs the graph
/// again, and a mouse moves many times between two frames.
pub struct GizmoOverlay<'a> {
    pub document: &'a Document,
    pub node: NodeId,
    pub gizmo: Gizmo,
    /// Where what the node makes is shown.
    pub place: Similarity,
}

/// What of the overlay is grabbed, or under the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A handle of the gizmo.
    Handle(usize),
    /// One of the handles around the points which are selected, see
    /// [`GizmoOverlay::around`].
    Around(usize),
}

/// What is being dragged.
#[derive(Debug, Clone)]
struct Drag {
    part: Part,
    /// The handle which is grabbed, as it was when the drag started.
    handle: Handle,
    track: Track,
    /// The points which go with it, and where they were.
    points: Vec<(usize, Vec3)>,
    /// What its places are multiples of a step away from while it snaps: from
    /// where they were for several points together, which have no place that is a
    /// number of theirs.
    origin: Vec3,
    /// Where it is dragged to by now.
    now: Option<Move>,
}

#[derive(Debug, Default)]
pub struct State {
    drag: Option<Drag>,
    /// Whether the cursor moved since where it drags to was published.
    moved: bool,
    /// What is under the cursor while nothing is dragged.
    hovered: Option<Part>,
    /// The points which are selected, and the node and how many handles it had
    /// then: they are none of another one.
    selected: Vec<usize>,
    selected_of: Option<(NodeId, usize)>,
    /// Where a rectangle around points to select was started.
    rectangle: Option<Vec2>,
    /// Shift locks a free handle to the axis it is dragged most along and adds
    /// to what is selected, and control makes any handle snap.
    modifiers: keyboard::Modifiers,
}

/// What a dragged handle follows the cursor on, and where the cursor was on it
/// when the drag started, so the handle keeps its distance to the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Track {
    /// The plane which faces the camera.
    Free {
        from: Vec3,
        normal: Vec3,
        grab: Vec3,
    },
    Plane {
        from: Vec3,
        normal: Vec3,
        grab: Vec3,
    },
    Axis {
        from: Vec3,
        axis: Vec3,
        grab: Vec3,
    },
    /// Around the line through `center` along `axis`. `last` is the angle the
    /// cursor was at last and `turned` how far it went, whole turns too.
    Around {
        center: Vec3,
        axis: Vec3,
        last: f32,
        turned: f32,
    },
    /// Along the screen, for a ring which is seen from its side: how far it
    /// turns for a pixel in each direction.
    Slide {
        grab: Vec2,
        turn: Vec2,
    },
    /// Away from `center` on the screen, `grab` pixels to begin with.
    Grow {
        center: Vec2,
        grab: f32,
    },
}

/// The largest power of ten which is at most `size`.
fn power_of_ten(size: f32) -> f64 {
    10f64.powi(f64::from(size).log10().floor() as i32)
}

/// The smallest round step which is at least `size`: 1, 2 or 5 times a power of
/// ten.
fn round_step(size: f32) -> f64 {
    let power = power_of_ten(size);
    let step = [1.0, 2.0, 5.0].map(|times| times * power);
    let fits = step.into_iter().find(|step| *step >= f64::from(size));
    fits.unwrap_or(10.0 * power)
}

fn snap(value: f32, step: f64) -> f32 {
    // By a whole number where it is one, so that a tenth is one.
    match step < 1.0 {
        true => {
            let parts = (1.0 / step).round();
            ((f64::from(value) * parts).round() / parts) as f32
        }
        false => ((f64::from(value) / step).round() * step) as f32,
    }
}

/// What a place at `at` is a multiple of: less than anybody can see, to leave out
/// digits which mean nothing.
fn finest(lens: &Lens, at: Vec3) -> f64 {
    power_of_ten(lens.pixel(at) * 0.1)
}

/// An angle as one less than half a turn either way.
fn half_turn(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

/// The axis of the world `moved` goes along the most.
fn main_axis(moved: Vec3) -> Vec3 {
    let abs = moved.abs();
    match (abs.x >= abs.y && abs.x >= abs.z, abs.y >= abs.z) {
        (true, _) => Vec3::X,
        (false, true) => Vec3::Y,
        (false, false) => Vec3::Z,
    }
}

/// The angle `position` is seen at around the line through `center` along `axis`.
fn angle(lens: &Lens, center: Vec3, axis: Vec3, position: Vec2) -> Option<f32> {
    let on = lens.on_plane(center, axis, position)? - center;
    let u = axis.any_orthonormal_vector();
    Some(on.dot(axis.cross(u)).atan2(on.dot(u)))
}

/// The direction from the middle of a ring around `axis` to where it is closest
/// to a viewer who looks along `view`.
fn nearest(axis: Vec3, view: Vec3) -> Vec3 {
    (axis * view.dot(axis) - view).normalize_or(axis.any_orthonormal_vector())
}

impl Track {
    /// What `handle` follows the cursor on when it is grabbed at `position`.
    fn new(lens: &Lens, handle: &Handle, position: Vec2) -> Option<Self> {
        let from = Vec3::from_array(handle.at);
        let on_plane = |normal| lens.on_plane(from, normal, position).unwrap_or(from);
        Some(match handle.constraint {
            Constraint::Free => {
                let normal = lens.forward();
                let grab = on_plane(normal);
                Self::Free { from, normal, grab }
            }
            Constraint::Plane(normal) => {
                let normal = Vec3::from_array(normal).normalize_or(Vec3::Z);
                let grab = on_plane(normal);
                Self::Plane { from, normal, grab }
            }
            Constraint::Axis(axis) => {
                let axis = Vec3::from_array(axis).normalize_or(Vec3::X);
                let grab = lens.on_axis(from, axis, position).unwrap_or(from);
                Self::Axis { from, axis, grab }
            }
            Constraint::Turn { center, axis, .. } => {
                let center = Vec3::from_array(center);
                let axis = Vec3::from_array(axis).normalize_or(Vec3::Z);
                let view = lens.towards(center);
                let round = view.dot(axis).abs() >= ROUND;
                match angle(lens, center, axis, position).filter(|_| round) {
                    Some(last) => Self::Around {
                        center,
                        axis,
                        last,
                        turned: 0.0,
                    },
                    None => {
                        // How a point in front moves on the screen as it turns.
                        let radius = match handle.shape {
                            Shape::Ring => RING * lens.pixel(center),
                            _ => from.distance(center),
                        };
                        let near = center + nearest(axis, view) * radius;
                        let step = axis.cross(near - center) * 0.01;
                        let moves = lens.project(near + step)? - lens.project(near)?;
                        let moves = moves / 0.01;
                        Self::Slide {
                            grab: position,
                            turn: moves / moves.length_squared().max(1.0),
                        }
                    }
                }
            }
            Constraint::Grow { .. } => {
                let center = lens.project(from)?;
                let grab = position.distance(center).max(1.0);
                Self::Grow { center, grab }
            }
        })
    }

    /// Where the handle goes with the cursor at `position`, from `start`.
    fn follow(
        &mut self,
        lens: &Lens,
        start: Move,
        position: Vec2,
        origin: Vec3,
        modifiers: keyboard::Modifiers,
    ) -> Option<Move> {
        let snaps = modifiers.control();
        // To a tenth of a pixel while it does not snap, for numbers without
        // digits nobody can see.
        let step = |at: Vec3| match snaps {
            true => round_step(lens.pixel(at) * SNAP),
            false => finest(lens, at),
        };
        let each = |to: Vec3, step| origin + (to - origin).map(|value| snap(value, step));
        let along = |to: Vec3, axis: Vec3, step| {
            let far = (to - origin).dot(axis);
            to + axis * (snap(far, step) - far)
        };
        let value = match start {
            Move::To(_) => 0.0,
            Move::Value(value) => value,
        };
        let turned = |by: f32| {
            let step = if snaps { TURN_STEP } else { 0.1 };
            Some(Move::Value(snap(value + by.to_degrees(), step)))
        };
        let to = match self {
            Self::Free { from, normal, grab } => {
                let to = *from + lens.on_plane(*from, *normal, position)? - *grab;
                match modifiers.shift() {
                    true => {
                        let axis = main_axis(to - *from);
                        let to = *from + axis * (to - *from).dot(axis);
                        along(to, axis, step(*from))
                    }
                    false => each(to, step(*from)),
                }
            }
            Self::Plane { from, normal, grab } => {
                let to = *from + lens.on_plane(*from, *normal, position)? - *grab;
                let snapped = each(to, step(*from)) - to;
                let to = to + snapped - *normal * snapped.dot(*normal);
                // Exactly where it was along an axis, without what rounding left.
                Vec3::select(normal.abs().cmpeq(Vec3::ONE), *from, to)
            }
            Self::Axis { from, axis, grab } => {
                let to = *from + lens.on_axis(*from, *axis, position)? - *grab;
                along(to, *axis, step(*from))
            }
            Self::Around {
                center,
                axis,
                last,
                turned: sum,
            } => {
                let now = angle(lens, *center, *axis, position)?;
                *sum += half_turn(now - *last);
                *last = now;
                return turned(*sum);
            }
            Self::Slide { grab, turn } => return turned((position - *grab).dot(*turn)),
            Self::Grow { center, grab } => {
                let times = position.distance(*center) / *grab;
                // From nothing, it grows by what it would be multiplied with.
                let grown = match value == 0.0 {
                    true => (times - 1.0).max(0.0),
                    false => value * times,
                };
                let step = if snaps { GROW_STEP } else { 0.001 };
                return Some(Move::Value(snap(grown, step)));
            }
        };
        Some(Move::To(to.to_array()))
    }
}

/// Where `handle` is seen on the screen: a point, or a line of them. Leaves
/// `seen` empty if it is not, or only from its side.
fn outline(lens: &Lens, handle: &Handle, seen: &mut Vec<Vec2>) {
    seen.clear();
    let at = Vec3::from_array(handle.at);
    let Some(middle) = lens.project(at) else {
        return;
    };
    let pixel = lens.pixel(at);
    let mut push = |point: Vec3| seen.extend(lens.project(point));
    let along = match handle.constraint {
        Constraint::Axis(axis) | Constraint::Plane(axis) | Constraint::Turn { axis, .. } => {
            Vec3::from_array(axis).normalize_or(Vec3::Z)
        }
        Constraint::Free | Constraint::Grow { .. } => lens.forward(),
    };
    match handle.shape {
        Shape::Dot => seen.push(middle),
        Shape::Arrow => {
            for far in ARROW {
                push(at + along * far * pixel);
            }
            // One which comes right at the viewer can not be followed.
            if matches!(seen[..], [from, to] if from.distance(to) < 12.0) {
                seen.clear();
            }
        }
        Shape::Patch => {
            if lens.towards(at).dot(along).abs() < 0.2 {
                return;
            }
            // The two other axes, for a normal which is one.
            let (u, v) = (along.yzx().abs(), along.zxy().abs());
            let [near, far] = PATCH.map(|far| far * pixel);
            for (a, b) in [(near, near), (far, near), (far, far), (near, far)] {
                push(at + u * a + v * b);
            }
        }
        Shape::Ring => {
            // Only the half in front, unless all of it is.
            let view = lens.towards(at);
            let near = nearest(along, view);
            let side = along.cross(near);
            let half = if view.dot(along).abs() > 0.98 {
                PI
            } else {
                PI / 2.0
            };
            for step in -24..=24 {
                let (sin, cos) = (step as f32 / 24.0 * half).sin_cos();
                push(at + (near * cos + side * sin) * RING * pixel);
            }
        }
        Shape::Rim => seen.extend((0..=64).map(|step| {
            let angle = step as f32 / 64.0 * TAU;
            middle + Vec2::from_angle(angle) * RIM
        })),
    }
}

/// How far `position` is from the line through `points`.
fn distance(points: &[Vec2], position: Vec2) -> f32 {
    let to_line = |pair: &[Vec2]| {
        let along = pair[1] - pair[0];
        let t = (position - pair[0]).dot(along) / along.length_squared().max(1e-6);
        position.distance(pair[0] + along * t.clamp(0.0, 1.0))
    };
    match points {
        [point] => position.distance(*point),
        _ => points.windows(2).map(to_line).fold(f32::MAX, f32::min),
    }
}

/// Whether `position` is within the corners of a square seen from anywhere.
fn within(corners: &[Vec2], position: Vec2) -> bool {
    let sides = corners.iter().zip(corners.iter().cycle().skip(1));
    let mut side = sides.map(|(a, b)| (*b - *a).perp_dot(position - *a) > 0.0);
    let first = side.next();
    side.all(|side| Some(side) == first)
}

/// Whether `handle` is a point which can be selected and dragged with others.
fn is_point(handle: &Handle) -> bool {
    let moves = matches!(handle.constraint, Constraint::Free | Constraint::Plane(_));
    handle.shape == Shape::Dot && moves
}

/// The middle of `points`.
fn middle(points: impl ExactSizeIterator<Item = Vec3>) -> Vec3 {
    let count = points.len().max(1) as f32;
    points.sum::<Vec3>() / count
}

impl GizmoOverlay<'_> {
    fn lens(&self, bounds: Rectangle) -> Option<Lens> {
        let session = self.document.session();
        let camera = session.lock().unwrap().camera?;
        Some(Lens::new(&camera, bounds.size()).placed(&self.place))
    }

    /// Whether the gizmo is made of points to select. One which has arrows of its
    /// own is not.
    fn has_points(&self) -> bool {
        let handles = &self.gizmo.handles;
        handles.iter().any(is_point) && !handles.iter().any(|h| h.shape == Shape::Arrow)
    }

    /// What tells whether the points which are selected are of this gizmo.
    fn selects(&self) -> Option<(NodeId, usize)> {
        Some((self.node, self.gizmo.handles.len()))
    }

    fn selected<'a>(&self, state: &'a State) -> &'a [usize] {
        match state.selected_of == self.selects() {
            true => &state.selected,
            false => &[],
        }
    }

    fn select(&self, state: &mut State, selected: Vec<usize>) {
        state.selected = selected;
        state.selected_of = self.selects();
    }

    fn at(&self, index: usize) -> Vec3 {
        Vec3::from_array(self.gizmo.handles[index].at)
    }

    /// The handles which move the points `selected`, and turn and scale them
    /// around their middle if there are several.
    fn around(&self, selected: &[usize]) -> Vec<Handle> {
        let Some(first) = selected.first() else {
            return Vec::new();
        };
        let at = middle(selected.iter().map(|index| self.at(*index))).to_array();
        // Points of a drawing stay in its plane.
        let normal = match self.gizmo.handles[*first].constraint {
            Constraint::Plane(normal) => Some(Vec3::from_array(normal)),
            _ => None,
        };
        let is_normal = |axis: Vec3| normal.is_some_and(|normal| normal.dot(axis).abs() > 0.5);
        let handle = |constraint, shape| Handle {
            at,
            port: "",
            element: 0,
            constraint,
            shape,
        };
        let mut handles = Vec::new();
        for (word, axis) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().enumerate() {
            let along = axis.to_array();
            if !is_normal(axis) {
                handles.push(handle(Constraint::Axis(along), Shape::Arrow));
            }
            if normal.is_none() || is_normal(axis) {
                handles.push(handle(Constraint::Plane(along), Shape::Patch));
                if selected.len() > 1 {
                    let turn = Constraint::Turn {
                        center: at,
                        axis: along,
                        word,
                        value: 0.0,
                    };
                    handles.push(handle(turn, Shape::Ring));
                }
            }
        }
        if selected.len() > 1 {
            let grow = Constraint::Grow {
                word: 0,
                value: 1.0,
            };
            handles.push(handle(grow, Shape::Rim));
        }
        handles
    }

    /// What is under `position`, the closest if there are several.
    fn picked(&self, lens: &Lens, selected: &[usize], position: Vec2) -> Option<Part> {
        let mut seen = Vec::new();
        let mut distance_to = |handle: &Handle| {
            outline(lens, handle, &mut seen);
            match handle.shape {
                // Anything else over it is meant instead.
                Shape::Patch if seen.len() == 4 && within(&seen, position) => PICK * 0.5,
                Shape::Patch => f32::MAX,
                Shape::Dot | Shape::Arrow | Shape::Ring | Shape::Rim => distance(&seen, position),
            }
        };
        let around = self.around(selected);
        let handles = self.gizmo.handles.iter().enumerate();
        let around = around.iter().enumerate();
        handles
            .map(|(index, handle)| (Part::Handle(index), distance_to(handle)))
            .collect::<Vec<_>>()
            .into_iter()
            .chain(around.map(|(index, handle)| (Part::Around(index), distance_to(handle))))
            .filter(|(_, distance)| *distance <= PICK)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(part, _)| part)
    }

    /// Grabs `part` at `position`. The points which are selected go with it.
    fn grab(&self, lens: &Lens, state: &mut State, part: Part, position: Vec2) -> Option<Drag> {
        let mut selected = self.selected(state).to_vec();
        let handle = match part {
            Part::Around(index) => self.around(&selected).swap_remove(index),
            Part::Handle(index) => {
                let handle = self.gizmo.handles[index].clone();
                match (
                    self.has_points() && is_point(&handle),
                    state.modifiers.shift(),
                ) {
                    (false, _) => selected.clear(),
                    (true, true) => match selected.iter().position(|other| *other == index) {
                        Some(at) => _ = selected.remove(at),
                        None => selected.push(index),
                    },
                    (true, false) if selected.contains(&index) => {}
                    (true, false) => selected = vec![index],
                }
                self.select(state, selected.clone());
                // Shift took it out of the ones which are selected.
                if state.modifiers.shift() && !selected.contains(&index) {
                    return None;
                }
                handle
            }
        };
        let several = matches!(part, Part::Around(_)) && selected.len() > 1;
        Some(Drag {
            part,
            track: Track::new(lens, &handle, position)?,
            origin: match several {
                true => Vec3::from_array(handle.at),
                false => Vec3::ZERO,
            },
            handle,
            points: selected
                .into_iter()
                .map(|index| (index, self.at(index)))
                .collect(),
            now: None,
        })
    }

    /// The points within the rectangle between two corners on the screen.
    fn points_within(&self, lens: &Lens, a: Vec2, b: Vec2) -> Vec<usize> {
        let (min, max) = (a.min(b), a.max(b));
        let handles = self.gizmo.handles.iter().enumerate();
        handles
            .filter(|(_, handle)| is_point(handle))
            .filter_map(|(index, _)| Some((index, lens.project(self.at(index))?)))
            .filter(|(_, at)| at.cmpge(min).all() && at.cmple(max).all())
            .map(|(index, _)| index)
            .collect()
    }

    /// What is written next to the cursor over `handle`, or while it is dragged.
    fn text(&self, state: &State, part: Part) -> Vec<String> {
        let index = match (part, self.selected(state)) {
            (Part::Handle(index), _) => index,
            // The only one there is.
            (Part::Around(_), [index]) => *index,
            (Part::Around(index), selected) => {
                return self.text_around(state, index, selected);
            }
        };
        let handle = self.gizmo.handles.get(index);
        handle.map_or(Vec::new(), |handle| {
            self.document.handle_text(self.node, handle)
        })
    }

    fn text_around(&self, state: &State, index: usize, selected: &[usize]) -> Vec<String> {
        let around = self.around(selected);
        let Some(handle) = around.get(index) else {
            return Vec::new();
        };
        let what = match handle.shape {
            Shape::Dot | Shape::Arrow | Shape::Patch => "Move",
            Shape::Ring => "Turn",
            Shape::Rim => "Scale",
        };
        let short = |value: f32| snap(value, 0.001) + 0.0;
        let drag = state.drag.as_ref();
        let now = drag.and_then(|drag| Some((drag, drag.now?)));
        let by = match now {
            None => format!("{} points", selected.len()),
            Some((drag, Move::To(to))) => {
                let by = Vec3::from_array(to) - Vec3::from_array(drag.handle.at);
                format!("by x {} y {} z {}", short(by.x), short(by.y), short(by.z))
            }
            Some((_, Move::Value(value))) if handle.shape == Shape::Ring => {
                format!("by {}°", short(value))
            }
            Some((_, Move::Value(value))) => format!("by {}", short(value)),
        };
        vec![format!("{what} {by}")]
    }
}

/// Where the cursor is on the canvas, outside of it too: a handle can be dragged
/// as far as the window goes.
fn over(cursor: mouse::Cursor, bounds: Rectangle) -> Option<Vec2> {
    let position = cursor.position()?;
    Some(Vec2::new(position.x - bounds.x, position.y - bounds.y))
}

impl Drag {
    /// Where each handle goes when the grabbed one goes to `to`.
    fn moves(&self, lens: &Lens, to: Move) -> Vec<(usize, Move)> {
        let start = Vec3::from_array(self.handle.at);
        let index = match self.part {
            Part::Handle(index) => Some(index),
            Part::Around(_) => None,
        };
        // One which is no point, and goes alone.
        if let Some(index) = index.filter(|_| self.points.is_empty()) {
            return vec![(index, to)];
        }
        let place = |(index_of, at): &(usize, Vec3)| -> Vec3 {
            match (to, self.handle.constraint) {
                // Exactly where it is dragged, whatever adding does.
                (Move::To(to), _) if Some(*index_of) == index => Vec3::from_array(to),
                (Move::To(to), _) => {
                    let by = Vec3::from_array(to).as_dvec3() - start.as_dvec3();
                    (at.as_dvec3() + by).as_vec3()
                }
                (Move::Value(value), constraint) => {
                    let from = at - start;
                    let around = match constraint {
                        Constraint::Turn { axis, .. } => {
                            Quat::from_axis_angle(Vec3::from_array(axis), value.to_radians()) * from
                        }
                        Constraint::Grow { .. }
                        | Constraint::Free
                        | Constraint::Axis(_)
                        | Constraint::Plane(_) => from * value,
                    };
                    let step = finest(lens, start);
                    (start + around).map(|value| snap(value, step))
                }
            }
        };
        let points = self.points.iter();
        points
            .map(|point| (point.0, Move::To(place(point).to_array())))
            .collect()
    }

    /// Back to where all of it was.
    fn back(self) -> Vec<(usize, Move)> {
        match (self.part, self.points.is_empty()) {
            (Part::Handle(index), true) => vec![(index, self.handle.stay())],
            _ => {
                let points = self.points.into_iter();
                let back = |(index, at): (usize, Vec3)| (index, Move::To(at.to_array()));
                points.map(back).collect()
            }
        }
    }
}

impl State {
    /// Where handles are dragged to, if the cursor moved since this was asked.
    fn take_move(&mut self, lens: &Lens, position: Option<Vec2>) -> Option<Vec<(usize, Move)>> {
        let drag = self.drag.as_mut()?;
        if !std::mem::take(&mut self.moved) {
            return None;
        }
        let start = drag.handle.stay();
        let to = drag
            .track
            .follow(lens, start, position?, drag.origin, self.modifiers)?;
        drag.now = Some(to);
        Some(drag.moves(lens, to))
    }
}

impl canvas::Program<Vec<(usize, Move)>> for GizmoOverlay<'_> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Vec<(usize, Move)>>> {
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
            state.modifiers = *modifiers;
            // A drag snaps right away, without waiting for the mouse.
            state.moved = state.drag.is_some();
            return state
                .drag
                .as_ref()
                .map(|_| canvas::Action::request_redraw());
        }
        let lens = self.lens(bounds)?;
        let position = over(cursor, bounds);
        let inside = position.filter(|_| cursor.is_over(bounds));
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = inside?;
                match self.picked(&lens, self.selected(state), position) {
                    Some(part) => state.drag = self.grab(&lens, state, part, position),
                    None if self.has_points() => state.rectangle = Some(position),
                    None => return None,
                }
                state.moved = false;
                Some(canvas::Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.rectangle.is_some() {
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                // What is under it lights up, with its numbers at the cursor:
                // nothing is drawn again for a cursor over nothing.
                if state.drag.is_none() {
                    let picked = |position| self.picked(&lens, self.selected(state), position);
                    let hovered = inside.and_then(picked);
                    let before = std::mem::replace(&mut state.hovered, hovered);
                    let shown = before.or(hovered);
                    return shown.map(|_| canvas::Action::request_redraw());
                }
                state.moved = true;
                Some(canvas::Action::request_redraw().and_capture())
            }
            // What this publishes is still part of the frame about to be
            // drawn, so the handle is where the cursor is.
            Event::Window(window::Event::RedrawRequested(_)) => state
                .take_move(&lens, position)
                .map(canvas::Action::publish),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(start) = state.rectangle.take() {
                    let mut selected = match state.modifiers.shift() {
                        true => self.selected(state).to_vec(),
                        false => Vec::new(),
                    };
                    let end = position.unwrap_or(start);
                    let mut within = self.points_within(&lens, start, end);
                    within.retain(|index| !selected.contains(index));
                    selected.extend(within);
                    self.select(state, selected);
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                // Where it was let go, if no frame came after it moved there.
                let last = state.take_move(&lens, position);
                let drag = state.drag.take()?;
                // A click on one of several which are selected selects it alone.
                if let (Part::Handle(index), None, false, false) = (
                    drag.part,
                    drag.now,
                    drag.points.is_empty(),
                    state.modifiers.shift(),
                ) {
                    self.select(state, vec![index]);
                }
                let action = match last {
                    Some(last) => canvas::Action::publish(last),
                    None => canvas::Action::request_redraw(),
                };
                Some(action.and_capture())
            }
            // Back to where it was.
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
            | Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) => {
                if state.rectangle.take().is_some() {
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                let drag = state.drag.take()?;
                Some(canvas::Action::publish(drag.back()).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let Some(lens) = self.lens(bounds) else {
            return vec![frame.into_geometry()];
        };
        let palette = theme.palette();
        for shown in &self.gizmo.guides {
            draw_guide(&mut frame, &lens, shown, palette.primary.weak.color);
        }

        let position = over(cursor, bounds);
        let dragged = state.drag.as_ref().map(|drag| drag.part);
        let active = dragged.or(state.hovered);
        let selected = self.selected(state);
        let around = self.around(selected);
        let mut seen = Vec::new();
        let handles = self.gizmo.handles.iter().enumerate();
        let handles = handles.map(|(index, handle)| (Part::Handle(index), handle));
        let around = around.iter().enumerate();
        let around = around.map(|(index, handle)| (Part::Around(index), handle));
        for (part, handle) in around.chain(handles) {
            let is_active = active == Some(part);
            // While one is dragged, the rest of what is around it is in the way.
            if dragged.is_some() && !is_active && handle.shape != Shape::Dot {
                continue;
            }
            outline(&lens, handle, &mut seen);
            let is_selected = matches!(part, Part::Handle(index) if selected.contains(&index));
            let color = match is_active || is_selected {
                true => palette.primary.strong.color,
                false => color(handle, palette.background.base.text),
            };
            draw_handle(&mut frame, handle.shape, &seen, color, is_active);
        }
        if let Some((start, end)) = state.rectangle.zip(position) {
            let (min, max) = (start.min(end), start.max(end));
            let size = max - min;
            let path = Path::rectangle(on_screen(min), Size::new(size.x, size.y));
            let color = palette.primary.strong.color;
            frame.fill(&path, Color { a: 0.15, ..color });
            frame.stroke(&path, Stroke::default().with_color(color));
        }
        if let Some((part, position)) = active.zip(position) {
            let lines = self.text(state, part);
            draw_text(&mut frame, bounds.size(), position, lines);
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some() {
            return mouse::Interaction::Grabbing;
        }
        match state.hovered {
            Some(_) => mouse::Interaction::Grab,
            None => mouse::Interaction::default(),
        }
    }
}

fn on_screen(at: Vec2) -> Point {
    Point::new(at.x, at.y)
}

/// The color of the axis `handle` is about, or `plain` if it is about none.
fn color(handle: &Handle, plain: Color) -> Color {
    let of = |axis: [f32; 3]| style::AXES[main_axis(Vec3::from_array(axis)).max_position()];
    match (handle.shape, handle.constraint) {
        (Shape::Dot | Shape::Rim, _) => plain,
        // What was turned before does not change what it turns.
        (Shape::Ring, Constraint::Turn { word, .. }) => style::AXES[word % 3],
        (_, Constraint::Axis(axis) | Constraint::Plane(axis) | Constraint::Turn { axis, .. }) => {
            of(axis)
        }
        (_, Constraint::Free | Constraint::Grow { .. }) => plain,
    }
}

fn draw_lines(frame: &mut Frame, points: &[Vec2], stroke: Stroke<'_>) {
    let path = Path::new(|path| {
        let mut points = points.iter().copied().map(on_screen);
        if let Some(first) = points.next() {
            path.move_to(first);
        }
        points.for_each(|point| path.line_to(point));
    });
    frame.stroke(&path, stroke);
}

fn draw_guide(frame: &mut Frame, lens: &Lens, guide: &Guide, color: Color) {
    let stroke = Stroke::default()
        .with_width(1.5)
        .with_color(Color { a: 0.8, ..color });
    let mut seen: Vec<Vec2> = Vec::new();
    let mut draw = |points: &mut dyn Iterator<Item = Vec3>| {
        // In pieces, where some of it is behind the camera.
        for point in points {
            match lens.project(point) {
                Some(point) => seen.push(point),
                None => {
                    draw_lines(frame, &seen, stroke);
                    seen.clear();
                }
            }
        }
        draw_lines(frame, &seen, stroke);
    };
    match guide {
        Guide::Point(at) => {
            let Some(at) = lens.project(Vec3::from_array(*at)) else {
                return;
            };
            frame.stroke(&Path::circle(on_screen(at), 4.0), stroke);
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

fn draw_handle(frame: &mut Frame, shape: Shape, seen: &[Vec2], color: Color, active: bool) {
    let width = if active { 3.0 } else { 2.0 };
    let stroke = Stroke::default().with_width(width).with_color(color);
    match shape {
        Shape::Dot => {
            let Some(at) = seen.first() else { return };
            let size = if active { 10.0 } else { 8.0 };
            let corner = Point::new(at.x - size / 2.0, at.y - size / 2.0);
            frame.fill_rectangle(corner, Size::new(size, size), Color::BLACK);
            let inner = Point::new(corner.x + 1.0, corner.y + 1.0);
            frame.fill_rectangle(inner, Size::new(size - 2.0, size - 2.0), color);
        }
        Shape::Arrow => {
            let [from, to] = *seen else { return };
            let along = (to - from).normalize_or_zero();
            let base = to - along * 10.0;
            draw_lines(frame, &[from, base], stroke);
            let side = along.perp() * 5.0;
            let head = Path::new(|path| {
                path.move_to(on_screen(to));
                path.line_to(on_screen(base + side));
                path.line_to(on_screen(base - side));
                path.close();
            });
            frame.fill(&head, color);
        }
        Shape::Patch => {
            let [a, b, c, d] = *seen else { return };
            let square = Path::new(|path| {
                path.move_to(on_screen(a));
                for corner in [b, c, d] {
                    path.line_to(on_screen(corner));
                }
                path.close();
            });
            let alpha = if active { 0.9 } else { 0.5 };
            frame.fill(&square, Color { a: alpha, ..color });
        }
        Shape::Ring | Shape::Rim => draw_lines(frame, seen, stroke),
    }
}

/// `lines` of text next to the cursor, on the side with room for them.
fn draw_text(frame: &mut Frame, size: Size, cursor: Vec2, lines: Vec<String>) {
    const LINE: f32 = 16.0;
    const PAD: f32 = 5.0;
    /// About as wide as a character is.
    const CHARACTER: f32 = 6.2;
    let longest = lines.iter().map(|line| line.chars().count()).max();
    let Some(longest) = longest else { return };
    let box_size = Size::new(
        longest as f32 * CHARACTER + 2.0 * PAD,
        lines.len() as f32 * LINE + 2.0 * PAD,
    );
    let beside = |at: f32, length: f32, room: f32| match at + 18.0 + length > room {
        true => at - 18.0 - length,
        false => at + 18.0,
    };
    let corner = Point::new(
        beside(cursor.x, box_size.width, size.width).max(0.0),
        beside(cursor.y, box_size.height, size.height).max(0.0),
    );
    frame.fill_rectangle(corner, box_size, Color::from_rgba(0.0, 0.0, 0.0, 0.7));
    for (index, line) in lines.into_iter().enumerate() {
        frame.fill_text(Text {
            content: line,
            position: Point::new(corner.x + PAD, corner.y + PAD + index as f32 * LINE),
            color: Color::WHITE,
            size: style::BODY.into(),
            ..Text::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use iced::widget::canvas::Program;
    use oneiroi_render::orbit::OrbitCamera;

    use super::*;

    const BOUNDS: Rectangle = Rectangle {
        x: 30.0,
        y: 20.0,
        width: 800.0,
        height: 600.0,
    };

    fn camera() -> OrbitCamera {
        let mut camera = OrbitCamera::default();
        camera.yaw_pitch_delta(0.4, -0.3);
        camera
    }

    fn lens() -> Lens {
        Lens::new(&camera(), BOUNDS.size())
    }

    /// A document with a transform, and that node.
    fn transform() -> (Document, NodeId) {
        let mut document = Document::default();
        let node = document.add_node("instance.transform", [0.0, 0.0]);
        document.session().lock().unwrap().camera = Some(camera());
        (document, node)
    }

    /// A hand on the mouse over the gizmo of `node`, which edits the document
    /// like the editor does.
    struct Hand {
        document: Document,
        node: NodeId,
        state: State,
    }

    impl Hand {
        fn new() -> Self {
            Self::over(transform())
        }

        fn over((document, node): (Document, NodeId)) -> Self {
            Self {
                document,
                node,
                state: State::default(),
            }
        }

        fn send(&mut self, event: Event, at: Vec2) -> Option<Vec<(usize, Move)>> {
            let gizmo = self.document.gizmo(self.node).unwrap();
            let overlay = GizmoOverlay {
                document: &self.document,
                node: self.node,
                gizmo: gizmo.clone(),
                place: self.document.placement(self.node),
            };
            let cursor = Point::new(BOUNDS.x + at.x, BOUNDS.y + at.y);
            let cursor = mouse::Cursor::Available(cursor);
            let action = overlay.update(&mut self.state, &event, BOUNDS, cursor);
            let published = action.and_then(|action| action.into_inner().0);
            if let Some(moves) = &published {
                let handle = |(index, to): &(usize, Move)| (&gizmo.handles[*index], *to);
                let moves: Vec<_> = moves.iter().map(handle).collect();
                self.document.drag_handles(self.node, &moves);
            }
            published
        }

        fn press(&mut self, at: Vec2) {
            let press = mouse::Event::ButtonPressed(mouse::Button::Left);
            assert_eq!(self.send(Event::Mouse(press), at), None);
            assert!(self.state.drag.is_some(), "nothing is at {at}");
        }

        /// Moves to `at`, and draws a frame.
        fn drag(&mut self, at: Vec2) -> Option<Vec<(usize, Move)>> {
            let position = Point::ORIGIN;
            let moved = Event::Mouse(mouse::Event::CursorMoved { position });
            assert_eq!(self.send(moved, at), None, "only a frame edits");
            self.redraw(at)
        }

        fn redraw(&mut self, at: Vec2) -> Option<Vec<(usize, Move)>> {
            let redraw = window::Event::RedrawRequested(std::time::Instant::now());
            self.send(Event::Window(redraw), at)
        }

        fn release(&mut self, at: Vec2) -> Option<Vec<(usize, Move)>> {
            let release = mouse::Event::ButtonReleased(mouse::Button::Left);
            self.send(Event::Mouse(release), at)
        }

        fn hold(&mut self, modifiers: keyboard::Modifiers) {
            let changed = keyboard::Event::ModifiersChanged(modifiers);
            self.send(Event::Keyboard(changed), Vec2::ZERO);
        }

        /// The numbers of an input of the node.
        fn numbers(&self, input: &str) -> Vec<f32> {
            let (text, _) = self.document.input_text(self.node, input).unwrap();
            text.split(", ").map(|word| word.parse().unwrap()).collect()
        }

        /// A point on the handle of `shape` for the axis `axis`.
        fn on(&self, shape: Shape, axis: usize) -> Vec2 {
            let gizmo = self.document.gizmo(self.node).unwrap();
            let mut like = gizmo.handles.iter().filter(|handle| handle.shape == shape);
            let mut seen = Vec::new();
            outline(&lens(), like.nth(axis).unwrap(), &mut seen);
            match shape {
                Shape::Patch => seen.iter().sum::<Vec2>() / 4.0,
                _ => (seen[seen.len() / 2] + seen[(seen.len() - 1) / 2]) * 0.5,
            }
        }
    }

    #[test]
    fn a_handle_keeps_under_the_cursor_and_edits_once_a_frame() {
        let mut hand = Hand::new();
        let start = lens().project(Vec3::ZERO).unwrap();
        assert_eq!(hand.redraw(start), None, "nothing is dragged");
        // A little off its middle, which it stays.
        let off = Vec2::new(3.0, -2.0);
        hand.press(start + off);
        assert_eq!(hand.redraw(start + off), None, "nothing moved yet");
        let to = start + Vec2::new(80.0, -45.0);
        assert!(hand.drag(to + off).is_some());
        assert_eq!(hand.redraw(to + off), None, "published already");
        let at = Vec3::from_slice(&hand.numbers("translate"));
        assert!(lens().project(at).unwrap().distance(to) < 0.5, "{at}");
        // Digits nobody can see are left out.
        assert_eq!(at, at.map(|value| snap(value, 0.001)));

        // Let go before the next frame, it still ends up under the cursor.
        hand.state.moved = true;
        assert!(hand.release(start + off).is_some());
        let at = Vec3::from_slice(&hand.numbers("translate"));
        assert!(at.length() < 1e-3, "{at}");
        assert_eq!(hand.drag(to), None, "it was let go");
    }

    #[test]
    fn arrows_and_patches_move_along_what_they_show() {
        for axis in 0..3 {
            let mut hand = Hand::new();
            let from = hand.on(Shape::Arrow, axis);
            hand.press(from);
            hand.drag(from + Vec2::new(60.0, 50.0));
            let at = hand.numbers("translate");
            for other in 0..3 {
                assert_eq!(at[other] != 0.0, other == axis, "arrow {axis}: {at:?}");
            }

            let mut hand = Hand::new();
            let from = hand.on(Shape::Patch, axis);
            hand.press(from);
            hand.drag(from + Vec2::new(60.0, 50.0));
            let at = hand.numbers("translate");
            for other in 0..3 {
                assert_eq!(at[other] == 0.0, other == axis, "patch {axis}: {at:?}");
            }
        }
    }

    #[test]
    fn shift_keeps_a_free_handle_on_an_axis() {
        let mut hand = Hand::new();
        let start = lens().project(Vec3::ZERO).unwrap();
        hand.press(start);
        hand.hold(keyboard::Modifiers::SHIFT);
        hand.drag(start + Vec2::new(5.0, -90.0));
        let at = hand.numbers("translate");
        assert!(at[0] == 0.0 && at[1] > 1.0 && at[2] == 0.0, "{at:?}");
    }

    #[test]
    fn control_snaps_to_round_numbers() {
        let mut hand = Hand::new();
        let start = lens().project(Vec3::ZERO).unwrap();
        hand.press(start);
        hand.drag(start + Vec2::new(77.0, -43.0));
        let loose = hand.numbers("translate");
        hand.hold(keyboard::Modifiers::CTRL);
        // Without moving the mouse.
        assert!(hand.redraw(start + Vec2::new(77.0, -43.0)).is_some());
        let at = hand.numbers("translate");
        let step = round_step(lens().pixel(Vec3::ZERO) * SNAP);
        assert_eq!(step, 0.2);
        assert_ne!(at, loose);
        for (at, loose) in at.into_iter().zip(loose) {
            assert_eq!(at, snap(at, step));
            assert!((at - loose).abs() <= 0.101, "{at} is far from {loose}");
        }

        let mut hand = Hand::new();
        let ring = hand.on(Shape::Ring, 1);
        hand.press(ring);
        hand.hold(keyboard::Modifiers::CTRL);
        hand.drag(ring + Vec2::new(40.0, 0.0));
        let y = hand.numbers("rotate")[1];
        assert!(y != 0.0 && y % 15.0 == 0.0, "{y}");
    }

    /// The point grabbed on a ring goes where the cursor does, whichever side
    /// the ring is seen from and however often it goes around.
    #[test]
    fn a_ring_turns_with_the_cursor() {
        // Seen well off its side.
        let center = Vec3::ZERO;
        for axis in 0..3 {
            let mut hand = Hand::new();
            let direction = [Vec3::X, Vec3::Y, Vec3::Z][axis];
            let facing = lens().towards(center).dot(direction).abs();
            let from = hand.on(Shape::Ring, axis);
            hand.press(from);
            let near = nearest(direction, lens().towards(center)) * RING * lens().pixel(center);
            let turned = |degrees: f32| {
                let turn = glam::Quat::from_axis_angle(direction, degrees.to_radians());
                lens().project(turn * near).unwrap()
            };
            hand.drag(turned(10.0));
            let now = hand.numbers("rotate");
            assert!((now[axis] - 10.0).abs() < 1.5, "{axis}: {now:?}");
            if facing > ROUND {
                (1..=15).for_each(|step| _ = hand.drag(turned(10.0 + step as f32 * 30.0)));
                let now = hand.numbers("rotate");
                assert!((now[axis] - 460.0).abs() < 1.5, "{axis}: {now:?}");
            }
        }
    }

    #[test]
    fn the_rim_scales_by_how_far_it_is_pulled() {
        let mut hand = Hand::new();
        let middle = lens().project(Vec3::ZERO).unwrap();
        let right = middle + Vec2::new(RIM, 0.0);
        hand.press(right);
        hand.drag(middle + Vec2::new(RIM * 2.5, 0.0));
        assert_eq!(hand.numbers("scale"), [2.5]);
        hand.drag(middle + Vec2::new(0.0, RIM * 0.5));
        assert_eq!(hand.numbers("scale"), [0.5]);
    }

    #[test]
    fn escape_takes_a_drag_back() {
        let mut hand = Hand::new();
        let start = lens().project(Vec3::ZERO).unwrap();
        hand.press(start);
        hand.drag(start + Vec2::new(77.0, -43.0));
        assert_ne!(hand.numbers("translate"), [0.0; 3]);
        let escape = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        assert!(hand.send(escape, start).is_some());
        assert_eq!(hand.numbers("translate"), [0.0; 3]);
        assert_eq!(hand.drag(start), None, "it is not dragged anymore");
    }

    /// Points on the ground, 1 apart along `x`, and a hand over them.
    fn points() -> Hand {
        let mut document = Document::default();
        let node = document.add_node("value.vec3", [0.0, 0.0]);
        let at = "-1, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0";
        assert!(document.set_input(node, "values", at));
        document.session().lock().unwrap().camera = Some(camera());
        Hand::over((document, node))
    }

    impl Hand {
        fn at(&self, index: usize) -> Vec3 {
            Vec3::from_slice(&self.numbers("values")[index * 3..])
        }

        fn seen(&self, index: usize) -> Vec2 {
            lens().project(self.at(index)).unwrap()
        }

        fn click(&mut self, at: Vec2) {
            let press = mouse::Event::ButtonPressed(mouse::Button::Left);
            self.send(Event::Mouse(press), at);
            assert_eq!(self.release(at), None, "a click moves nothing");
        }

        /// The middle of what of the handles around the selected points has `shape`.
        fn around(&self, shape: Shape, axis: usize) -> Vec2 {
            let overlay = GizmoOverlay {
                document: &self.document,
                node: self.node,
                gizmo: self.document.gizmo(self.node).unwrap(),
                place: Similarity::IDENTITY,
            };
            let around = overlay.around(&self.state.selected);
            let mut like = around.iter().filter(|handle| handle.shape == shape);
            let mut seen = Vec::new();
            outline(&lens(), like.nth(axis).unwrap(), &mut seen);
            (seen[seen.len() / 2] + seen[(seen.len() - 1) / 2]) * 0.5
        }
    }

    #[test]
    fn points_are_selected_by_clicks_and_a_rectangle() {
        let mut hand = points();
        hand.click(hand.seen(1));
        assert_eq!(hand.state.selected, [1]);
        hand.click(hand.seen(3));
        assert_eq!(hand.state.selected, [3]);
        hand.hold(keyboard::Modifiers::SHIFT);
        hand.click(hand.seen(0));
        assert_eq!(hand.state.selected, [3, 0]);
        hand.click(hand.seen(3));
        assert_eq!(hand.state.selected, [0]);

        // Around the two in the middle, to the ones there are.
        let margin = Vec2::splat(15.0);
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let corners = (
            hand.seen(1).min(hand.seen(2)),
            hand.seen(1).max(hand.seen(2)),
        );
        hand.send(press.clone(), corners.0 - margin);
        hand.release(corners.1 + margin);
        assert_eq!(hand.state.selected, [0, 1, 2]);
        hand.hold(keyboard::Modifiers::empty());
        hand.send(press, corners.0 - margin);
        hand.release(corners.1 + margin);
        assert_eq!(hand.state.selected, [1, 2]);
        // One of several, clicked without a drag, is the only one then.
        hand.click(hand.seen(2));
        assert_eq!(hand.state.selected, [2]);
        hand.click(Vec2::new(5.0, 5.0));
        assert!(hand.state.selected.is_empty());
    }

    #[test]
    fn selected_points_are_dragged_together() {
        let mut hand = points();
        hand.click(hand.seen(0));
        hand.hold(keyboard::Modifiers::SHIFT);
        hand.click(hand.seen(2));
        hand.hold(keyboard::Modifiers::empty());
        hand.press(hand.seen(2));
        hand.drag(hand.seen(2) + Vec2::new(30.0, -70.0));
        let by = hand.at(2) - Vec3::X;
        assert!(by.length() > 0.5, "{by}");
        assert!((hand.at(0) - (Vec3::NEG_X + by)).length() < 1e-5);
        assert_eq!((hand.at(1), hand.at(3)), (Vec3::ZERO, Vec3::X * 2.0));
        // All of them go back.
        let right = mouse::Event::ButtonPressed(mouse::Button::Right);
        hand.send(Event::Mouse(right), Vec2::ZERO);
        assert_eq!((hand.at(0), hand.at(2)), (Vec3::NEG_X, Vec3::X));
        assert_eq!(hand.state.selected, [0, 2]);

        // Those around them move them along an axis, by round numbers.
        let from = hand.around(Shape::Arrow, 1);
        hand.press(from);
        hand.hold(keyboard::Modifiers::CTRL);
        hand.drag(from + Vec2::new(0.0, -70.0));
        let (a, b) = (hand.at(0), hand.at(2));
        assert_eq!((a.x, a.z, b.x, b.z), (-1.0, 0.0, 1.0, 0.0));
        assert!(a.y == b.y && a.y > 0.5 && a.y == snap(a.y, 0.2), "{a} {b}");
    }

    #[test]
    fn selected_points_are_turned_and_scaled_around_their_middle() {
        let mut hand = points();
        hand.click(hand.seen(1));
        hand.hold(keyboard::Modifiers::SHIFT);
        hand.click(hand.seen(3));
        hand.hold(keyboard::Modifiers::CTRL);
        let ring = hand.around(Shape::Ring, 1);
        hand.press(ring);
        hand.drag(ring + Vec2::new(40.0, 0.0));
        // They were at 0 and 2, so they keep 1 away from 1.
        let (a, b) = (hand.at(1) - Vec3::X, hand.at(3) - Vec3::X);
        assert!((a + b).length() < 2e-3 && (a.length() - 1.0).abs() < 1e-3);
        assert!(a.y == 0.0 && a.z != 0.0);
        let degrees = (-b.z).atan2(b.x).to_degrees();
        let off = (degrees / 15.0 - (degrees / 15.0).round()).abs();
        assert!(off < 0.01 && degrees.abs() > 10.0, "{degrees}");
        hand.release(ring + Vec2::new(40.0, 0.0));

        let mut hand = points();
        hand.click(hand.seen(1));
        hand.hold(keyboard::Modifiers::SHIFT);
        hand.click(hand.seen(3));
        hand.hold(keyboard::Modifiers::empty());
        let middle = lens().project(Vec3::X).unwrap();
        hand.press(middle + Vec2::new(0.0, RIM));
        hand.drag(middle + Vec2::new(0.0, RIM * 2.0));
        assert_eq!((hand.at(1), hand.at(3)), (Vec3::NEG_X, Vec3::X * 3.0));
        assert_eq!((hand.at(0), hand.at(2)), (Vec3::NEG_X, Vec3::X));
    }

    #[test]
    fn steps_are_round_numbers_large_enough_to_hit() {
        for (size, step) in [
            (0.013, 0.02),
            (0.5, 0.5),
            (0.051, 0.1),
            (3.0, 5.0),
            (7.0, 10.0),
        ] {
            assert!((round_step(size) - step).abs() < 1e-9, "{size}");
        }
        assert_eq!(snap(0.3, 0.1), 0.3);
        assert_eq!(snap(13.0, 5.0), 15.0);
    }
}
