//! Copies of nodes, also from one graph or program to another.

use godot::{classes::DisplayServer, prelude::*};
use oneiroi::graph::NodeId;

use super::OneiroiGraphEditor;

/// How far a duplicate is from the original, in units of the graph.
const AWAY: [f32; 2] = [30.0, 30.0];

impl OneiroiGraphEditor {
    pub(super) fn connect_copies(&mut self) {
        let mut signals = self.signals();
        signals.copy_nodes_request().connect_self(|this| {
            this.copy();
        });
        let mut signals = self.signals();
        signals.cut_nodes_request().connect_self(|this| {
            if this.copy() {
                let nodes = this.selected();
                this.change("Cut nodes", |document| document.remove_nodes(&nodes));
            }
        });
        let mut signals = self.signals();
        signals.paste_nodes_request().connect_self(Self::on_paste);
        let mut signals = self.signals();
        signals.duplicate_nodes_request().connect_self(|this| {
            let nodes = this.selected();
            this.duplicate(&nodes);
        });
    }

    pub(super) fn selected(&self) -> Vec<NodeId> {
        let shown = self.shown.iter();
        shown
            .filter(|(_, shown)| shown.node.is_selected())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Whether there was something to copy.
    fn copy(&mut self) -> bool {
        let nodes = self.selected();
        let text = self.document().and_then(|document| document.copy(&nodes));
        if let Some(text) = &text {
            DisplayServer::singleton().clipboard_set(text);
        }
        text.is_some()
    }

    /// To where the mouse is, or into the middle if it is somewhere else.
    fn on_paste(&mut self) {
        let text = DisplayServer::singleton().clipboard_get().to_string();
        let (mouse, size) = (
            self.base().get_local_mouse_position(),
            self.base().get_size(),
        );
        let inside = Rect2::new(Vector2::ZERO, size).contains_point(mouse);
        let at = self.in_graph(if inside { mouse } else { size * 0.5 });
        let pasted = self.change("Paste nodes", |document| {
            document.paste(&text, at.to_array())
        });
        self.select(&pasted.unwrap_or_default());
    }

    pub(super) fn duplicate(&mut self, nodes: &[NodeId]) {
        let copies = self.change("Duplicate nodes", |document| {
            document.duplicate_nodes(nodes, AWAY)
        });
        self.select(&copies.unwrap_or_default());
    }

    /// Selects these and no others, so they are what is dragged next.
    fn select(&mut self, nodes: &[NodeId]) {
        if nodes.is_empty() {
            return;
        }
        let shown = self.shown.iter();
        let shown: Vec<_> = shown
            .map(|(id, shown)| (shown.node.clone(), nodes.contains(id)))
            .collect();
        // It says so to this editor, which has to be free for it.
        let _free = self.base_mut();
        for (mut node, selected) in shown {
            node.set_selected(selected);
        }
    }
}
