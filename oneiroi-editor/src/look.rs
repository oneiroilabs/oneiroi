//! How what a pin carries looks. It is always a circle: brackets beside it
//! say how many, its fill whether it takes one type or any of a trait, and
//! its colour which type.

use iced::Color;
use iced_nodegraph::{PinBrackets, PinFill};
use oneiroi_core::{
    material::Shaded,
    node::{Cardinality, Items},
};
use oneiroi_nodes::meta::Hue;

use crate::document::{Document, PinType, PortView};

/// The colour of the label of a number: red, green and blue for `x`, `y`
/// and `z`, as axes are told apart by convention, and grey for anything
/// else.
pub fn axis_color(axis: Option<&str>) -> Color {
    let rgb = match axis {
        Some("x") => 0xf87171,
        Some("y") => 0x4ade80,
        Some("z") => 0x60a5fa,
        _ => 0xa1a1aa,
    };
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// The colour of `hue`, its shade 300 of the palette of Tailwind CSS: light
/// enough to read on a dark node, and still telling the hues apart.
pub fn color(hue: Hue) -> Color {
    let rgb = match hue {
        Hue::Red => 0xfca5a5,
        Hue::Orange => 0xfdba74,
        Hue::Amber => 0xfcd34d,
        Hue::Yellow => 0xfde047,
        Hue::Lime => 0xbef264,
        Hue::Green => 0x86efac,
        Hue::Emerald => 0x6ee7b7,
        Hue::Teal => 0x5eead4,
        Hue::Cyan => 0x67e8f9,
        Hue::Sky => 0x7dd3fc,
        Hue::Blue => 0x93c5fd,
        Hue::Indigo => 0xa5b4fc,
        Hue::Violet => 0xc4b5fd,
        Hue::Purple => 0xd8b4fe,
        Hue::Fuchsia => 0xf0abfc,
        Hue::Pink => 0xf9a8d4,
        Hue::Rose => 0xfda4af,
        Hue::Slate => 0xcbd5e1,
        Hue::Gray => 0xd1d5db,
        Hue::Zinc => 0xd4d4d8,
        Hue::Neutral => 0xd4d4d4,
        Hue::Stone => 0xd6d3d1,
    };
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// What a pin looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinLook {
    pub color: Color,
    pub brackets: PinBrackets,
    pub fill: PinFill,
}

/// How many items a pin carries: a whole shape is one, however many
/// elements it is made of. See [`Cardinality::items`].
pub fn items(cardinality: Cardinality, ty: &PinType) -> Items {
    match ty {
        PinType::Exact(ty) => cardinality.items(ty),
        // Any type of a trait is seen as a shape.
        PinType::Trait(_) => cardinality.items_of(true),
        PinType::Unknown => cardinality.items_of(false),
    }
}

/// Nothing for one, `[ ]` for a list, `{ }` for a list of lists.
pub fn brackets(items: Items) -> PinBrackets {
    match items {
        Items::One => PinBrackets::None,
        Items::Many => PinBrackets::Square,
        Items::Nested => PinBrackets::Curly,
    }
}

/// Solid for exactly one type, a ring for any type of a trait, or for a
/// pin nothing is known about.
pub fn fill(ty: &PinType) -> PinFill {
    match ty {
        PinType::Exact(_) => PinFill::Solid,
        PinType::Trait(_) | PinType::Unknown => PinFill::Ring,
    }
}

pub fn pin_look(document: &Document, port: &PortView) -> PinLook {
    PinLook {
        color: color(document.hue(&port.ty)),
        brackets: brackets(items(port.cardinality, &port.ty)),
        fill: fill(&port.ty),
    }
}

/// Whether an input takes nothing while nothing is linked to it: it is
/// neither required nor has a default. Its pin is drawn faint, as the node
/// works without it.
pub fn optional(port: &PortView) -> bool {
    !port.required && port.default.is_empty()
}

/// What an [`optional`] input reads while nothing is linked to it, if not
/// nothing: where on an image to read is the Surface UV then.
pub fn unlinked(port: &PortView) -> Option<&'static str> {
    (optional(port) && port.typed() == Some(Shaded::VEC3_INFO)).then_some("Surface UV")
}

/// The look of the pin of an input: faint where it is [`optional`].
pub fn input_look(document: &Document, port: &PortView) -> PinLook {
    let mut look = pin_look(document, port);
    if optional(port) {
        look.color.a = 0.45;
    }
    look
}

