//! How the gizmo of a node is drawn and dragged with the mouse, the same in every
//! interface. That only says where the mouse is, and paints what
//! [`GizmoView::marks`] are.

mod marks;
mod outline;
#[cfg(test)]
mod tests;
mod track;

use glam::{Quat, Vec2, Vec3};
use oneiroi_graph::NodeId;
use oneiroi_nodes::meta::gizmo::{Constraint, Gizmo, Handle, HandleShape, Move};

use self::{
    outline::{distance, outline, within},
    track::{Track, finest, snap},
};
use crate::{Document, Host, Lens};

pub use self::marks::{Mark, Paint, Tint};

/// How close to a handle a click picks it, in pixels.
const PICK: f32 = 8.0;

/// The gizmo of a node as the camera sees it. All positions are pixels from the top
/// left of the picture.
pub struct GizmoView<'a, H> {
    pub document: &'a Document<H>,
    pub node: NodeId,
    pub gizmo: Gizmo,
    /// In the space of the node, see [`Lens::placed`].
    pub lens: Lens,
}

/// The keys which are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held {
    pub shift: bool,
    pub control: bool,
}

/// Where handles are dragged to, by their index in the gizmo.
pub type Moves = Vec<(usize, Move)>;

/// What of the overlay is grabbed, or under the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A handle of the gizmo.
    Handle(usize),
    /// One of the handles around the points which are selected, see
    /// [`GizmoView::around`].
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

/// What is done with a gizmo at the moment.
#[derive(Debug, Default)]
pub struct GizmoState {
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
    held: Held,
}

impl GizmoState {
    /// Whether a handle is dragged.
    pub fn drags(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether the mouse does something here, and nothing else should follow it.
    pub fn is_busy(&self) -> bool {
        self.drags() || self.rectangle.is_some()
    }

    /// Whether the mouse is over a handle.
    pub fn is_over(&self) -> bool {
        self.hovered.is_some()
    }

    /// Other keys are held. Returns whether a drag follows them, without the mouse.
    pub fn hold(&mut self, held: Held) -> bool {
        self.held = held;
        self.moved |= self.drags();
        self.drags()
    }
}

impl<H: Host> GizmoView<'_, H> {
    /// The left button is pressed. Returns whether a handle is there, which is dragged
    /// from now on, or a point which is selected.
    pub fn press(&self, state: &mut GizmoState, position: Vec2) -> bool {
        let Some(part) = self.picked(self.selected(state), position) else {
            return false;
        };
        state.drag = self.grab(state, part, position);
        state.moved = false;
        true
    }

    /// Selects the points within a rectangle from here to where the button is released.
    /// Returns whether there are points to select.
    pub fn press_rectangle(&self, state: &mut GizmoState, position: Vec2) -> bool {
        let selects = self.has_points();
        if selects {
            state.rectangle = Some(position);
        }
        selects
    }

    /// The mouse is at `position`, or somewhere else. Returns whether that is seen, so
    /// nothing is drawn again for a mouse over nothing.
    pub fn hover(&self, state: &mut GizmoState, position: Option<Vec2>) -> bool {
        if state.drags() {
            state.moved = true;
        }
        if state.is_busy() {
            return true;
        }
        let hovered = position.and_then(|at| self.picked(self.selected(state), at));
        // Its numbers are next to the mouse.
        let before = std::mem::replace(&mut state.hovered, hovered);
        before.or(hovered).is_some()
    }

    /// Where handles are dragged to, if the mouse moved since this was asked. To ask once
    /// a frame at most: every edit runs the graph again, and a mouse moves many times
    /// between two frames.
    pub fn follow(&self, state: &mut GizmoState, position: Vec2) -> Option<Moves> {
        state.take_move(&self.lens, Some(position))
    }

    /// The left button is released. What is dragged ends where it is let go, also if no
    /// frame came after it moved there.
    pub fn release(&self, state: &mut GizmoState, position: Option<Vec2>) -> Option<Moves> {
        if let Some(start) = state.rectangle.take() {
            let mut selected = match state.held.shift {
                true => self.selected(state).to_vec(),
                false => Vec::new(),
            };
            let mut within = self.points_within(start, position.unwrap_or(start));
            within.retain(|index| !selected.contains(index));
            selected.extend(within);
            self.select(state, selected);
            return None;
        }
        let last = state.take_move(&self.lens, position);
        let drag = state.drag.take()?;
        // A click on one of several which are selected selects it alone.
        if let (Part::Handle(index), None, false, false) = (
            drag.part,
            drag.now,
            drag.points.is_empty(),
            state.held.shift,
        ) {
            self.select(state, vec![index]);
        }
        last
    }
}

impl GizmoState {
    /// Takes back what is being done. Returns where the handles were, if some are dragged.
    pub fn cancel(&mut self) -> Option<Moves> {
        self.rectangle = None;
        Some(self.drag.take()?.back())
    }
}

/// Whether `handle` is a point which can be selected and dragged with others.
fn is_point(handle: &Handle) -> bool {
    let moves = matches!(handle.constraint, Constraint::Free | Constraint::Plane(_));
    handle.shape == HandleShape::Dot && moves
}

