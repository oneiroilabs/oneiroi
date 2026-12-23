//! Picks a color: how strong it is over how bright, beside a strip of all hues.
//!
//! A graph has colors as light adds up, but half as much light does not look half as
//! bright. The picker works on what a screen is told, where equal steps look alike.

use iced::{
    Color, Point, Rectangle, Renderer, Size, Theme, mouse,
    widget::canvas::{self, Event, Frame, Geometry, Path, Stroke, gradient::Linear},
    window,
};

/// How wide the strip of hues is, and how far from the square.
const STRIP: f32 = 14.0;
const GAP: f32 = 6.0;
/// In how many columns the square is drawn, each a gradient.
const COLUMNS: usize = 48;

/// A color as a screen shows it, by its hue, saturation and value, each from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsv {
    pub hue: f32,
    pub saturation: f32,
    pub value: f32,
}

/// What a screen is told to show the light `x`.
fn encoded(x: f32) -> f32 {
    match x <= 0.0031308 {
        true => x * 12.92,
        false => 1.055 * x.powf(1.0 / 2.4) - 0.055,
    }
}

fn decoded(x: f32) -> f32 {
    match x <= 0.04045 {
        true => x / 12.92,
        false => ((x + 0.055) / 1.055).powf(2.4),
    }
}

impl Hsv {
    /// The color of the light `linear`, each part from 0 to 1. A grey has no hue and
    /// black no saturation, so those stay as they are in `before`.
    pub fn of(linear: [f32; 3], before: Option<Hsv>) -> Self {
        let [r, g, b] = linear.map(|x| encoded(x.clamp(0.0, 1.0)));
        let value = r.max(g).max(b);
        let range = value - r.min(g).min(b);
        let hue = match range {
            0.0 => before.map_or(0.0, |before| before.hue),
            _ if value == r => ((g - b) / range).rem_euclid(6.0) / 6.0,
            _ if value == g => ((b - r) / range + 2.0) / 6.0,
            _ => ((r - g) / range + 4.0) / 6.0,
        };
        let saturation = match value {
            0.0 => before.map_or(0.0, |before| before.saturation),
            _ => range / value,
        };
        Self {
            hue,
            saturation,
            value,
        }
    }

    /// What a screen is told to show it.
    fn screen(self) -> [f32; 3] {
        [5.0, 3.0, 1.0].map(|offset| {
            let k = (offset + self.hue * 6.0) % 6.0;
            let part = k.min(4.0 - k).clamp(0.0, 1.0);
            self.value * (1.0 - self.saturation * part)
        })
    }

    pub fn color(self) -> Color {
        let [r, g, b] = self.screen();
        Color::from_rgb(r, g, b)
    }

    /// Its light, as a graph has it.
    pub fn linear(self) -> [f32; 3] {
        self.screen().map(decoded)
    }

    /// Like `#c08040`.
    pub fn hex(self) -> String {
        let [r, g, b] = self.screen().map(|x| (x * 255.0).round() as u8);
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// The light of a color like `#c08040`, also without the `#` and as `c84`.
pub fn parse_hex(text: &str) -> Option<[f32; 3]> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    let digits: Vec<u32> = digits
        .chars()
        .map(|digit| digit.to_digit(16))
        .collect::<Option<_>>()?;
    let bytes = match digits[..] {
        [r, g, b] => [r * 17, g * 17, b * 17],
        [r1, r2, g1, g2, b1, b2] => [r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2],
        _ => return None,
    };
    Some(bytes.map(|byte| decoded(byte as f32 / 255.0)))
}

/// Picks another color than `color`. It publishes at most once a frame while it is
/// dragged, see [`crate::curve_edit::CurveEdit`].
pub struct ColorPicker {
    pub color: Hsv,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Square,
    Hues,
}

#[derive(Debug, Default)]
pub struct State {
    dragged: Option<Part>,
    /// Whether the cursor moved since a color was published.
    moved: bool,
    /// The square and the strip, by the hue and the size they were drawn for.
    drawn: canvas::Cache,
    drawn_for: std::cell::Cell<Option<(f32, Size)>>,
}

fn square(size: Size) -> Size {
    Size::new((size.width - STRIP - GAP).max(1.0), size.height)
}

impl ColorPicker {
    /// The color at `position` of `part`, or the closest one.
    fn at(&self, part: Part, position: Point, size: Size) -> Hsv {
        let down = (position.y / size.height).clamp(0.0, 1.0);
        match part {
            Part::Square => Hsv {
                saturation: (position.x / square(size).width).clamp(0.0, 1.0),
                value: 1.0 - down,
                ..self.color
            },
            // The end of the strip is its start again, and would jump there.
            Part::Hues => Hsv {
                hue: down.min(0.9999),
                ..self.color
            },
        }
    }

