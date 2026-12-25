//! How what a pin carries looks. It is always a circle: brackets beside it
//! say how many, its fill whether it takes only one kind of value or any of
//! several, and its colour which kind.

use iced::Color;
use iced_nodegraph::{PinBrackets, PinFill};
use oneiroi_core::node::Items;
use oneiroi_nodes::meta::{Hue, Kind};

use crate::{
    document::{Document, PortView},
    style::MUTED,
};

/// The colour of the label of a number: red, green and blue for `x`, `y`
/// and `z`, as axes are told apart by convention, and grey for anything
/// else.
pub fn axis_color(axis: Option<&str>) -> Color {
    let rgb = match axis {
        Some("x") => 0xf87171,
        Some("y") => 0x4ade80,
        Some("z") => 0x60a5fa,
        _ => return MUTED,
    };
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// The colour of `hue`.
pub fn color(hue: Hue) -> Color {
    let [r, g, b] = hue.rgb();
    Color::from_rgb8(r, g, b)
}

/// What a pin looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinLook {
    pub color: Color,
    pub brackets: PinBrackets,
    pub fill: PinFill,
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
        brackets: brackets(document.items(port)),
        fill: fill(&kinds),
    }
}

/// The look of the pin of an input: faint where it is [optional](PortView::optional).
pub fn input_look(document: &Document, port: &PortView) -> PinLook {
    let mut look = pin_look(document, port);
    if port.optional() {
        look.color.a = 0.45;
    }
    look
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{
        node::Cardinality,
        types::{DataType, TypeInfo},
    };
    use oneiroi_graph::NodeKind;

    use crate::document::PinType;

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
        brackets(Document::example().items(&port))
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
        let tip = document.port_tip(&tree);
        assert!(
            tip.starts_with("**Tree** · Surface, 7 parts, 2 materials"),
            "{tip}"
        );
        // Points spread over a surface are kept as a recipe, and are many.
        let points = output(&mut document, "meadow", "distribute.points", "points");
        let look = pin_look(&document, &points);
        assert_eq!(look.brackets, PinBrackets::Square);
        assert_eq!(look.color, color(Hue::Yellow));
        assert_eq!(document.exact(&points), "Points on Plane");
        // A value per pixel is a number, but one which only a material takes.
        let noise = output(&mut document, "meadow", "value.noise", "values");
        let tip = document.port_tip(&noise);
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
        let tip = document.port_tip(&view.inputs[1]);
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
