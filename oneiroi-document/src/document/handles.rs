//! Values which are drawn and dragged instead of typed: curves and gizmos.

use glam::Vec2;
use oneiroi_core::{node::Items, types::DataType};
use oneiroi_graph::{Inline, Input, NodeId, NodeKind, Value};
use oneiroi_nodes::{
    curve::{CURVE_2D, curve2d::INTERPOLATIONS, nurbs::CurveSegment},
    meta::gizmo::{Edit, Gizmo, GizmoInputs, GizmoMeta, Handle, Move},
};

use crate::{
    CurveDrawing, Host, PinType, PortView,
    values::{components, short_number, value_words, words_to_value},
};

use super::Document;

impl<H: Host> Document<H> {
    /// The curve drawn at `input` of `node`, if it is one: the points of a
    /// Curve 2D node, or a Curve 2D drawn right at an input which takes a
    /// curve.
    pub fn curve_drawing(&self, node: NodeId, input: &str) -> Option<CurveDrawing> {
        let stored = &self.graph().node(node)?.inputs;
        let value = |port: &str, inputs: &dyn Fn(&str) -> Option<Value>| {
            let declared = CURVE_2D
                .inputs
                .iter()
                .find(|declared| declared.name == port)
                .unwrap();
            inputs(port).map_or_else(
                || declared.default.words().to_vec(),
                |value| value_words(&value),
            )
        };
        let drawing = |inputs: &dyn Fn(&str) -> Option<Value>, inline| {
            let points = value("points", inputs);
            let interpolation =
                value("interpolation", inputs).first().copied().unwrap_or(0) as usize;
            CurveDrawing {
                points: bytemuck::cast_slice::<u32, f32>(&points)
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&point| Vec2::from_array(point))
                    .collect(),
                interpolation: interpolation.min(INTERPOLATIONS.len() - 1),
                inline,
            }
        };
        let is_curve_2d =
            matches!(&self.graph().node(node)?.kind, NodeKind::Node(id) if id == CURVE_2D.id);
        if is_curve_2d && input == "points" {
            if matches!(stored.get("points"), Some(Input::Link { .. })) {
                return None;
            }
            let values = |port: &str| match stored.get(port) {
                Some(Input::Value(value)) => Some(value.clone()),
                _ => None,
            };
            return Some(drawing(&values, false));
        }
        match stored.get(input) {
            Some(Input::Inline(inline)) if inline.node == CURVE_2D.id => Some(drawing(
                &|port: &str| inline.inputs.get(port).cloned(),
                true,
            )),
            _ => None,
        }
    }

    /// Whether a curve could be drawn right at `input` of `node`: it takes
    /// a single curve, and nothing is linked to it or drawn there yet.
    pub fn can_draw_curve(&self, node: NodeId, input: &str) -> bool {
        let Some(port) = self
            .view(node)
            .and_then(|view| view.inputs.iter().find(|port| port.name == input))
        else {
            return false;
        };
        let curve = matches!(port.ty, PinType::Exact(ty) if ty == CurveSegment::INFO);
        let free = self
            .graph()
            .node(node)
            .is_some_and(|node| !node.inputs.contains_key(input));
        curve && port.cardinality.items_of(true) == Items::One && free
    }

    /// Draws a curve right at `input` of `node`, flat at `1` from `x` of `0`
    /// to `1`, to edit from there.
    pub fn draw_curve(&mut self, node: NodeId, input: &str) -> bool {
        if !self.can_draw_curve(node, input) {
            return false;
        }
        self.set_curve(node, input, &[Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0)], 0)
    }

    /// Sets the curve drawn at `input` of `node`, see [`Document::curve_drawing`].
    pub fn set_curve(
        &mut self,
        node: NodeId,
        input: &str,
        points: &[Vec2],
        interpolation: usize,
    ) -> bool {
        let flat = Value::F32(points.iter().flat_map(|point| point.to_array()).collect());
        let interpolation = Value::U32(vec![interpolation.min(INTERPOLATIONS.len() - 1) as u32]);
        let is_curve_2d = matches!(
            self.graph().node(node).map(|node| &node.kind),
            Some(NodeKind::Node(id)) if id == CURVE_2D.id
        );
        let done = match is_curve_2d && input == "points" {
            true => {
                let points = self.graph_for_value(node, "points");
                points.set(node, "points", flat).is_ok()
                    && self
                        .graph_for_value(node, "interpolation")
                        .set(node, "interpolation", interpolation)
                        .is_ok()
            }
            false => {
                let inline = Inline::new(CURVE_2D.id)
                    .with("points", flat)
                    .with("interpolation", interpolation);
                self.graph_for_value(node, input)
                    .set_inline(node, input, inline)
                    .is_ok()
            }
        };
        if done {
            self.refresh();
        }
        done
    }

    /// The gizmo of `node`, if it has one: what the viewport draws of its
    /// inputs to drag. Inputs which are linked are none of its business.
    pub fn gizmo(&self, node: NodeId) -> Option<Gizmo> {
        let (meta, inputs) = self.gizmo_inputs(node)?;
        Some((meta.show)(&inputs))
    }

    /// The gizmo of `node` and the inputs it shows, as words.
    fn gizmo_inputs(&self, node: NodeId) -> Option<(GizmoMeta, GizmoInputs)> {
        let NodeKind::Node(id) = &self.graph().node(node)?.kind else {
            return None;
        };
        let meta = *self.meta.gizmo(id)?;
        let stored = &self.graph().node(node)?.inputs;
        let mut inputs = GizmoInputs::new();
        for port in &self.view(node)?.inputs {
            let words = match stored.get(&port.name) {
                Some(Input::Value(value)) => value_words(value),
                None => port.default.clone(),
                Some(Input::Link { .. } | Input::Inline(_)) => continue,
            };
            inputs = inputs.with(port.name.clone(), words);
        }
        Some((meta, inputs))
    }

    /// Drags `handle` of the gizmo of `node` to `to`: sets the inputs the
    /// gizmo says. Returns whether anything changed.
    pub fn drag_gizmo(&mut self, node: NodeId, handle: &Handle, to: Move) -> bool {
        let Some((meta, inputs)) = self.gizmo_inputs(node) else {
            return false;
        };
        let mut changed = false;
        for edit in meta.moved(&inputs, handle, to) {
            let Some(ty) = self.input_view(node, edit.port).and_then(PortView::typed) else {
                continue;
            };
            if inputs.get(edit.port) == Some(edit.words.as_slice()) {
                continue;
            }
            changed |= self
                .graph_for_value(node, edit.port)
                .set(node, edit.port, words_to_value(&edit.words, ty.scalar))
                .is_ok();
        }
        if changed {
            self.refresh();
        }
        changed
    }

    fn input_view(&self, node: NodeId, input: &str) -> Option<&PortView> {
        let view = self.view(node)?;
        view.inputs.iter().find(|port| port.name == input)
    }

    /// What `handle` of the gizmo of `node` changes, as it is now: a line of
    /// text for each input, with the numbers and their unit.
    pub fn handle_text(&self, node: NodeId, handle: &Handle) -> Vec<String> {
        let Some((meta, inputs)) = self.gizmo_inputs(node) else {
            return Vec::new();
        };
        let line = |edit: Edit| {
            let port = self.input_view(node, edit.port)?;
            let components = components(&port.typed()?)?;
            let first = handle.element * components.len();
            let words = edit.words.get(first..first + components.len())?;
            let only = handle.number().map(|(word, _)| word);
            let mut text = port.label.clone();
            for (index, (component, word)) in components.iter().zip(words).enumerate() {
                if only.is_some_and(|only| only != index) {
                    continue;
                }
                if !component.label.is_empty() {
                    text += &format!(" {}", component.label);
                }
                text += &format!(" {}", short_number(*word, component.scalar));
            }
            match port.quantity.unit() {
                "" => {}
                "°" => text.push('°'),
                unit => text += &format!(" {unit}"),
            }
            Some(text)
        };
        let edits = meta.moved(&inputs, handle, handle.stay());
        edits.into_iter().filter_map(line).collect()
    }
}
