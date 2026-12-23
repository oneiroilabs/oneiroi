//! What can be added to a graph.

use oneiroi_graph::NodeKind;

use crate::Host;

use super::Document;

/// Something which can be added to a graph as a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub label: String,
    /// Where it is found, like `Curve`. Other graphs are in `Graph`.
    pub category: String,
    pub kind: NodeKind,
}

impl std::fmt::Display for PaletteEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} / {}", self.category, self.label)
    }
}

impl<H: Host> Document<H> {
    /// Everything which can be added to the current graph as a node:
    /// the nodes of the registry, and the other graphs of the document
    /// as long as they do not use this one themselves.
    /// Sorted by category and label, so that what belongs together is
    /// next to each other.
    pub fn palette(&self) -> &[PaletteEntry] {
        self.palette.get_or_init(|| self.make_palette())
    }

    fn make_palette(&self) -> Vec<PaletteEntry> {
        let ids = self.registry.palette();
        let mut nodes: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let meta = self.meta.node(id);
                PaletteEntry {
                    label: meta.map_or_else(|| id.to_string(), |meta| meta.label.to_string()),
                    category: meta.map_or("Other", |meta| meta.category).to_string(),
                    kind: NodeKind::Node(id.into()),
                }
            })
            .collect();
        nodes.sort_by(|a, b| (&a.category, &a.label).cmp(&(&b.category, &b.label)));
        let ends = [
            ("Input", NodeKind::Input),
            ("Output", NodeKind::Output),
            ("Join", NodeKind::Join),
        ]
        .map(|(label, kind)| PaletteEntry {
            label: label.into(),
            category: "Graph".into(),
            kind,
        });
        let graphs = self
            .library
            .iter()
            .filter(|graph| !self.library.uses(&graph.name, &self.current))
            .map(|graph| PaletteEntry {
                label: graph.name.clone(),
                category: "Graph".into(),
                kind: NodeKind::Graph(graph.name.clone()),
            });
        nodes.into_iter().chain(ends).chain(graphs).collect()
    }
}
