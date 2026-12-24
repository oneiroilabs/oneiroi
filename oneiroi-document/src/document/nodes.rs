//! Nodes: adding, moving, and the notes on them.

use oneiroi_graph::{About, Graph, NodeId, NodeKind, Note};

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

    /// Nodes as text, to [paste](Document::paste) them into this graph or any other,
    /// also in another program. Nothing if there are none to copy: the output node can't be.
    pub fn copy(&self, nodes: &[NodeId]) -> Option<String> {
        let part = self.graph().part(nodes);
        part.nodes().next()?;
        Some(part.to_json())
    }

    /// Adds nodes which were [copied](Document::copy) around `position` and returns
    /// them. Graphs which are not in this document are left out, and those which use the
    /// open one. Nothing happens if the text is something else.
    pub fn paste(&mut self, text: &str, position: [f32; 2]) -> Vec<NodeId> {
        let Ok(mut part) = Graph::from_json(text) else {
            return Vec::new();
        };
        let fits = |kind: &NodeKind| match kind {
            NodeKind::Graph(name) => {
                self.library.get(name).is_some() && !self.library.uses(name, &self.current)
            }
            NodeKind::Node(_) | NodeKind::Input | NodeKind::Join => true,
            NodeKind::Output => false,
        };
        let nodes = part.nodes().filter(|(_, node)| fits(&node.kind));
        let nodes: Vec<_> = nodes.map(|(id, _)| id).collect();
        if nodes.is_empty() {
            return Vec::new();
        }
        part = part.part(&nodes);
        let places = part.nodes().map(|(_, node)| node.meta.position);
        let (low, high) = places.fold(([f32::MAX; 2], [f32::MIN; 2]), |(low, high), at| {
            (
                [low[0].min(at[0]), low[1].min(at[1])],
                [high[0].max(at[0]), high[1].max(at[1])],
            )
        });
        let delta = [0, 1].map(|axis| position[axis] - (low[axis] + high[axis]) * 0.5);
        let copies = self.graph_mut().insert(&part);
        self.place_copies(copies.into_values().collect(), delta)
    }

    /// Adds copies of nodes, `delta` away, which are linked to what the originals are, and
    /// returns them.
    pub fn duplicate_nodes(&mut self, nodes: &[NodeId], delta: [f32; 2]) -> Vec<NodeId> {
        if self.copy(nodes).is_none() {
            return Vec::new();
        }
        let copies = self.graph_mut().duplicate(nodes);
        self.place_copies(copies.into_values().collect(), delta)
    }

    fn place_copies(&mut self, copies: Vec<NodeId>, delta: [f32; 2]) -> Vec<NodeId> {
        self.move_nodes(&copies, delta);
        self.refresh();
        copies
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
