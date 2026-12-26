use glam::{EulerRot, Mat4, Vec3};
use oneiroi_core::{
    node::NodeRegistry,
    program::{Program, ProgramId, ProgramSet},
};
use oneiroi_graph::{Graph, Library};

use super::{
    outline::{RIM, RING},
    track::{ROUND, SNAP, nearest, round_step},
    *,
};

/// Shows nothing.
#[derive(Default)]
struct Nobody(ProgramSet);

impl Host for Nobody {
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R {
        read(&self.0)
    }

    fn programs_mut<R>(&mut self, write: impl FnOnce(&mut ProgramSet) -> R) -> R {
        write(&mut self.0)
    }

    fn show(&mut self, _: Option<Program>, _: impl Iterator<Item = ProgramId>, _: &NodeRegistry) {}
}

fn document() -> Document<Nobody> {
    let mut library = Library::new();
    library.insert(Graph::new("untitled"));
    Document::new(library, "", Nobody::default())
}

fn lens() -> Lens {
    let turned = Quat::from_euler(EulerRot::YXZ, 0.4, -0.3, 0.0);
    let view = Mat4::from_rotation_translation(turned, turned * Vec3::Z * 10.0);
    let projection = Mat4::perspective_infinite_reverse_rh(45f32.to_radians(), 4.0 / 3.0, 0.1);
    Lens::new(projection * view.inverse(), view, Vec2::new(800.0, 600.0))
}

const SHIFT: Held = Held {
    shift: true,
    control: false,
};
const CONTROL: Held = Held {
    shift: false,
    control: true,
};

/// A document with a transform, and that node.
fn transform() -> (Document<Nobody>, NodeId) {
    let mut document = document();
    let node = document.add_node("instance.transform", [0.0, 0.0]);
    (document, node)
}

/// A hand on the mouse over the gizmo of `node`, which edits the document
/// like the editor does.
struct Hand {
    document: Document<Nobody>,
    node: NodeId,
    state: GizmoState,
}

impl Hand {
    fn new() -> Self {
        Self::over(transform())
    }

    fn over((document, node): (Document<Nobody>, NodeId)) -> Self {
        Self {
            document,
            node,
            state: GizmoState::default(),
        }
    }

    /// Does something to the gizmo, and edits the document with what comes of it.
    fn on<R>(&mut self, act: impl FnOnce(&GizmoView<Nobody>, &mut GizmoState) -> R) -> R {
        let view = GizmoView {
            document: &self.document,
            node: self.node,
            gizmo: self.document.gizmo(self.node).unwrap(),
            lens: lens().placed(&self.document.placement(self.node)),
        };
        act(&view, &mut self.state)
    }

    fn edit(&mut self, moves: Option<Moves>) -> Option<Moves> {
        if let Some(moves) = &moves {
            let gizmo = self.document.gizmo(self.node).unwrap();
            let handle = |(index, to): &(usize, Move)| (&gizmo.handles[*index], *to);
            let moves: Vec<_> = moves.iter().map(handle).collect();
            self.document.drag_handles(self.node, &moves);
        }
        moves
    }

    fn press(&mut self, at: Vec2) {
        assert!(self.on(|view, state| view.press(state, at)));
        assert!(self.state.drags(), "nothing is at {at}");
    }

    /// Moves to `at`, and draws a frame.
    fn drag(&mut self, at: Vec2) -> Option<Moves> {
        self.on(|view, state| view.hover(state, Some(at)));
        self.redraw(at)
    }

    fn redraw(&mut self, at: Vec2) -> Option<Moves> {
        let moves = self.on(|view, state| view.follow(state, at));
        self.edit(moves)
    }

    fn release(&mut self, at: Vec2) -> Option<Moves> {
        let moves = self.on(|view, state| view.release(state, Some(at)));
        self.edit(moves)
    }

    fn hold(&mut self, held: Held) {
        self.state.hold(held);
    }

    fn cancel(&mut self) -> Option<Moves> {
        let moves = self.state.cancel();
        self.edit(moves)
    }

    /// The numbers of an input of the node.
    fn numbers(&self, input: &str) -> Vec<f32> {
        let (text, _) = self.document.input_text(self.node, input).unwrap();
        text.split(", ").map(|word| word.parse().unwrap()).collect()
    }

