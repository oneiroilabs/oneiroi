//! The graphs of the document as a whole: new ones, copies, their names.

use std::collections::HashMap;

use oneiroi_graph::{Graph, NodeKind, history::Part};

use crate::{Host, examples::place, view::unique};

use super::{Document, first_to_open};

/// A graph of the document in a list of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphEntry {
    pub name: String,
    /// The other graphs it is a node of, by name.
    pub used_by: Vec<String>,
}

impl<H: Host> Document<H> {
    /// The names of all graphs of the document.
    pub fn graphs(&self) -> Vec<String> {
        self.library
            .iter()
            .map(|graph| graph.name.clone())
            .collect()
    }

    /// Every graph by name, and which others use it.
    pub fn graph_entries(&self) -> &[GraphEntry] {
        self.graphs.get_or_init(|| {
            let mut used_by: HashMap<&str, Vec<String>> = HashMap::new();
            for graph in self.library.iter() {
                for used in graph.dependencies().filter(|used| *used != graph.name) {
                    let users = used_by.entry(used).or_default();
                    // It can be there several times.
                    if users.last() != Some(&graph.name) {
                        users.push(graph.name.clone());
                    }
                }
            }
            let entry = |graph: &Graph| GraphEntry {
                name: graph.name.clone(),
                used_by: used_by.remove(&*graph.name).unwrap_or_default(),
            };
            self.library.iter().map(entry).collect()
        })
    }

    /// Adds an empty graph, opens it and returns its name.
    pub fn new_graph(&mut self) -> String {
        // What it takes and what it gives, to link to.
        let mut graph = Graph::new(self.free_name("graph"));
        let input = graph.add_node(NodeKind::Input);
        let output = graph.add_node(NodeKind::Output);
        place(&mut graph, &[(input, [40., 120.]), (output, [600., 120.])]);
        self.add_graph(graph)
    }

    /// Adds a copy of the graph `name`, opens it and returns its name. Nothing uses
    /// the copy yet. Without such a graph it does nothing.
    pub fn duplicate_graph(&mut self, name: &str) -> Option<String> {
        let mut graph = self.library.get(name)?.clone();
        // The copy of `tree 2` is `tree 3`, not `tree 2 2`.
        let base = match name.rsplit_once(' ') {
            Some((base, number)) if number.parse::<u32>().is_ok() => base,
            _ => name,
        };
        graph.name = self.free_name(base);
        Some(self.add_graph(graph))
    }

    /// Names a graph differently, and wherever it is a node along with it. Returns
    /// whether it did: a name is not empty and no other graph has it.
    pub fn rename_graph(&mut self, from: &str, to: &str) -> bool {
        let known = self.library.get(from).is_some();
        if !known || to.is_empty() || !self.is_free(to) {
            return false;
        }
        self.keep_all(|library, _| {
            let users = library
                .iter()
                .filter(|graph| graph.name != from && graph.dependencies().any(|used| used == from))
                .map(|graph| graph.name.as_str());
            [from, to]
                .into_iter()
                .chain(users)
                .map(|name| Part::graph(library, name))
                .collect()
        });
        self.library.rename(from, to);
        if self.current == from {
            self.current = to.into();
        }
        // What the graphs lowered to is found by their name.
        self.lowered_for = None;
        self.forget_views();
        self.refresh();
        true
    }

    /// Whether a graph can go: no other one uses it, and it is not the last.
    pub fn can_delete_graph(&self, name: &str) -> bool {
        let mut entries = self.graph_entries().iter();
        self.library.len() > 1
            && entries.any(|graph| graph.name == name && graph.used_by.is_empty())
    }

    /// Takes a graph out if it [can go](Document::can_delete_graph), and returns
    /// whether it did. If it was open, another one is.
    pub fn delete_graph(&mut self, name: &str) -> bool {
        if !self.can_delete_graph(name) {
            return false;
        }
        self.keep(|library, _| Part::graph(library, name));
        self.library.remove(name);
        self.forget_views();
        if self.current == name {
            self.open(&first_to_open(&self.library));
        }
        true
    }

    /// Whether no graph has this name.
    pub fn is_free(&self, name: &str) -> bool {
        self.library.get(name).is_none()
    }

    fn free_name(&self, base: &str) -> String {
        unique(base, |name| !self.is_free(name))
    }

    fn add_graph(&mut self, graph: Graph) -> String {
        let name = graph.name.clone();
        self.keep(|library, _| Part::graph(library, &name));
        self.library.insert(graph);
        self.open(&name);
        name
    }
}
