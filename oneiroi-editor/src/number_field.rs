//! A field for a number, which is dragged to change it and clicked to type into it.
//!
//! What is typed into is a field of iced. While it has no focus, a press on it is
//! kept from it until the button is let go: with the cursor moved it was a drag, else
//! a click which puts the focus there. So Tab goes from field to field as anywhere.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::{Focusable, TextInput as Text};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Shell, renderer};
use iced::keyboard::{self, Modifiers};
use iced::{Element, Event, Length, Rectangle, Size, Theme, mouse, touch, window};
use oneiroi_core::types::Scalar;
use oneiroi_nodes::meta::Quantity;

/// How far the cursor moves before a press is a drag.
const DRAG: f32 = 3.0;

/// How a number is changed by dragging.
#[derive(Debug, Clone, Copy)]
pub struct Number {
    pub value: f64,
    pub scalar: Scalar,
    pub quantity: Quantity,
}

impl Number {
    /// The limits of its quantity, and of what an integer can be.
    fn limits(&self) -> [f64; 2] {
        let [min, max] = self.quantity.limits().map(f64::from);
        match self.scalar {
            Scalar::F32 => [min, max],
            Scalar::U32 => [min.max(0.0), max.min(f64::from(u32::MAX))],
        }
    }

    /// Where between its limits it is, from 0 to 1, if both are near enough to
    /// show that.
    fn part(&self) -> Option<f32> {
        let [min, max] = self.quantity.limits();
        let shown = max - min <= 1.0;
        shown.then(|| (self.value as f32 - min) / (max - min))
    }

    /// The number after dragging it by `pixels`, before it is rounded, and as it
    /// is shown. Shift goes slower, control faster.
    fn dragged(&self, pixels: f32, modifiers: Modifiers) -> (f64, String) {
        let speed = match (modifiers.shift(), modifiers.command()) {
            (true, _) => 0.1,
            (false, true) => 10.0,
            (false, false) => 1.0,
        };
        let step = self.quantity.step(self.value) * speed;
        let [min, max] = self.limits();
        let value = (self.value + f64::from(pixels) * step).clamp(min, max);
        let text = match self.scalar {
            Scalar::U32 => (value.round() as u32).to_string(),
            Scalar::F32 => {
                // To the power of ten the step is, so that no digits are left
                // over which nobody dragged.
                let digits = (-step.log10().floor()).clamp(0.0, 6.0);
                let scale = 10f64.powf(digits);
                let rounded = (value * scale).round() / scale;
                // No `-0`.
                ((rounded + 0.0) as f32).to_string()
            }
        };
        (value, text)
    }
}

/// See [`number_field`].
pub struct NumberField<'a, Message> {
    field: Element<'a, Message>,
    number: Number,
    on_drag: Box<dyn Fn(String) -> Message + 'a>,
    on_leave: Message,
}

/// Makes `field` a field for `number`. `on_drag` gets the number as text for every frame of a drag, `on_leave` is
/// sent when the field lost the focus.
pub fn number_field<'a, Message: Clone + 'a>(
    field: iced::widget::TextInput<'a, Message>,
    number: Number,
    on_drag: impl Fn(String) -> Message + 'a,
    on_leave: Message,
) -> NumberField<'a, Message> {
    NumberField {
        field: field._boxed(),
        number,
        on_drag: Box::new(on_drag),
        on_leave,
    }
}

#[derive(Debug, Default)]
struct State {
    press: Option<Press>,
    focused: bool,
    modifiers: Modifiers,
}

#[derive(Debug)]
struct Press {
    /// Where the cursor was last.
    x: f32,
    /// How far it went since the button is down.
    moved: f32,
    /// The number without rounding, `None` until it is a drag. What is rounded away
    /// would never add up to a step otherwise.
    dragged: Option<Number>,
    /// Where it is now, until that is published.
    text: Option<String>,
}

/// Asks the field whether it has the focus.
struct IsFocused(bool);

impl Operation for IsFocused {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        self.0 |= state.is_focused();
    }
}

/// Puts the focus into the field with everything selected, to type over it.
struct Enter;

impl Operation for Enter {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        state.focus();
    }

    fn text_input(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Text) {
        state.select_all();
    }
}