    fn take_move(
        &self,
        state: &mut State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Hsv> {
        let part = state.dragged?;
        if !std::mem::take(&mut state.moved) {
            return None;
        }
        // Beyond the edges as well, to get all the way to them.
        let position = cursor.position()?;
        let position = Point::new(position.x - bounds.x, position.y - bounds.y);
        Some(self.at(part, position, bounds.size()))
    }
}

impl canvas::Program<Hsv> for ColorPicker {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Hsv>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = cursor.position_in(bounds)?;
                let part = match position.x < square(bounds.size()).width + GAP / 2.0 {
                    true => Part::Square,
                    false => Part::Hues,
                };
                state.dragged = Some(part);
                state.moved = false;
                let color = self.at(part, position, bounds.size());
                Some(canvas::Action::publish(color).and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                state.dragged?;
                state.moved = true;
                Some(canvas::Action::request_redraw().and_capture())
            }
            Event::Window(window::Event::RedrawRequested(_)) => self
                .take_move(state, bounds, cursor)
                .map(canvas::Action::publish),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragged?;
                let last = self.take_move(state, bounds, cursor);
                state.dragged = None;
                last.map(canvas::Action::publish)
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let size = bounds.size();
        let square = square(size);
        let drawn_for = Some((self.color.hue, size));
        if state.drawn_for.replace(drawn_for) != drawn_for {
            state.drawn.clear();
        }
        let colors = state.drawn.draw(renderer, size, |frame| {
            let width = square.width / COLUMNS as f32;
            for column in 0..COLUMNS {
                let top = Hsv {
                    hue: self.color.hue,
                    saturation: (column as f32 + 0.5) / COLUMNS as f32,
                    value: 1.0,
                };
                let fill = Linear::new(Point::ORIGIN, Point::new(0.0, size.height))
                    .add_stop(0.0, top.color())
                    .add_stop(1.0, Color::BLACK);
                let left = Point::new(column as f32 * width, 0.0);
                // A little wider, so that nothing shines through between two.
                let column = Size::new((width + 0.5).min(square.width - left.x), size.height);
                frame.fill_rectangle(left, column, fill);
            }
            let hues = (0..=6).fold(
                Linear::new(Point::ORIGIN, Point::new(0.0, size.height)),
                |hues, sixth| {
                    let hue = Hsv {
                        hue: sixth as f32 / 6.0,
                        saturation: 1.0,
                        value: 1.0,
                    };
                    hues.add_stop(hue.hue, hue.color())
                },
            );
            let strip = Point::new(square.width + GAP, 0.0);
            frame.fill_rectangle(strip, Size::new(STRIP, size.height), hues);
        });

        // Where the color is, white around black, to be seen on any.
        let mut marks = Frame::new(renderer, size);
        let at = Point::new(
            self.color.saturation * square.width,
            (1.0 - self.color.value) * size.height,
        );
        let hue = Point::new(square.width + GAP, self.color.hue * size.height);
        for (color, width) in [(Color::BLACK, 3.0), (Color::WHITE, 1.5)] {
            let stroke = Stroke::default().with_color(color).with_width(width);
            marks.stroke(&Path::circle(at, 4.0), stroke);
            let line = Path::line(hue, Point::new(hue.x + STRIP, hue.y));
            marks.stroke(&line, stroke);
        }
        vec![colors, marks.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match cursor.is_over(bounds) {
            true => mouse::Interaction::Crosshair,
            false => mouse::Interaction::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_color_comes_back_from_what_is_picked() {
        // One in each sixth of the hues, and the ones between them.
        let parts = [0.0, 0.2, 0.7, 1.0];
        for r in parts {
            for g in parts {
                for b in parts {
                    let color = Hsv::of([r, g, b], None);
                    let back = color.linear();
                    assert!(close(back, [r, g, b]), "{r} {g} {b}: {back:?}");
                }
            }
        }
    }

    #[test]
    fn colors_are_the_ones_of_image_editors() {
        let orange = parse_hex("#ff8000").unwrap();
        // Half of what a screen is told is about a fifth of the light.
        assert!(close(orange, [1.0, 0.2158, 0.0]), "{orange:?}");
        let hsv = Hsv::of(orange, None);
        assert!((hsv.hue * 360.0 - 30.1).abs() < 0.1, "{hsv:?}");
        assert_eq!(hsv.hex(), "#ff8000");
        assert_eq!(parse_hex("f80"), parse_hex("#ff8800"));
        for wrong in ["", "#ff80", "red", "#ff80000"] {
            assert_eq!(parse_hex(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_hue_is_not_lost_on_the_way_through_grey_and_black() {
        let blue = Hsv {
            hue: 0.6,
            saturation: 0.5,
            value: 0.8,
        };
        let grey = Hsv {
            saturation: 0.0,
            ..blue
        };
        assert_eq!(Hsv::of(grey.linear(), Some(blue)).hue, 0.6);
        let black = Hsv::of([0.0; 3], Some(blue));
        assert_eq!((black.hue, black.saturation), (0.6, 0.5));
    }
}
