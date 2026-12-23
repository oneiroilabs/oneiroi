//! Nodes: adding, moving, and the notes on them.

use oneiroi_graph::{About, NodeId, NodeKind, Note};

use crate::{Host, Side};

use super::Document;

impl<H: Host> Document<H> {
    pub fn add_node(&mut self, id: &str, position: [f32; 2]) -> NodeId {
        self.add(NodeKind::Node(id.into()), position)
    }

    /// Adds a node from the [palette](Document::palette).
    pub fn add(&mut self, kind: NodeKind, position: [f32; 2]) -> NodeId {
        let graph = self.graph_mut();
        let node = graph.add_node(kind);
        graph.node_mut(node).unwrap().meta.position = position;
        // Without an output node, a graph shows what was added first.
        if graph.display.is_none() && graph.output_node().is_none() {
            graph.display = Some(node);
        }
        self.refresh();
        node
    }

    pub fn remove_nodes(&mut self, nodes: &[NodeId]) {
        for node in nodes {
            self.graph_mut().remove_node(*node);
        }
        self.refresh();
    }

    pub fn move_nodes(&mut self, nodes: &[NodeId], delta: [f32; 2]) {
        for node in nodes {
            if let Some(node) = self.graph_unshown_mut().node_mut(*node) {
                node.meta.position[0] += delta[0];
                node.meta.position[1] += delta[1];
            }
        }
    }

    /// The note on `port` of `node`, what it shows over what describes the
    /// node.
    pub fn note(&self, node: NodeId, side: Side, port: &str) -> Note {
        let notes = self.graph().node(node).map(|node| match side {
            Side::Input => &node.meta.inputs,
            Side::Output => &node.meta.outputs,
        });
        notes
            .and_then(|notes| notes.get(port))
            .cloned()
            .unwrap_or_default()
    }

    /// Gives `port` of `node` another name or documentation, or with an
    /// empty note takes them away again. Nothing has to run again for it.
    pub fn set_note(&mut self, node: NodeId, side: Side, port: &str, note: Note) {
        let note = Note {
            label: note.label.filter(|label| !label.trim().is_empty()),
            doc: note.doc.filter(|doc| !doc.trim().is_empty()),
        };
        if let Some(node) = self.graph_mut().node_mut(node) {
            match side {
                Side::Input => node.meta.set_input_note(port, note),
                Side::Output => node.meta.set_output_note(port, note),
            }
        }
    }

    /// What the open graph says about itself where it is used as a node.
    pub fn about(&self) -> &About {
        &self.graph().about
    }

    /// Changes what the open graph says about itself. Its parameters and
    /// outputs are by their names.
    pub fn set_about(&mut self, about: About) {
        self.graph_mut().about = about;
    }

    /// The node the preview shows: the one picked, or else the output node.
    pub fn displayed(&self) -> Option<NodeId> {
        self.graph().display.or(self.graph().output_node())
    }

    pub fn set_display(&mut self, node: Option<NodeId>) {
        self.graph_mut().display = node;
        self.refresh();
    }
}
