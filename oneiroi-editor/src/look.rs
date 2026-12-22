//! How what a pin carries looks. It is always a circle: brackets beside it
//! say how many, its fill whether it takes only one kind of value or any of
//! several, and its colour which kind.

use std::collections::HashSet;

use iced::Color;
use iced_nodegraph::{PinBrackets, PinFill};
use oneiroi_core::{material::Shaded, node::Items};
use oneiroi_graph::Carried;
use oneiroi_nodes::meta::{Hue, Kind};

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
/// elements it is made of, see [`Cardinality::items`]. Points spread over a
/// surface are many, though all that is kept is how to make them.
pub fn items(document: &Document, port: &PortView) -> Items {
    let part = |part: &Carried| match document.type_meta(&part.ty) {
        Some(meta) if meta.many => Items::Many,
        _ => part.items(),
    };
    match (&port.parts[..], port.ty) {
        ([one], _) => part(one),
        // Parts of their own are a list of shapes.
        ([_, ..], _) => Items::Many,
        ([], PinType::Exact(ty)) => port.cardinality.items(&ty),
        ([], PinType::Trait(_)) => {
            let kinds = document.kinds(port);
            let shapes = kinds
                .iter()
                .any(|kind| matches!(kind, Kind::Curve | Kind::Surface));
            port.cardinality.items_of(shapes)
        }
        ([], PinType::Unknown) => port.cardinality.items_of(false),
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

/// Solid for one kind, a ring for a pin of any shape, or one nothing is known
/// about.
pub fn fill(kinds: &[Kind]) -> PinFill {
    match kinds {
        [kind, rest @ ..] if rest.iter().all(|other| other == kind) => PinFill::Solid,
        _ => PinFill::Ring,
    }
}

pub fn pin_look(document: &Document, port: &PortView) -> PinLook {
    let kinds = document.kinds(port);
    PinLook {
        color: color(Kind::text_of(&kinds).hue),
        brackets: brackets(items(document, port)),
        fill: fill(&kinds),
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

/// What the exact types are which an output carries, for whoever wants to know
/// how a shape is made: `Sphere`, or `Tube, Disk`.
pub fn exact(document: &Document, port: &PortView) -> String {
    let mut labels: Vec<&str> = Vec::new();
    for part in &port.parts {
        let label = document
            .type_meta(&part.ty)
            .map_or(part.ty.name, |meta| meta.label);
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels.join(", ")
}

/// What a pin carries in a few words, like `Curve, one`, `Number, one, per
/// pixel` or `Surface, 7 parts, 3 materials`.
fn carries(document: &Document, port: &PortView) -> String {
    let mut words = vec![document.kind_text(port).label.to_string()];
    match port.parts.len() {
        0 | 1 => words.push(count(items(document, port)).into()),
        parts => words.push(format!("{parts} parts")),
    }
    let note = |ty| document.type_meta(ty).map(|meta| meta.note);
    let note = match (&port.parts[..], port.ty) {
        ([one], _) => note(&one.ty),
        ([], PinType::Exact(ty)) => note(&ty),
        _ => None,
    };
    words.extend(note.filter(|note| !note.is_empty()).map(str::to_string));
    let materials: HashSet<_> = port.parts.iter().flat_map(|part| &part.materials).collect();
    match materials.len() {
        0 | 1 => {}
        materials => words.push(format!("{materials} materials")),
    }
    words.join(", ")
}

/// What the tooltip of a pin says, as markdown: what it is called, what it
/// carries, how the node uses it, and what what it carries is.
pub fn port_tip(document: &Document, port: &PortView) -> String {
    let kind = document.kind_text(port);
    let mut tip = format!("**{}** · {}", port.label, carries(document, port));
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
    if !kind.doc.is_empty() {
        tip += &format!("\n\n*{}:* {}", kind.label, kind.doc);
    }
    tip
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{
        node::Cardinality,
        types::{DataType, TypeInfo},
    };
    use oneiroi_graph::NodeKind;

    use super::*;

    #[test]
    fn every_hue_has_its_own_colour() {
        let colors: Vec<_> = Hue::ALL.iter().map(|hue| color(*hue)).collect();
        for (i, a) in colors.iter().enumerate() {
            assert!(colors[i + 1..].iter().all(|b| a != b), "{:?}", Hue::ALL[i]);
        }
        assert_eq!(color(Hue::Sky), Color::from_rgb8(0x7d, 0xd3, 0xfc));
    }

    /// The brackets of a pin which carries `ty`.
    fn brackets_of(cardinality: Cardinality, ty: TypeInfo) -> PinBrackets {
        let port = PortView::new("port", PinType::Exact(ty), cardinality);
        brackets(items(&Document::example(), &port))
    }

    #[test]
    fn a_shape_made_of_parts_is_one() {
        use oneiroi_nodes::{
            curve::{EvaluatedFrame, nurbs::CurveSegment},
            instance::Shape,
            primitive::Circle,
        };

        // The segments of a curve are one curve, with offsets a list of them.
        let curve = CurveSegment::INFO;
        assert_eq!(brackets_of(Cardinality::Many, curve), PinBrackets::None);
        assert_eq!(
            brackets_of(Cardinality::Grouped, curve),
            PinBrackets::Square
        );
        // Frames are each one, so in groups they are a list of lists.
        let frame = EvaluatedFrame::INFO;
        assert_eq!(brackets_of(Cardinality::Many, frame), PinBrackets::Square);
        assert_eq!(brackets_of(Cardinality::Grouped, frame), PinBrackets::Curly);
        assert_eq!(brackets_of(Cardinality::One, f32::INFO), PinBrackets::None);
        // Copies are a list of shapes, and one which was only moved is one.
        let copies = Circle::COPIES;
        assert_eq!(
            brackets_of(Cardinality::Grouped, copies),
            PinBrackets::Square
        );
        assert_eq!(brackets_of(Cardinality::One, copies), PinBrackets::None);
    }

    /// The output called `port` of the first node `id` of graph `graph`.
    fn output(document: &mut Document, graph: &str, id: &str, port: &str) -> PortView {
        assert!(document.open(graph));
        let is_it = |kind: &NodeKind| matches!(kind, NodeKind::Node(name) | NodeKind::Graph(name) if name == id);
        let mut nodes = document.graph().nodes();
        let node = nodes.find(|(_, node)| is_it(&node.kind)).unwrap().0;
        let view = document.view(node).unwrap();
        view.outputs
            .iter()
            .find(|output| output.name == port)
            .unwrap()
            .clone()
    }

    #[test]
    fn a_pin_shows_what_goes_through_it_here() {
        let mut document = Document::example();
        // A tree is all of its parts, in the materials they have. The wood is of
        // one material, and so are the blossoms on it.
        let tree = output(&mut document, "meadow", "cherry tree", "tree");
        let tip = port_tip(&document, &tree);
        assert!(
            tip.starts_with("**Tree** · Surface, 7 parts, 2 materials"),
            "{tip}"
        );
        // Points spread over a surface are kept as a recipe, and are many.
        let points = output(&mut document, "meadow", "distribute.points", "points");
        let look = pin_look(&document, &points);
        assert_eq!(look.brackets, PinBrackets::Square);
        assert_eq!(look.color, color(Hue::Yellow));
        assert_eq!(exact(&document, &points), "Points on Plane");
        // A value per pixel is a number, but one which only a material takes.
        let noise = output(&mut document, "meadow", "value.noise", "values");
        let tip = port_tip(&document, &noise);
        assert!(
            tip.starts_with("**Values** · Number, one, per pixel"),
            "{tip}"
        );
    }

    #[test]
    fn the_brackets_say_how_many_and_the_fill_how_many_kinds() {
        let mut document = Document::example();
        let find = |document: &Document, id: &str| {
            let mut nodes = document.graph().nodes();
            nodes
                .find(|(_, node)| node.kind == NodeKind::Node(id.into()))
                .unwrap()
                .0
        };
        let sweep = find(&document, "curve.sweep");
        let view = document.view(sweep).unwrap();
        // A curve is one, however many segments it has, and a circle is one as
        // well.
        for input in &view.inputs[..2] {
            let look = pin_look(&document, input);
            assert_eq!(
                look,
                PinLook {
                    color: color(Hue::Amber),
                    brackets: PinBrackets::None,
                    fill: PinFill::Solid
                }
            );
        }
        let tip = port_tip(&document, &view.inputs[1]);
        assert!(
            tip.starts_with("**Profile** · Curve, one\n\nThe cross-section"),
            "{tip}"
        );
        assert!(tip.contains("*Curve:* A line through space"), "{tip}");

        // A Transform takes any shape, and gives what it was given.
        let moved = document.add(NodeKind::Node("instance.transform".into()), [0.0, 0.0]);
        let shown = |document: &Document| {
            let view = document.view(moved).unwrap();
            [&view.inputs[0], &view.outputs[0]].map(|port| pin_look(document, port))
        };
        let [takes, gives] = shown(&document);
        assert_eq!((takes.color, takes.fill), (color(Hue::Lime), PinFill::Ring));
        assert_eq!((gives.color, gives.fill), (color(Hue::Lime), PinFill::Ring));
        let circle = find(&document, "curve.circle");
        assert!(document.connect(circle, "circle", moved, "shape"));
        let [takes, gives] = shown(&document);
        assert_eq!(takes.color, color(Hue::Lime));
        assert_eq!(
            (gives.color, gives.fill, gives.brackets),
            (color(Hue::Amber), PinFill::Solid, PinBrackets::None)
        );
        // So a surface which was moved does not go into a profile.
        assert!(document.accepts(moved, "instances", sweep, "profile"));
        assert!(document.connect(sweep, "surface", moved, "shape"));
        assert!(!document.accepts(moved, "instances", sweep, "profile"));
    }
}
