//! The field of a color in the inspector: a swatch, and the picker it opens.

use iced::advanced::Widget as _;
use iced::widget::{canvas, column, row};
use iced::{Center, Element, Fill, Length};
use oneiroi_core::types::Scalar;
use oneiroi_editor::color::{ColorPicker, Hsv, parse_hex};
use oneiroi_editor::document::{Edit, Fields, Target};
use oneiroi_editor::number_field::{Number, number_field};
use oneiroi_editor::style;
use oneiroi_nodes::meta::Quantity;

use crate::{Editor, Message};

/// What is done to a color.
#[derive(Debug, Clone)]
pub enum Picking {
    /// Opens the picker of a color, or closes it.
    Toggle(Target),
    Picked(Target, Hsv),
    /// Typed in, like `#c08040`.
    Hex(Target, String),
    /// How many times brighter than its color a light is.
    Strength(Target, String),
    /// Nothing is typed anymore.
    Left,
}

impl Picking {
    /// What it is an edit of.
    pub fn edit(&self) -> Option<Edit> {
        match self {
            Self::Picked(target, _) | Self::Hex(target, _) | Self::Strength(target, _) => {
                Some(Edit::Element(target.clone(), 0))
            }
            Self::Toggle(_) | Self::Left => None,
        }
    }
}

/// The picker which is open.
pub struct Picker {
    target: Target,
    /// The color picked last, which knows a hue even where the graph has a grey.
    color: Hsv,
    strength: f32,
    /// What is typed as text of the color, or as its strength.
    hex: Option<String>,
    typed: Option<String>,
}

impl Picker {
    fn light(&self) -> [f32; 3] {
        // No more digits than anyone sees, to read them as numbers too.
        let light = self.color.linear().map(|part| part * self.strength);
        light.map(|part| (part * 1e4).round() / 1e4)
    }

    /// The color and the strength of `light`: what was picked if it is that still,
    /// and not the value from before an undo.
    fn of(&self, light: [f32; 3]) -> (Hsv, f32) {
        let near = |(a, b): (f32, f32)| (a - b).abs() <= 1e-4 * a.abs().max(1.0);
        match self.light().into_iter().zip(light).all(near) {
            true => (self.color, self.strength),
            false => split(light, Some(self.color)),
        }
    }
}

/// `light` as a color a screen can show, and how many times brighter it is.
fn split(light: [f32; 3], before: Option<Hsv>) -> (Hsv, f32) {
    let strength = light.into_iter().fold(1.0, f32::max);
    (Hsv::of(light.map(|part| part / strength), before), strength)
}

/// The color `fields` holds.
fn light(fields: &Fields) -> [f32; 3] {
    [0, 1, 2].map(|part| fields.number(0, part) as f32)
}

impl Editor {
    pub fn pick_color(&mut self, message: Picking) {
        let target = match &message {
            Picking::Toggle(target)
            | Picking::Picked(target, _)
            | Picking::Hex(target, _)
            | Picking::Strength(target, _) => target.clone(),
            Picking::Left => {
                if let Some(picker) = &mut self.picker {
                    picker.hex = None;
                    picker.typed = None;
                }
                return;
            }
        };
        let Some(fields) = self.document.fields(&target) else {
            return;
        };
        let open = self.picker.take().filter(|picker| picker.target == target);
        if let Picking::Toggle(_) = message {
            let (color, strength) = split(light(&fields), None);
            self.picker = open.is_none().then_some(Picker {
                target,
                color,
                strength,
                hex: None,
                typed: None,
            });
            return;
        }
        let Some(mut picker) = open else {
            return;
        };
        (picker.color, picker.strength) = picker.of(light(&fields));
        let changed = match message {
            Picking::Picked(_, color) => {
                picker.color = color;
                picker.hex = None;
                true
            }
            Picking::Hex(_, text) => {
                let color = parse_hex(&text);
                picker.hex = Some(text);
                if let Some(color) = color {
                    picker.color = Hsv::of(color, Some(picker.color));
                }
                color.is_some()
            }
            Picking::Strength(_, text) => {
                let strength = text.trim().parse().ok().filter(|x: &f32| x.is_finite());
                picker.typed = Some(text);
                if let Some(strength) = strength {
                    picker.strength = strength.max(0.0);
                }
                strength.is_some()
            }
            Picking::Toggle(_) | Picking::Left => false,
        };
        if changed && self.document.set_element(&target, 0, &picker.light()) {
            self.forget(&target);
        }
        self.picker = Some(picker);
    }