    /// A point on the handle of `shape` for the axis `axis`.
    fn middle_of(&self, shape: HandleShape, axis: usize) -> Vec2 {
        let gizmo = self.document.gizmo(self.node).unwrap();
        let mut like = gizmo.handles.iter().filter(|handle| handle.shape == shape);
        let mut seen = Vec::new();
        outline(&lens(), like.nth(axis).unwrap(), &mut seen);
        match shape {
            HandleShape::Patch => seen.iter().sum::<Vec2>() / 4.0,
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
        let from = hand.middle_of(HandleShape::Arrow, axis);
        hand.press(from);
        hand.drag(from + Vec2::new(60.0, 50.0));
        let at = hand.numbers("translate");
        for other in 0..3 {
            assert_eq!(at[other] != 0.0, other == axis, "arrow {axis}: {at:?}");
        }

        let mut hand = Hand::new();
        let from = hand.middle_of(HandleShape::Patch, axis);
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
    hand.hold(SHIFT);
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
    hand.hold(CONTROL);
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
    let ring = hand.middle_of(HandleShape::Ring, 1);
    hand.press(ring);
    hand.hold(CONTROL);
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
        let from = hand.middle_of(HandleShape::Ring, axis);
        hand.press(from);
        let near = nearest(direction, lens().towards(center)) * RING * lens().pixel(center);
        let turned = |degrees: f32| {
            let turn = Quat::from_axis_angle(direction, degrees.to_radians());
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
    assert!(hand.cancel().is_some());
    assert_eq!(hand.numbers("translate"), [0.0; 3]);
    assert_eq!(hand.drag(start), None, "it is not dragged anymore");
}

/// Points on the ground, 1 apart along `x`, and a hand over them.
fn points() -> Hand {
    let mut document = document();
    let node = document.add_node("value.vec3", [0.0, 0.0]);
    let at = "-1, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0";
    assert!(document.set_input(node, "values", at));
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
        self.on(|view, state| view.press(state, at) || view.press_rectangle(state, at));
        assert_eq!(self.release(at), None, "a click moves nothing");
    }

    /// The middle of what of the handles around the selected points has `shape`.
    fn around(&self, shape: HandleShape, axis: usize) -> Vec2 {
        let view = GizmoView {
            document: &self.document,
            node: self.node,
            gizmo: self.document.gizmo(self.node).unwrap(),
            lens: lens(),
        };
        let around = view.around(&self.state.selected);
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
    hand.hold(SHIFT);
    hand.click(hand.seen(0));
    assert_eq!(hand.state.selected, [3, 0]);
    hand.click(hand.seen(3));
    assert_eq!(hand.state.selected, [0]);

    // Around the two in the middle, to the ones there are.
    let margin = Vec2::splat(15.0);
    let corners = (
        hand.seen(1).min(hand.seen(2)),
        hand.seen(1).max(hand.seen(2)),
    );
    hand.on(|view, state| view.press_rectangle(state, corners.0 - margin));
    hand.release(corners.1 + margin);
    assert_eq!(hand.state.selected, [0, 1, 2]);
    hand.hold(Held::default());
    hand.on(|view, state| view.press_rectangle(state, corners.0 - margin));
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
    hand.hold(SHIFT);
    hand.click(hand.seen(2));
    hand.hold(Held::default());
    hand.press(hand.seen(2));
    hand.drag(hand.seen(2) + Vec2::new(30.0, -70.0));
    let by = hand.at(2) - Vec3::X;
    assert!(by.length() > 0.5, "{by}");
    assert!((hand.at(0) - (Vec3::NEG_X + by)).length() < 1e-5);
    assert_eq!((hand.at(1), hand.at(3)), (Vec3::ZERO, Vec3::X * 2.0));
    // All of them go back.
    hand.cancel();
    assert_eq!((hand.at(0), hand.at(2)), (Vec3::NEG_X, Vec3::X));
    assert_eq!(hand.state.selected, [0, 2]);

    // Those around them move them along an axis, by round numbers.
    let from = hand.around(HandleShape::Arrow, 1);
    hand.press(from);
    hand.hold(CONTROL);
    hand.drag(from + Vec2::new(0.0, -70.0));
    let (a, b) = (hand.at(0), hand.at(2));
    assert_eq!((a.x, a.z, b.x, b.z), (-1.0, 0.0, 1.0, 0.0));
    assert!(a.y == b.y && a.y > 0.5 && a.y == snap(a.y, 0.2), "{a} {b}");
}

#[test]
fn selected_points_are_turned_and_scaled_around_their_middle() {
    let mut hand = points();
    hand.click(hand.seen(1));
    hand.hold(SHIFT);
    hand.click(hand.seen(3));
    hand.hold(CONTROL);
    let ring = hand.around(HandleShape::Ring, 1);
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
    hand.hold(SHIFT);
    hand.click(hand.seen(3));
    hand.hold(Held::default());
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

/// What is painted is where the mouse picks it.
#[test]
fn what_is_dragged_is_marked_alone() {
    let mut hand = Hand::new();
    let from = hand.middle_of(HandleShape::Arrow, 0);
    let axes = |marks: &[Mark]| {
        let of = |tint: Tint| matches!(tint, Tint::Axis(_));
        marks.iter().filter(|mark| of(mark.tint)).count()
    };
    let marks = hand.on(|view, state| view.marks(state, None));
    // Of each axis an arrow with its head, a square and a ring.
    assert_eq!(axes(&marks), 12);
    assert!(hand.on(|view, state| view.hover(state, Some(from))));
    assert_eq!(hand.on(|view, state| view.text(state)).len(), 1);
    hand.press(from);
    let marks = hand.on(|view, state| view.marks(state, Some(from)));
    assert_eq!(axes(&marks), 0);
    let active = marks.iter().filter(|mark| mark.tint == Tint::Active);
    let on_arrow = active.flat_map(|mark| match &mark.paint {
        Paint::Line(points, _) | Paint::Area(points) => points.clone(),
    });
    let nearest = on_arrow.map(|point| point.distance(from)).reduce(f32::min);
    assert!(nearest.unwrap() < 40.0);
    hand.release(from);
    let away = Vec2::splat(3.0);
    assert!(hand.on(|view, state| view.hover(state, Some(away))));
    assert!(!hand.on(|view, state| view.hover(state, Some(away))));
}
