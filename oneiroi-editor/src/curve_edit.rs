//! A small editor for a curve drawn as a graph over `x`: its points can be
//! dragged, a click where there is none adds one, and a right click on one
//! takes it out. What it edits is a [`CurveDrawing`].

use glam::Vec2;
use iced::{
    Color, Point, Rectangle, Renderer, Size, Theme, mouse,
    widget::canvas::{self, Event, Frame, Geometry, Path, Stroke, Text},
    window,
};

use oneiroi_document::{CurveView, remove_point};

use crate::document::CurveDrawing;

/// The editor of `drawing`. It publishes the points whenever they change,
/// once a frame at most while one is dragged: every edit runs the graph
/// again, and a mouse moves many times between two frames.
pub struct CurveEdit {
    pub drawing: CurveDrawing,
}

/// Which point is being dragged.
#[derive(Debug, Default)]
pub struct State {
    dragged: Option<usize>,
    /// What was shown when that began, see [`CurveView::dragged`].
    began: Option<CurveView>,
    /// Whether the cursor moved since the points were published.
    moved: bool,
}

/// Which part of the plane is shown in `bounds`.
fn view_of(points: &[Vec2], bounds: Rectangle) -> CurveView {
    CurveView::new(points, Vec2::new(bounds.width, bounds.height), 1.0)
}

fn vec2(point: Point) -> Vec2 {
    Vec2::new(point.x, point.y)
}

fn point(at: Vec2) -> Point {
    Point::new(at.x, at.y)
}

impl CurveEdit {
    /// The points with the dragged one under the cursor, if that moved
    /// since this was asked.
    fn take_move(
        &self,
        state: &mut State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Vec<Vec2>> {
        let index = state.dragged?;
        if !std::mem::take(&mut state.moved) {
            return None;
        }
        // Also outside of the canvas, so a point can be dragged beyond what
        // it shows, which then shows more.
        let position = cursor.position()?;
        let position = vec2(position) - Vec2::new(bounds.x, bounds.y);
        let mut points = self.drawing.points.clone();
        *points.get_mut(index)? = state.began?.dragged(position);
        Some(points)
    }

    /// The point under `position`, if there is one close enough.
    fn picked(&self, view: &CurveView, position: Point) -> Option<usize> {
        view.picked(&self.drawing.points, vec2(position))
    }
}

impl canvas::Program<Vec<Vec2>> for CurveEdit {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Vec<Vec2>>> {
        let view = view_of(&self.drawing.points, bounds);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = cursor.position_in(bounds)?;
                state.began = Some(view);
                if let Some(index) = self.picked(&view, position) {
                    state.dragged = Some(index);
                    state.moved = false;
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                // A new point, among the others by its `x`.
                let mut points = self.drawing.points.clone();
                state.dragged = Some(view.add(&mut points, vec2(position)));
                state.moved = false;
                Some(canvas::Action::publish(points).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let position = cursor.position_in(bounds)?;
                let index = self.picked(&view, position)?;
                let mut points = self.drawing.points.clone();
                Some(match remove_point(&mut points, index) {
                    true => canvas::Action::publish(points).and_capture(),
                    false => canvas::Action::capture(),
                })
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                state.dragged?;
                state.moved = true;
                Some(canvas::Action::request_redraw().and_capture())
            }
            // Still part of the frame about to be drawn.
            Event::Window(window::Event::RedrawRequested(_)) => self
                .take_move(state, bounds, cursor)
                .map(canvas::Action::publish),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragged?;
                // Where it was let go, if no frame came after it moved there.
                let last = self.take_move(state, bounds, cursor);
                state.dragged = None;
                Some(match last {
                    Some(points) => canvas::Action::publish(points),
                    None => canvas::Action::request_redraw(),
                })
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
        let palette = theme.palette();
        let view = view_of(&self.drawing.points, bounds);
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), palette.background.weak.color);

        // A line every quarter along `x`, and at `0` and `1` up `y`.
        let faint = Color {
            a: 0.25,
            ..palette.background.base.text
        };
        let grid = Stroke::default().with_width(1.0).with_color(faint);
        let line = |from: Vec2, to: Vec2| {
            Path::line(point(view.to_screen(from)), point(view.to_screen(to)))
        };
        for quarter in 0..=4 {
            let x = quarter as f32 / 4.0;
            frame.stroke(
                &line(Vec2::new(x, view.min.y), Vec2::new(x, view.max.y)),
                grid,
            );
        }
        // Each labelled inside the graph: 1 under its line, 0 over it.
        for (y, below) in [(0.0, -12.0), (1.0, 1.0)] {
            frame.stroke(
                &line(Vec2::new(view.min.x, y), Vec2::new(view.max.x, y)),
                grid,
            );
            frame.fill_text(Text {
                content: format!("{y}"),
                position: point(view.to_screen(Vec2::new(view.min.x, y)))
                    + iced::Vector::new(3.0, below),
                color: faint,
                size: 10.0.into(),
                ..Text::default()
            });
        }

