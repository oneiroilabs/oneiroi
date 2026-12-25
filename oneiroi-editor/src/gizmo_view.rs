//! Gizmos drawn over the preview: the handles and guides of the selected
//! node, seen through the camera of the preview, and dragged in space.
//!
//! The overlay is a canvas of its own on top of the preview, so the
//! renderer of the preview knows nothing of it. It only takes the left
//! button where it hits a handle; orbiting and zooming go through to the
//! preview. What is drawn and dragged is up to [`GizmoView`].

use glam::Vec2;
use iced::{
    Color, Point, Rectangle, Renderer, Size, Theme, keyboard, mouse,
    widget::canvas::{self, Event, Frame, Geometry, Path, Stroke, Text},
    window,
};
use oneiroi_core::types::Similarity;
use oneiroi_document::{GizmoState, GizmoView, Held, Lens, Mark, Moves, Paint, Tint};
use oneiroi_graph::NodeId;
use oneiroi_nodes::meta::gizmo::Gizmo;

use crate::{document::Document, session::Shared, style};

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

impl GizmoOverlay<'_> {
    fn view(&self, bounds: Rectangle) -> Option<GizmoView<'_, Shared>> {
        let session = self.document.session();
        let camera = session.lock().unwrap().camera?;
        let size = Vec2::new(bounds.width.max(1.0), bounds.height.max(1.0));
        let projection = camera.view_projection(size.x / size.y);
        Some(GizmoView {
            document: self.document,
            node: self.node,
            gizmo: self.gizmo.clone(),
            lens: Lens::new(projection, camera.world_from_view(), size).placed(&self.place),
        })
    }
}

/// Where the cursor is on the canvas, outside of it too: a handle can be dragged
/// as far as the window goes.
fn over(cursor: mouse::Cursor, bounds: Rectangle) -> Option<Vec2> {
    let position = cursor.position()?;
    Some(Vec2::new(position.x - bounds.x, position.y - bounds.y))
}

impl canvas::Program<Moves> for GizmoOverlay<'_> {
    type State = GizmoState;

    fn update(
        &self,
        state: &mut GizmoState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Moves>> {
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
            // A drag snaps right away, without waiting for the mouse.
            let follows = state.hold(Held {
                shift: modifiers.shift(),
                control: modifiers.control(),
            });
            return follows.then(canvas::Action::request_redraw);
        }
        let position = over(cursor, bounds);
        let inside = position.filter(|_| cursor.is_over(bounds));
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let (view, position) = (self.view(bounds)?, inside?);
                let taken = view.press(state, position) || view.press_rectangle(state, position);
                taken.then(|| canvas::Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let seen = self.view(bounds)?.hover(state, inside);
                let action = seen.then(canvas::Action::request_redraw);
                match state.is_busy() {
                    true => action.map(canvas::Action::and_capture),
                    false => action,
                }
            }
            // What this publishes is still part of the frame about to be
            // drawn, so the handle is where the cursor is.
            Event::Window(window::Event::RedrawRequested(_)) if state.drags() => self
                .view(bounds)?
                .follow(state, position?)
                .map(canvas::Action::publish),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.is_busy() => {
                let action = match self.view(bounds)?.release(state, position) {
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
            }) if state.is_busy() => {
                let action = match state.cancel() {
                    Some(back) => canvas::Action::publish(back),
                    None => canvas::Action::request_redraw(),
                };
                Some(action.and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &GizmoState,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let Some(view) = self.view(bounds) else {
            return vec![frame.into_geometry()];
        };
        let position = over(cursor, bounds);
        for mark in view.marks(state, position) {
            paint(&mut frame, &mark, theme);
        }
        if let Some(position) = position {
            draw_text(&mut frame, bounds.size(), position, view.text(state));
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &GizmoState,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match (state.drags(), state.is_over()) {
            (true, _) => mouse::Interaction::Grabbing,
            (false, true) => mouse::Interaction::Grab,
            (false, false) => mouse::Interaction::default(),
        }
    }
}

fn paint(frame: &mut Frame, mark: &Mark, theme: &Theme) {
    let palette = theme.palette();
    let color = match mark.tint {
        Tint::Outline => Color::BLACK,
        Tint::Plain => palette.background.base.text,
        Tint::Guide => palette.primary.weak.color,
        Tint::Active => palette.primary.strong.color,
        Tint::Axis(axis) => style::AXES[axis],
    };
    let color = Color {
        a: mark.alpha,
        ..color
    };
    let (Paint::Line(points, _) | Paint::Area(points)) = &mark.paint;
    let path = Path::new(|path| {
        let mut points = points.iter().map(|at| Point::new(at.x, at.y));
        if let Some(first) = points.next() {
            path.move_to(first);
        }
        points.for_each(|point| path.line_to(point));
        if matches!(mark.paint, Paint::Area(_)) {
            path.close();
        }
    });
    match mark.paint {
        Paint::Line(_, width) => {
            let stroke = Stroke::default().with_width(width).with_color(color);
            frame.stroke(&path, stroke);
        }
        Paint::Area(_) => frame.fill(&path, color),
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
    use oneiroi_nodes::meta::gizmo::Move;
    use oneiroi_render::orbit::OrbitCamera;

    use super::*;

    const BOUNDS: Rectangle = Rectangle {
        x: 30.0,
        y: 20.0,
        width: 800.0,
        height: 600.0,
    };

    /// How a handle is dragged is tested with [`GizmoView`]. This is about when it is asked.
    #[test]
    fn a_drag_is_published_once_a_frame_and_taken_back() {
        let mut document = Document::default();
        let node = document.add_node("instance.transform", [0.0, 0.0]);
        // Looks at the middle, which is where the handle is.
        document.session().lock().unwrap().camera = Some(OrbitCamera::default());
        let overlay = GizmoOverlay {
            document: &document,
            node,
            gizmo: document.gizmo(node).unwrap(),
            place: Similarity::IDENTITY,
        };
        let mut state = GizmoState::default();
        let mut send = |event: Event, x: f32| {
            let cursor = mouse::Cursor::Available(Point::new(BOUNDS.center_x() + x, 320.0));
            let action = overlay.update(&mut state, &event, BOUNDS, cursor);
            action.and_then(|action| action.into_inner().0)
        };
        let position = Point::ORIGIN;
        let moved = || Event::Mouse(mouse::Event::CursorMoved { position });
        let frame = || Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
        let button = |event: fn(mouse::Button) -> mouse::Event, button| Event::Mouse(event(button));
        let press = button(mouse::Event::ButtonPressed, mouse::Button::Left);
        assert_eq!(send(press, 0.0), None);
        assert_eq!(send(moved(), 40.0), None);
        assert_eq!(send(moved(), 80.0), None, "only a frame edits");
        let moves = send(frame(), 80.0).unwrap();
        let [(0, Move::To(to))] = moves[..] else {
            panic!("{moves:?}");
        };
        // 600 pixels are what 45 degrees see from 10 away.
        assert!((to[0] - 80.0 / 600.0 * 8.284).abs() < 0.01, "{to:?}");
        assert_eq!(send(frame(), 80.0), None, "published already");
        let right = button(mouse::Event::ButtonPressed, mouse::Button::Right);
        assert_eq!(send(right, 80.0), Some(vec![(0, Move::To([0.0; 3]))]));
        assert_eq!(send(moved(), 40.0), None);
        assert_eq!(send(frame(), 40.0), None, "it is not dragged anymore");
    }
}
