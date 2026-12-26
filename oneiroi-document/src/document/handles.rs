//! Values which are drawn and dragged instead of typed: curves and gizmos.

use glam::{Vec2, Vec3};
use oneiroi_core::{node::Items, types::DataType};
use oneiroi_graph::{Inline, Input, NodeId, NodeKind, Value};
use oneiroi_nodes::{
    curve::{CURVE_2D, curve2d::INTERPOLATIONS, nurbs::CurveSegment},
    meta::gizmo::{
        Constraint, Edit, Gizmo, GizmoInputs, GizmoMeta, Guide, Handle, HandleShape, Move,
    },
    value::{COMBINE_XYZ, F32, VEC3},
};

use crate::{
    CurveDrawing, Host, PinType, PortView, Target,
    values::{components, short_number, value_words},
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
    /// inputs to drag, in its own space, see [`Document::placement`]. What
    /// comes from an input which is linked can be dragged if the value it comes
    /// from can be changed, and is only shown otherwise.
    pub fn gizmo(&self, node: NodeId) -> Option<Gizmo> {
        let (meta, inputs, linked) = self.gizmo_inputs(node)?;
        let mut gizmo = (meta.show)(&inputs);
        if linked {
            let guides = &mut gizmo.guides;
            gizmo.handles.retain(|handle| {
                let edits = meta.moved(&inputs, handle, away(handle));
                let held = !edits
                    .iter()
                    .all(|edit| self.sources(node, &inputs, edit).is_some());
                if held && handle.shape == HandleShape::Dot {
                    guides.push(Guide::Point(handle.at));
                }
                !held
            });
        }
        Some(gizmo)
    }

    /// The gizmo of `node` and the inputs it shows, as words, and whether
    /// any of them is linked.
    fn gizmo_inputs(&self, node: NodeId) -> Option<(GizmoMeta, GizmoInputs, bool)> {
        let NodeKind::Node(id) = &self.graph().node(node)?.kind else {
            return None;
        };
        let meta = *self.meta.gizmo(id)?;
        let stored = &self.graph().node(node)?.inputs;
        let mut inputs = GizmoInputs::new();
        let mut linked = Vec::new();
        for port in &self.view(node)?.inputs {
            let words = match stored.get(&port.name) {
                Some(Input::Value(value)) => value_words(value),
                None => port.default.clone(),
                Some(input @ Input::Link { .. }) => {
                    linked.push((port.name.as_str(), input));
                    continue;
                }
                Some(Input::Inline(_)) => continue,
            };
            inputs = inputs.with(port.name.clone(), words);
        }
        let words = match linked.is_empty() {
            true => Vec::new(),
            false => self.linked_words(node, &linked),
        };
        for ((port, _), words) in linked.iter().zip(words) {
            if let Some(words) = words {
                inputs = inputs.with(*port, words);
            }
        }
        Some((meta, inputs, !linked.is_empty()))
    }

    /// The values to change for `edit` of an input of `node`: the input itself, or
    /// what it is linked to. `None` if it comes from something which only
    /// calculates it.
    fn sources(
        &self,
        node: NodeId,
        inputs: &GizmoInputs,
        edit: &Edit,
    ) -> Option<Vec<(Target, Vec<u32>)>> {
        let mut found = Vec::new();
        let before = inputs.get(edit.port)?;
        self.find_sources(node, edit.port, before, &edit.words, &mut found)?;
        Some(found)
    }

    fn find_sources(
        &self,
        node: NodeId,
        port: &str,
        before: &[u32],
        words: &[u32],
        found: &mut Vec<(Target, Vec<u32>)>,
    ) -> Option<()> {
        if before == words {
            return Some(());
        }
        let (from, output) = match self.graph().input_of(node, port) {
            None | Some(Input::Value(_)) => {
                found.push((Target::Input(node, port.into()), words.to_vec()));
                return Some(());
            }
            Some(Input::Inline(_) | Input::Link { each: true, .. }) => return None,
            Some(Input::Link { node, output, .. }) => (*node, output),
        };
        let ty = self.input_view(node, port)?.typed()?;
        let kind = &self.graph().node(from)?.kind;
        let is = |id: &str| matches!(kind, NodeKind::Node(kind) if kind == id);
        if matches!(kind, NodeKind::Input) {
            let target = Target::Param(output.clone());
            // One of another type is converted on the way.
            let same = self.typed(&target).is_some_and(|(of, ..)| of == ty);
            return same.then(|| found.push((target, words.to_vec())));
        }
        if (is(VEC3.id) && ty == Vec3::INFO) || (is(F32.id) && ty == f32::INFO) {
            return self.find_sources(from, "values", before, words, found);
        }
        if is(COMBINE_XYZ.id) && ty == Vec3::INFO {
            for (axis, port) in ["x", "y", "z"].into_iter().enumerate() {
                let of = |words: &[u32]| -> Vec<u32> {
                    words.iter().skip(axis).step_by(3).copied().collect()
                };
                self.find_sources(from, port, &of(before), &of(words), found)?;
            }
            return Some(());
        }
        None
    }

    /// Drags `handle` of the gizmo of `node` to `to`: sets the inputs the
    /// gizmo says, or what they are linked to. Returns whether anything
    /// changed.
    pub fn drag_gizmo(&mut self, node: NodeId, handle: &Handle, to: Move) -> bool {
        self.drag_handles(node, &[(handle, to)])
    }

    /// Drags several handles of the gizmo of `node` at once, like points of a
    /// curve: one edit, for which the graph runs once.
    pub fn drag_handles(&mut self, node: NodeId, moves: &[(&Handle, Move)]) -> bool {
        match self.dragged(node, moves) {
            Some(edits) => self.set_all(&edits),
            None => false,
        }
    }

    /// What [`Document::drag_handles`] would set. `None` if some of it is calculated.
    pub fn dragged(
        &self,
        node: NodeId,
        moves: &[(&Handle, Move)],
    ) -> Option<Vec<(Target, Vec<u32>)>> {
        let (meta, inputs, _) = self.gizmo_inputs(node)?;
        // Each on top of the ones before it, since they can change the same input.
        let mut now = inputs.clone();
        let mut edits: Vec<Edit> = Vec::new();
        for (handle, to) in moves {
            for edit in meta.moved(&now, handle, *to) {
                now.set(edit.port, edit.words.clone());
                match edits.iter_mut().find(|other| other.port == edit.port) {
                    Some(other) => *other = edit,
                    None => edits.push(edit),
                }
            }
        }
        let sources = edits.iter().map(|edit| self.sources(node, &inputs, edit));
        let sources = sources.collect::<Option<Vec<_>>>()?;
        Some(sources.into_iter().flatten().collect())
    }

    /// Sets several values at once, for which the graph runs once. Returns whether
    /// anything changed.
    pub fn set_all(&mut self, values: &[(Target, Vec<u32>)]) -> bool {
        let mut changed = false;
        for (target, words) in values {
            if let Some((ty, cardinality, _)) = self.typed(target) {
                changed |= self.put(target, ty, cardinality, words);
            }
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
        let Some((meta, inputs, _)) = self.gizmo_inputs(node) else {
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

/// Somewhere else in every direction `handle` can be dragged.
fn away(handle: &Handle) -> Move {
    let at = Vec3::from_array(handle.at);
    let by = match handle.constraint {
        Constraint::Free => Vec3::ONE,
        Constraint::Axis(axis) => Vec3::from_array(axis),
        Constraint::Plane(normal) => {
            let normal = Vec3::from_array(normal);
            Vec3::ONE - normal * normal.element_sum()
        }
        Constraint::Turn { value, .. } | Constraint::Grow { value, .. } => {
            return Move::Value(value + 1.0);
        }
    };
    Move::To((at + by).to_array())
}