/// The middle of `points`.
fn middle(points: impl ExactSizeIterator<Item = Vec3>) -> Vec3 {
    let count = points.len().max(1) as f32;
    points.sum::<Vec3>() / count
}

impl<H: Host> GizmoView<'_, H> {
    /// Whether the gizmo is made of points to select. One which has arrows of its
    /// own is not.
    fn has_points(&self) -> bool {
        let handles = &self.gizmo.handles;
        handles.iter().any(is_point) && !handles.iter().any(|h| h.shape == HandleShape::Arrow)
    }

    /// What tells whether the points which are selected are of this gizmo.
    fn selects(&self) -> Option<(NodeId, usize)> {
        Some((self.node, self.gizmo.handles.len()))
    }

    fn selected<'a>(&self, state: &'a GizmoState) -> &'a [usize] {
        match state.selected_of == self.selects() {
            true => &state.selected,
            false => &[],
        }
    }

    fn select(&self, state: &mut GizmoState, selected: Vec<usize>) {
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
                handles.push(handle(Constraint::Axis(along), HandleShape::Arrow));
            }
            if normal.is_none() || is_normal(axis) {
                handles.push(handle(Constraint::Plane(along), HandleShape::Patch));
                if selected.len() > 1 {
                    let turn = Constraint::Turn {
                        center: at,
                        axis: along,
                        word,
                        value: 0.0,
                    };
                    handles.push(handle(turn, HandleShape::Ring));
                }
            }
        }
        if selected.len() > 1 {
            let grow = Constraint::Grow {
                word: 0,
                value: 1.0,
            };
            handles.push(handle(grow, HandleShape::Rim));
        }
        handles
    }

    /// What is under `position`, the closest if there are several.
    fn picked(&self, selected: &[usize], position: Vec2) -> Option<Part> {
        let mut seen = Vec::new();
        let mut distance_to = |handle: &Handle| {
            outline(&self.lens, handle, &mut seen);
            match handle.shape {
                // Anything else over it is meant instead.
                HandleShape::Patch if seen.len() == 4 && within(&seen, position) => PICK * 0.5,
                HandleShape::Patch => f32::MAX,
                HandleShape::Dot | HandleShape::Arrow | HandleShape::Ring | HandleShape::Rim => {
                    distance(&seen, position)
                }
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
    fn grab(&self, state: &mut GizmoState, part: Part, position: Vec2) -> Option<Drag> {
        let mut selected = self.selected(state).to_vec();
        let handle = match part {
            Part::Around(index) => self.around(&selected).swap_remove(index),
            Part::Handle(index) => {
                let handle = self.gizmo.handles[index].clone();
                match (self.has_points() && is_point(&handle), state.held.shift) {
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
                if state.held.shift && !selected.contains(&index) {
                    return None;
                }
                handle
            }
        };
        let several = matches!(part, Part::Around(_)) && selected.len() > 1;
        Some(Drag {
            part,
            track: Track::new(&self.lens, &handle, position)?,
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
    fn points_within(&self, a: Vec2, b: Vec2) -> Vec<usize> {
        let (min, max) = (a.min(b), a.max(b));
        let handles = self.gizmo.handles.iter().enumerate();
        handles
            .filter(|(_, handle)| is_point(handle))
            .filter_map(|(index, _)| Some((index, self.lens.project(self.at(index))?)))
            .filter(|(_, at)| at.cmpge(min).all() && at.cmple(max).all())
            .map(|(index, _)| index)
            .collect()
    }

    /// What is written next to the mouse over a handle, or while it is dragged.
    pub fn text(&self, state: &GizmoState) -> Vec<String> {
        let Some(part) = state.active() else {
            return Vec::new();
        };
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

    fn text_around(&self, state: &GizmoState, index: usize, selected: &[usize]) -> Vec<String> {
        let around = self.around(selected);
        let Some(handle) = around.get(index) else {
            return Vec::new();
        };
        let what = match handle.shape {
            HandleShape::Dot | HandleShape::Arrow | HandleShape::Patch => "Move",
            HandleShape::Ring => "Turn",
            HandleShape::Rim => "Scale",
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
            Some((_, Move::Value(value))) if handle.shape == HandleShape::Ring => {
                format!("by {}°", short(value))
            }
            Some((_, Move::Value(value))) => format!("by {}", short(value)),
        };
        vec![format!("{what} {by}")]
    }
}

impl Drag {
    /// Where each handle goes when the grabbed one goes to `to`.
    fn moves(&self, lens: &Lens, to: Move) -> Moves {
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
    fn back(self) -> Moves {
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

impl GizmoState {
    fn active(&self) -> Option<Part> {
        let dragged = self.drag.as_ref().map(|drag| drag.part);
        dragged.or(self.hovered)
    }

    /// Where handles are dragged to, if the cursor moved since this was asked.
    fn take_move(&mut self, lens: &Lens, position: Option<Vec2>) -> Option<Moves> {
        let drag = self.drag.as_mut()?;
        if !std::mem::take(&mut self.moved) {
            return None;
        }
        let start = drag.handle.stay();
        let to = drag
            .track
            .follow(lens, start, position?, drag.origin, self.held)?;
        drag.now = Some(to);
        Some(drag.moves(lens, to))
    }
}
