//! How a node of a graph looks.

use godot::{
    builtin::Side as Edge,
    classes::{GraphNode, Label, StyleBoxEmpty, StyleBoxFlat, control::MouseFilter},
    global::HorizontalAlignment,
    prelude::*,
};
use oneiroi::{
    graph::NodeId,
    nodes::meta::{Hue, Kind},
};
use oneiroi_document::{Document, Host, NEW_PORT, NodeView, PortView, Side};

/// Every pin has the same type for Godot: whether two go together is asked of the
/// document.
const ANY: i32 = 0;

const WIDTH: f32 = 190.0;
const TEXT: f32 = 13.0;

/// Of what keeps a graph from being shown.
pub const WRONG: Color = Color::from_rgb(1.0, 0.55, 0.45);

fn color(hue: Hue) -> Color {
    let [r, g, b] = hue.rgb();
    Color::from_rgba8(r, g, b, 255)
}

fn pin_color<H: Host>(document: &Document<H>, port: &PortView) -> Color {
    let faint = port.optional() && port.name != NEW_PORT;
    let color = color(Kind::text_of(&document.kinds(port)).hue);
    color.with_alpha(if faint { 0.45 } else { 1.0 })
}

/// The inputs which have to be linked and are not.
pub fn missing<H: Host>(document: &Document<H>, id: NodeId, view: &NodeView) -> Vec<usize> {
    let ports = view.inputs.iter().enumerate();
    let missing = ports.filter(|(_, port)| port.required && !document.is_set(id, &port.name));
    missing.map(|(at, _)| at).collect()
}

/// Makes the rows of `node` as `view` says: the inputs first, then the outputs, as in our
/// own editor. So the port of an input or an output is where it is among them.
pub fn fill<H: Host>(
    node: &mut Gd<GraphNode>,
    document: &Document<H>,
    view: &NodeView,
    missing: &[usize],
    scale: f32,
) {
    node.clear_all_slots();
    for mut row in node.get_children().iter_shared() {
        node.remove_child(&row);
        row.queue_free();
    }
    node.set_title(&view.title);
    // Graphs are laid out for the nodes of our own editor, which are small.
    node.set_custom_minimum_size(Vector2::new(WIDTH * scale, 0.0));
    node.add_theme_constant_override("separation", 0);
    node.set_tooltip_text(&view.doc);
    tint(node, document, view, scale);

    let size = (TEXT * scale).round() as i32;
    let bare = StyleBoxEmpty::new_gd();
    let mut add = |port: &PortView, tip: String, side: Side, wrong: bool| {
        let mut label = Label::new_alloc();
        label.set_text(match &*port.label {
            "" => &port.name,
            label => label,
        });
        label.set_horizontal_alignment(match side {
            Side::Input => HorizontalAlignment::LEFT,
            Side::Output => HorizontalAlignment::RIGHT,
        });
        label.add_theme_font_size_override("font_size", size);
        label.add_theme_stylebox_override("normal", &bare);
        if wrong {
            label.add_theme_color_override("font_color", WRONG);
        }
        label.set_tooltip_text(&tip);
        label.set_mouse_filter(MouseFilter::PASS);
        node.add_child(&label);
        let color = pin_color(document, port);
        let row = node.get_child_count() - 1;
        let input = side == Side::Input;
        node.set_slot(row, input, ANY, color, !input, ANY, color);
    };
    for (at, port) in view.inputs.iter().enumerate() {
        add(
            port,
            document.input_tip(port),
            Side::Input,
            missing.contains(&at),
        );
    }
    for port in &view.outputs {
        add(port, document.port_tip(port), Side::Output, false);
    }
    node.reset_size();
}

/// Colors the title like what the node makes.
fn tint<H: Host>(node: &mut Gd<GraphNode>, document: &Document<H>, view: &NodeView, scale: f32) {
    let of = view.outputs.first().or(view.inputs.first());
    let color = of.map_or(color(Hue::Slate), |port| pin_color(document, port));
    for (name, darker) in [("titlebar", 0.65), ("titlebar_selected", 0.45)] {
        node.remove_theme_stylebox_override(name);
        let style = node.get_theme_stylebox(name);
        let style =
            style.and_then(|style| style.duplicate_resource().try_cast::<StyleBoxFlat>().ok());
        if let Some(mut style) = style {
            style.set_bg_color(color.with_alpha(1.0).darkened(darker));
            style.set_content_margin(Edge::TOP, 2.0 * scale);
            style.set_content_margin(Edge::BOTTOM, 2.0 * scale);
            node.add_theme_stylebox_override(name, &style);
        }
    }
}