        let curve = self.drawing.line();
        if curve.len() > 1 {
            let path = Path::new(|builder| {
                builder.move_to(point(view.to_screen(curve[0])));
                for next in &curve[1..] {
                    builder.line_to(point(view.to_screen(*next)));
                }
            });
            frame.stroke(
                &path,
                Stroke::default()
                    .with_width(2.0)
                    .with_color(palette.primary.base.color),
            );
        }

        let hovered = cursor
            .position_in(bounds)
            .and_then(|position| self.picked(&view, position));
        for (index, at) in self.drawing.points.iter().enumerate() {
            let active = state.dragged == Some(index) || hovered == Some(index);
            let size = if active { 9.0 } else { 7.0 };
            let center = point(view.to_screen(*at));
            let color = match active {
                true => palette.primary.strong.color,
                false => palette.background.base.text,
            };
            frame.fill_rectangle(
                center - iced::Vector::new(size / 2.0, size / 2.0),
                Size::new(size, size),
                color,
            );
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let view = view_of(&self.drawing.points, bounds);
        match (state.dragged, cursor.position_in(bounds)) {
            (Some(_), _) => mouse::Interaction::Grabbing,
            (None, Some(position)) if self.picked(&view, position).is_some() => {
                mouse::Interaction::Grab
            }
            (None, Some(_)) => mouse::Interaction::Crosshair,
            (None, None) => mouse::Interaction::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_point_is_published_once_a_frame() {
        use canvas::Program;
        let bounds = Rectangle::new(Point::new(10.0, 40.0), Size::new(220.0, 120.0));
        let points = vec![Vec2::new(0.0, 0.5), Vec2::new(1.0, 0.5)];
        let view = view_of(&points, bounds);
        let edit = CurveEdit {
            drawing: CurveDrawing {
                points: points.clone(),
                interpolation: 0,
                inline: false,
            },
        };
        let mut state = State::default();
        let mut send = |event: Event, over: Vec2| {
            let at = view.to_screen(over);
            let cursor = mouse::Cursor::Available(Point::new(bounds.x + at.x, bounds.y + at.y));
            edit.update(&mut state, &event, bounds, cursor)
                .and_then(|action| action.into_inner().0)
        };
        let press = || Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = || Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let moved = || {
            Event::Mouse(mouse::Event::CursorMoved {
                position: Point::ORIGIN,
            })
        };
        let redraw = || Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
        let near = |published: Option<Vec<Vec2>>, to: Vec2| {
            let published = published.expect("the drag is published");
            assert_eq!(published[0], points[0], "only the dragged point moves");
            assert!(published[1].distance(to) < 1e-4, "{published:?}");
        };

        assert_eq!(send(press(), points[1]), None);
        for y in [0.6, 0.7, 0.8] {
            assert_eq!(send(moved(), Vec2::new(0.9, y)), None);
        }
        let to = Vec2::new(0.9, 0.8);
        near(send(redraw(), to), to);
        assert_eq!(send(redraw(), to), None, "published already");
        let last = Vec2::new(0.7, 0.2);
        assert_eq!(send(moved(), last), None);
        near(send(release(), last), last);
        assert_eq!(send(redraw(), last), None, "it was let go");
    }

    #[test]
    fn a_point_beyond_the_graph_follows_the_mouse() {
        use canvas::Program;
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(220.0, 120.0));
        let mut edit = CurveEdit {
            drawing: CurveDrawing {
                points: vec![Vec2::ZERO, Vec2::new(0.5, 0.5), Vec2::X],
                interpolation: 0,
                inline: false,
            },
        };
        let mut state = State::default();
        let began = view_of(&edit.drawing.points, bounds);
        let mut send = |edit: &CurveEdit, event: Event, at: Vec2| {
            let cursor = mouse::Cursor::Available(point(at));
            let action = edit.update(&mut state, &event, bounds, cursor);
            action.and_then(|action| action.into_inner().0)
        };
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        send(&edit, press, began.to_screen(Vec2::splat(0.5)));
        // It shakes at the same place, while the graph grows to show the point.
        for shake in 0..100 {
            let to = Vec2::new(0.5, 3.0 + (shake % 2) as f32 * 0.01);
            let at = began.to_screen(to);
            let position = point(at);
            send(
                &edit,
                Event::Mouse(mouse::Event::CursorMoved { position }),
                at,
            );
            let redraw = window::Event::RedrawRequested(std::time::Instant::now());
            let points = send(&edit, Event::Window(redraw), at).expect("it moved");
            assert!(points[1].distance(to) < 1e-4, "{points:?}");
            edit.drawing.points = points;
        }
    }
}