/// The colour of the label of an input which is required and has nothing
/// linked, so the node can not run: the red of a broken node.
pub const MISSING: Color = Color::from_rgb(0.9, 0.2, 0.2);

/// How many a pin carries, in words.
pub fn count(items: Items) -> &'static str {
    match items {
        Items::One => "one",
        Items::Many => "a list",
        Items::Nested => "a list of lists",
    }
}

/// [`port_tip`] of an input, and what happens while nothing is linked to it.
pub fn input_tip(document: &Document, port: &PortView) -> String {
    let mut tip = port_tip(document, port);
    if port.required {
        tip += "\n\n*Required:* something has to be linked.";
    } else if let Some(input) = unlinked(port) {
        tip += &format!("\n\n*Optional:* without a link it is the {input}.");
    } else if optional(port) {
        tip += "\n\n*Optional:* without a link the node does without it.";
    }
    tip
}

/// What the tooltip of a pin says, as markdown: what it is called, what it
/// carries, how the node uses it, and what what it carries is.
pub fn port_tip(document: &Document, port: &PortView) -> String {
    let (ty, ty_doc) = document.type_text(&port.ty);
    let mut tip = format!(
        "**{}** · {}, {}",
        port.label,
        ty,
        count(items(port.cardinality, &port.ty))
    );
    if !port.doc.trim().is_empty() {
        tip += "\n\n";
        tip += port.doc.trim();
    }
    if !port.choices.is_empty() {
        let choices: Vec<_> = port
            .choices
            .iter()
            .map(|choice| format!("`{choice}`"))
            .collect();
        tip += &format!("\n\nOne of {}.", choices.join(", "));
    }
    if !ty_doc.trim().is_empty() {
        tip += &format!("\n\n*{ty}:* {}", oneiroi_nodes::meta::summary(&ty_doc));
    }
    tip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hue_has_its_own_colour() {
        let colors: Vec<_> = Hue::ALL.iter().map(|hue| color(*hue)).collect();
        for (i, a) in colors.iter().enumerate() {
            assert!(colors[i + 1..].iter().all(|b| a != b), "{:?}", Hue::ALL[i]);
        }
        assert_eq!(color(Hue::Sky), Color::from_rgb8(0x7d, 0xd3, 0xfc));
    }

    #[test]
    fn a_shape_made_of_parts_is_one() {
        use oneiroi_core::types::DataType;
        use oneiroi_nodes::curve::{EvaluatedFrame, nurbs::CurveSegment};

        let look = |cardinality, ty| brackets(items(cardinality, &PinType::Exact(ty)));
        // The segments of a curve are one curve, with offsets a list of them.
        assert_eq!(
            look(Cardinality::Many, CurveSegment::INFO),
            PinBrackets::None
        );
        assert_eq!(
            look(Cardinality::Grouped, CurveSegment::INFO),
            PinBrackets::Square
        );
        // Frames are each one, so in groups they are a list of lists.
        assert_eq!(
            look(Cardinality::Many, EvaluatedFrame::INFO),
            PinBrackets::Square
        );
        assert_eq!(
            look(Cardinality::Grouped, EvaluatedFrame::INFO),
            PinBrackets::Curly
        );
        assert_eq!(look(Cardinality::One, f32::INFO), PinBrackets::None);
    }

    #[test]
    fn the_brackets_say_how_many_and_the_fill_how_exact() {
        let document = Document::example();
        let sweep = document
            .graph()
            .nodes()
            .find(|(_, node)| matches!(&node.kind, oneiroi_graph::NodeKind::Node(id) if id == "curve.sweep"))
            .unwrap()
            .0;
        let view = document.view(sweep).unwrap();
        let spine = pin_look(&document, &view.inputs[0]);
        let profile = pin_look(&document, &view.inputs[1]);
        // A curve is one, however many segments it has.
        assert_eq!(
            (spine.brackets, spine.fill),
            (PinBrackets::None, PinFill::Solid)
        );
        assert_eq!(
            (profile.brackets, profile.fill),
            (PinBrackets::None, PinFill::Ring)
        );
        assert_eq!(spine.color, color(Hue::Amber));

        let tip = port_tip(&document, &view.inputs[1]);
        assert!(
            tip.starts_with("**Profile** · any Profile, one\n\nThe cross-section"),
            "{tip}"
        );
        assert!(tip.contains("*any Profile:* A flat outline"), "{tip}");
    }
}
