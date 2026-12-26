//! The parameters and outputs of the open graph, which is what other graphs see of it.

use oneiroi_graph::{EditError, Input, Library, NodeId, NodeKind, history::Part};

use crate::{
    Host, Side,
    info::{name_after, unique},
};

use super::Document;

impl<H: Host> Document<H> {
    /// Gives a parameter of the open graph another name, here and wherever the graph
    /// is a node. Returns whether it could have it.
    pub fn rename_param(&mut self, name: &str, to: &str) -> bool {
        self.rename_port(to, |library, graph, to| {
            library.rename_param(graph, name, to)
        })
    }

    fn rename_port(
        &mut self,
        to: &str,
        rename: impl FnOnce(&mut Library, &str, &str) -> Result<(), EditError>,
    ) -> bool {
        let to = to.trim();
        if to.is_empty() {
            return false;
        }
        self.keep_all(|library, open| {
            let users = library
                .iter()
                .filter(|graph| graph.dependencies().any(|used| used == open));
            let users = users.map(|graph| graph.name.as_str()).chain([open]);
            users.map(|name| Part::graph(library, name)).collect()
        });
        let renamed = rename(&mut self.library, &self.current, to).is_ok();
        if renamed {
            self.forget_views();
            self.refresh();
        }
        renamed
    }

    /// Moves a parameter up (`-1`) or down (`1`) among them.
    pub fn move_param(&mut self, name: &str, by: isize) {
        let Some(at) = self
            .graph()
            .params()
            .iter()
            .position(|param| param.name == name)
        else {
            return;
        };
        let _ = self
            .graph_mut()
            .move_param(name, at.saturating_add_signed(by));
        self.refresh();
    }

    pub fn remove_param(&mut self, name: &str) {
        self.graph_mut().remove_param(name);
        self.refresh();
    }

    /// Gives an output of the open graph another name, here and wherever the graph is
    /// a node. Returns whether it could have it.
    pub fn rename_output(&mut self, name: &str, to: &str) -> bool {
        self.rename_port(to, |library, graph, to| {
            library.rename_output(graph, name, to)
        })
    }

    /// Moves an output up (`-1`) or down (`1`) among them.
    pub fn move_output(&mut self, name: &str, by: isize) {
        let Some(at) = self
            .graph()
            .outputs()
            .iter()
            .position(|output| output.name == name)
        else {
            return;
        };
        self.graph_mut()
            .move_output(name, at.saturating_add_signed(by));
        self.refresh();
    }

    pub fn remove_output(&mut self, name: &str) {
        self.graph_mut().remove_output(name);
        self.refresh();
    }

    /// Whether an input is linked to a parameter of the graph.
    pub fn is_exposed(&self, node: NodeId, input: &str) -> bool {
        self.graph().exposed_as(node, input).is_some()
    }

    /// Links an input to a parameter of the graph named after the input, which is
    /// made if there is none, or makes it a plain value again: the default of the
    /// parameter. A parameter which then has no links and no type of its own is
    /// removed. Any other link stays as it is. Returns whether anything changed.
    pub fn toggle_exposed(&mut self, node: NodeId, input: &str) -> bool {
        let named = name_after(input, &self.port_label(node, Side::Input, input));
        let graph = self.graph_mut();
        let changed = match (
            graph.exposed_as(node, input).map(str::to_string),
            graph.input_of(node, input).cloned(),
        ) {
            (Some(name), _) => {
                let param = graph.param(&name).cloned();
                match param.as_ref().and_then(|param| param.default.clone()) {
                    Some(value) => graph.set(node, input, value).is_ok(),
                    None => graph.reset(node, input).is_some(),
                };
                if graph.param_source(&name).is_none()
                    && param.is_some_and(|param| param.ty.is_none())
                {
                    graph.remove_param(&name);
                }
                true
            }
            // A link, or a node drawn right at the input, is no value.
            (None, Some(Input::Link { .. } | Input::Inline(_))) => false,
            (None, Some(Input::Value(value))) => {
                graph.expose(node, input, &named, Some(value)).is_ok()
            }
            (None, None) => graph.expose(node, input, &named, None).is_ok(),
        };
        if changed {
            self.refresh();
        }
        changed
    }

    /// Whether an output of a node is an output of the whole graph.
    pub fn is_output(&self, node: NodeId, output: &str) -> bool {
        self.graph()
            .outputs()
            .iter()
            .any(|declared| declared.node == node && declared.output == output)
    }

    /// Makes an output of a node an output of the whole graph, which is
    /// what other graphs see of it, or takes it away again.
    pub fn toggle_output(&mut self, node: NodeId, output: &str) {
        let declared = self
            .graph()
            .outputs()
            .iter()
            .find(|declared| declared.node == node && declared.output == output)
            .map(|declared| declared.name.clone());
        let named = name_after(output, &self.port_label(node, Side::Output, output));
        let graph = self.graph_mut();
        match declared {
            Some(name) => graph.remove_output(&name),
            None => {
                let name = unique(&named, |name| {
                    graph.outputs().iter().any(|output| output.name == name)
                });
                let _ = graph.add_output(&name, node, output);
                // The outputs are what is linked to the output node.
                if graph.output_node().is_none() {
                    let right = graph
                        .nodes()
                        .map(|(_, node)| node.meta.position[0])
                        .fold(0.0, f32::max);
                    let top = graph.node(node).map_or(0.0, |node| node.meta.position[1]);
                    let added = graph.add_node(NodeKind::Output);
                    graph.node_mut(added).unwrap().meta.position = [right + 260.0, top];
                }
            }
        }
        self.refresh();
    }
}
