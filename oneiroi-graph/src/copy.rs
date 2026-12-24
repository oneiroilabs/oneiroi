//! Nodes which are copied, within a graph or to another one.

use std::collections::BTreeMap;

use crate::{Graph, Input, Node, NodeId, NodeKind};

impl Graph {
    /// Some of the nodes as a graph of their own, to [insert](Graph::insert) somewhere
    /// else. Links from other nodes are left out, and so is the output node, as a graph
    /// only has one.
    pub fn part(&self, nodes: &[NodeId]) -> Graph {
        let mut part = Graph::new(self.name.clone());
        for (id, node) in self.copied(nodes) {
            part.nodes.insert(id, node.clone());
        }
        part.next_id = self.next_id;
        let ids: Vec<_> = part.nodes.keys().copied().collect();
        for id in ids {
            let node = part.nodes.get_mut(&id).unwrap();
            node.inputs.retain(
                |_, input| !matches!(input, Input::Link { node, .. } if !nodes.contains(node)),
            );
            part.close_up(id);
        }
        let used = self.params.iter();
        part.params = used
            .filter(|param| part.param_source(&param.name).is_some())
            .cloned()
            .collect();
        for param in &part.params {
            if let Some(note) = self.about.params.get(&param.name) {
                part.about.params.insert(param.name.clone(), note.clone());
            }
        }
        part
    }

    /// Adds the nodes of a [part](Graph::part) and returns what they are called here.
    /// The parameters they are linked to are added if there are none of these names.
    pub fn insert(&mut self, part: &Graph) -> BTreeMap<NodeId, NodeId> {
        for param in &part.params {
            if self.add_param(param.clone()).is_ok()
                && let Some(note) = part.about.params.get(&param.name)
            {
                self.about.params.insert(param.name.clone(), note.clone());
            }
        }
        let ids: Vec<_> = part.nodes.keys().copied().collect();
        self.add_copies(part.copied(&ids))
    }

    /// Adds copies of nodes which take what the originals do, also from nodes which are
    /// not copied. Returns the copy of each.
    pub fn duplicate(&mut self, nodes: &[NodeId]) -> BTreeMap<NodeId, NodeId> {
        let copied = self.copied(nodes);
        let copied: Vec<_> = copied.map(|(id, node)| (id, node.clone())).collect();
        self.add_copies(copied.iter().map(|(id, node)| (*id, node)))
    }

    fn copied(&self, nodes: &[NodeId]) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes()
            .filter(|(id, node)| nodes.contains(id) && node.kind != NodeKind::Output)
    }

    /// Adds the nodes, whose links to each other go to the copies.
    fn add_copies<'a>(
        &mut self,
        nodes: impl Iterator<Item = (NodeId, &'a Node)>,
    ) -> BTreeMap<NodeId, NodeId> {
        let mut copies = BTreeMap::new();
        for (id, node) in nodes {
            let copy = self.add_node(node.kind.clone());
            self.nodes.insert(copy, node.clone());
            copies.insert(id, copy);
        }
        for copy in copies.values() {
            let node = self.nodes.get_mut(copy).unwrap();
            for input in node.inputs.values_mut() {
                if let Input::Link { node, .. } = input
                    && let Some(copy) = copies.get(node)
                {
                    *node = *copy;
                }
            }
        }
        copies
    }
}