    /// The swatch of the color `target` holds, and its picker if that is open. `None`
    /// for what is no color.
    pub fn color_field<'a>(
        &'a self,
        target: &Target,
        fields: &Fields,
    ) -> Option<(Element<'a, Message>, Option<Element<'a, Message>>)> {
        let is_light = match fields.quantity {
            Quantity::Color => false,
            Quantity::Light => true,
            Quantity::Number
            | Quantity::Length
            | Quantity::Size
            | Quantity::Angle
            | Quantity::Fraction
            | Quantity::Factor
            | Quantity::Count
            | Quantity::Seed => return None,
        };
        if fields.components.len() != 3 {
            return None;
        }
        let light = light(fields);
        let picker = self.picker.as_ref().filter(|open| open.target == *target);
        let (color, strength) = match picker {
            Some(picker) => picker.of(light),
            None => split(light, None),
        };
        let toggle = Message::Color(Picking::Toggle(target.clone()));
        let swatch = style::swatch(color.color(), picker.is_some(), toggle);
        let picker = picker.map(|picker| self.picker(picker, color, strength, is_light));
        Some((swatch._boxed(), picker))
    }

    fn picker<'a>(
        &'a self,
        picker: &'a Picker,
        color: Hsv,
        strength: f32,
        is_light: bool,
    ) -> Element<'a, Message> {
        const HEIGHT: f32 = 120.0;
        let square: Element<'_, Hsv> = canvas(ColorPicker { color })
            .width(Fill)
            .height(HEIGHT)
            ._boxed();
        let target = picker.target.clone();
        let square =
            square._map(move |color| Message::Color(Picking::Picked(target.clone(), color)));

        let target = picker.target.clone();
        let hex = picker.hex.clone().unwrap_or_else(|| color.hex());
        let valid = parse_hex(&hex).is_some();
        let hex = style::field("", hex)
            .width(Length::Fixed(72.0))
            .style(style::typed(valid))
            .on_input(move |text| Message::Color(Picking::Hex(target.clone(), text)))
            .on_submit(Message::Color(Picking::Left));
        let mut line = row![hex._boxed()].spacing(style::GAP).align_y(Center);
        if is_light {
            let send = {
                let target = picker.target.clone();
                move |text| Message::Color(Picking::Strength(target.clone(), text))
            };
            let shown = picker.typed.clone();
            let field = style::field("", shown.unwrap_or_else(|| strength.to_string()))
                .on_input(send.clone())
                .on_submit(Message::Color(Picking::Left));
            let number = Number {
                value: strength.into(),
                scalar: Scalar::F32,
                quantity: Quantity::Factor,
            };
            line = line.push(style::hint("strength")._boxed());
            line = line
                .push(number_field(field, number, send, Message::Color(Picking::Left))._boxed());
        }
        column![square, line].spacing(style::NEAR)._boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeId;

    /// A material, its light selected to be picked.
    fn editor() -> (Editor, NodeId) {
        let (mut editor, _) = Editor::new();
        let material = editor.document.add_node("material.standard", [0.0, 0.0]);
        (editor, material)
    }

    fn send(editor: &mut Editor, message: Picking) {
        let _ = editor.update(Message::Color(message));
    }

    fn stored(editor: &Editor, target: &Target) -> [f32; 3] {
        light(&editor.document.fields(target).unwrap())
    }

    #[test]
    fn a_light_keeps_its_strength_while_its_color_is_picked() {
        let (mut editor, material) = editor();
        let light = Target::Input(material, "emissive".into());
        send(&mut editor, Picking::Toggle(light.clone()));
        send(&mut editor, Picking::Hex(light.clone(), "#ff0000".into()));
        assert_eq!(stored(&editor, &light), [1.0, 0.0, 0.0]);
        send(&mut editor, Picking::Strength(light.clone(), "20".into()));
        assert_eq!(stored(&editor, &light), [20.0, 0.0, 0.0]);
        let blue = Hsv::of([0.0, 0.0, 1.0], None);
        send(&mut editor, Picking::Picked(light.clone(), blue));
        assert_eq!(stored(&editor, &light), [0.0, 0.0, 20.0]);
        // Nothing of it, and back: the color is still there.
        for strength in ["0", "2"] {
            send(
                &mut editor,
                Picking::Strength(light.clone(), strength.into()),
            );
        }
        assert_eq!(stored(&editor, &light), [0.0, 0.0, 2.0]);
    }

    #[test]
    fn the_picker_follows_an_undo_and_half_a_text_changes_nothing() {
        let (mut editor, material) = editor();
        let color = Target::Input(material, "base_color".into());
        let start = stored(&editor, &color);
        send(&mut editor, Picking::Toggle(color.clone()));
        let _ = editor.update(Message::Pressed);
        send(&mut editor, Picking::Hex(color.clone(), "#ff00".into()));
        assert_eq!(stored(&editor, &color), start);
        for value in [0.9, 0.5, 0.0] {
            let picked = Hsv {
                hue: 0.3,
                saturation: 1.0,
                value,
            };
            send(&mut editor, Picking::Picked(color.clone(), picked));
        }
        assert_eq!(stored(&editor, &color), [0.0; 3]);
        // The black which was dragged to still has the hue.
        let picker = editor.picker.as_ref().unwrap();
        assert_eq!(picker.of([0.0; 3]).0.hue, 0.3);

        let _ = editor.update(Message::Undo);
        assert_eq!(
            stored(&editor, &color),
            start,
            "one step for the whole drag"
        );
        let picker = editor.picker.as_ref().unwrap();
        assert!((picker.of(start).0.value - 0.9).abs() < 0.01);
    }
}