impl<'a, Message: Clone> Widget<Message, Theme, iced::Renderer> for NumberField<'a, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.field));
    }

    fn size(&self) -> Size<Length> {
        self.field.size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) {
        self.field.layout(&mut tree.children[0], renderer, limits);
        tree.size = tree.children[0].size;
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let field = &mut tree.children[0];
        self.field
            .operate(field, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let field = &mut tree.children[0];
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if !state.focused =>
            {
                if let Some(at) = cursor.position_over(layout.bounds()) {
                    state.press = Some(Press {
                        x: at.x,
                        moved: 0.0,
                        dragged: None,
                        text: None,
                    });
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position })
            | Event::Touch(touch::Event::FingerMoved { position, .. }) => {
                if let Some(press) = &mut state.press {
                    let pixels = position.x - press.x;
                    press.x = position.x;
                    press.moved += pixels;
                    let dragged = match press.dragged {
                        Some(dragged) => dragged,
                        None if press.moved.abs() < DRAG => return,
                        None => self.number,
                    };
                    let (value, text) = dragged.dragged(pixels, state.modifiers);
                    press.dragged = Some(Number { value, ..dragged });
                    press.text = Some(text);
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                if let Some(press) = state.press.take() {
                    // Where it was let go, if no frame came after it moved there.
                    if let Some(text) = press.text {
                        shell.publish((self.on_drag)(text));
                    } else if press.dragged.is_none() {
                        self.field
                            .operate(field, layout, viewport, renderer, &mut Enter);
                        state.focused = true;
                    }
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
            }
            // The field takes the wheel for its text, and the list it is in would
            // not scroll.
            Event::Mouse(mouse::Event::WheelScrolled { .. }) => return,
            // Once for the frame about to be drawn: every edit runs the graph again,
            // and a mouse moves many times between two frames.
            Event::Window(window::Event::RedrawRequested(_)) => {
                if let Some(text) = state.press.as_mut().and_then(|press| press.text.take()) {
                    shell.publish((self.on_drag)(text));
                }
            }
            _ => {}
        }
        self.field
            .update(field, event, layout, cursor, renderer, shell, viewport);
        // The focus comes and goes with clicks and keys, and with Tab before the
        // window is drawn again.
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_))
                | Event::Touch(touch::Event::FingerPressed { .. })
                | Event::Keyboard(keyboard::Event::KeyPressed { .. })
                | Event::Window(window::Event::RedrawRequested(_))
        ) {
            let mut focus = IsFocused(false);
            self.field
                .operate(field, layout, viewport, renderer, &mut focus);
            if state.focused && !focus.0 {
                shell.publish(self.on_leave.clone());
            }
            state.focused = focus.0;
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        let drags = state.press.is_some() || !state.focused && cursor.is_over(layout.bounds());
        match drags {
            true => mouse::Interaction::ResizingHorizontally,
            false => {
                self.field
                    .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let field = &tree.children[0];
        self.field
            .draw(field, renderer, theme, style, layout, cursor, viewport);
        if let Some(part) = self.number.part() {
            use iced::advanced::Renderer as _;
            const LINE: f32 = 2.0;
            let bounds = layout.bounds();
            let line = Rectangle {
                y: bounds.y + bounds.height - LINE,
                width: bounds.width * part.clamp(0.0, 1.0),
                height: LINE,
                ..bounds
            };
            let quad = renderer::Quad {
                bounds: line,
                ..renderer::Quad::default()
            };
            renderer.fill_quad(quad, theme.palette().primary.base.color);
        }
    }
}

impl<Message> iced::advanced::widget::Meta for NumberField<'_, Message> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: f64, quantity: Quantity) -> Number {
        let scalar = match quantity {
            Quantity::Count | Quantity::Seed => Scalar::U32,
            _ => Scalar::F32,
        };
        Number {
            value,
            scalar,
            quantity,
        }
    }

    /// The text after moving by `steps`, one event after the other.
    fn drag(mut number: Number, steps: &[f32], modifiers: Modifiers) -> String {
        let mut shown = String::new();
        for &step in steps {
            let (value, text) = number.dragged(step, modifiers);
            number.value = value;
            shown = text;
        }
        shown
    }

    #[test]
    fn a_drag_changes_a_number_by_its_size() {
        let none = Modifiers::empty();
        let size = |value| number(value, Quantity::Size);
        assert_eq!(drag(size(5.0), &[10.0], none), "5.1");
        assert_eq!(drag(size(0.005), &[10.0], none), "0.006");
        assert_eq!(drag(size(0.0), &[10.0], none), "0.1");
        assert_eq!(drag(size(5.0), &[10.0], Modifiers::SHIFT), "5.01");
        assert_eq!(drag(number(90.0, Quantity::Angle), &[-5.0], none), "85");
    }

    #[test]
    fn small_moves_add_up() {
        let none = Modifiers::empty();
        // A count takes ten pixels to the next one, whatever way they come in.
        let count = number(8.0, Quantity::Count);
        assert_eq!(drag(count, &[1.0; 4], none), "8");
        assert_eq!(drag(count, &[1.0; 10], none), "9");
        assert_eq!(drag(count, &[10.0], none), "9");
    }

    #[test]
    fn a_drag_stops_at_the_limits_and_comes_right_back() {
        let none = Modifiers::empty();
        let fraction = number(0.5, Quantity::Fraction);
        assert_eq!(drag(fraction, &[500.0], none), "1");
        assert_eq!(drag(fraction, &[500.0, -10.0], none), "0.9");
        assert_eq!(drag(fraction, &[-500.0], none), "0");
        assert_eq!(drag(number(2.0, Quantity::Seed), &[-900.0], none), "0");
        // What is no fraction goes below zero.
        let length = number(0.02, Quantity::Length);
        assert!(drag(length, &[-500.0], none).starts_with('-'));
    }
}
