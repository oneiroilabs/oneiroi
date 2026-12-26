//! What is linked to what, and what fits.

use oneiroi_core::{node::PortType, types::TypeInfo};
use oneiroi_graph::{GraphParam, Input, NodeId, NodeKind};

use crate::{
    Host, NEW_PORT, PinType, Side,
    info::{name_after, unique},
};

use super::Document;

/// An output of a node which goes to an input of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub from: NodeId,
    pub output: String,
    pub to: NodeId,
    pub input: String,
}

impl<H: Host> Document<H> {
    /// Every link of the open graph, also those to its output node.
    pub fn links(&self) -> Vec<Link> {
        let graph = self.graph();
        let between = graph.nodes().flat_map(|(to, node)| {
            node.inputs.iter().filter_map(move |(port, input)| {
                let Input::Link { node, output, .. } = input else {
                    return None;
                };
                Some(Link {
                    from: *node,
                    output: output.clone(),
                    to,
                    input: port.clone(),
                })
            })
        });
        let ends = graph.output_node().into_iter().flat_map(|to| {
            graph.outputs().iter().map(move |end| Link {
                from: end.node,
                output: end.output.clone(),
                to,
                input: end.name.clone(),
            })
        });
        between.chain(ends).collect()
    }

    /// Moves member `port` of join `node` up (`-1`) or down (`1`) among them.
    pub fn move_input(&mut self, node: NodeId, port: &str, by: isize) {
        let Ok(from) = port.parse::<usize>() else {
            return;
        };
        let to = from.saturating_add_signed(by).max(1);
        if self.graph_mut().move_input(node, from, to) {
            self.refresh();
        }
    }

    /// Whether `output` of `from` may be plugged into `input` of `to`.
    pub fn accepts(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        self.link(from, output, to, input).is_some()
    }

    /// Whether every reference is made into a shape of its own for the link from
    /// `output` of `from` to `input` of `to`, which takes memory for each.
    pub fn realizes(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        self.link(from, output, to, input) == Some(true)
    }

    /// Whether the link can be made, and if so whether it makes shapes of
    /// references.
    fn link(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> Option<bool> {
        let port = |id, name: &str, outputs: bool| {
            let info = self.info(id)?;
            let ports = if outputs { &info.outputs } else { &info.inputs };
            ports.iter().find(|port| port.name == name)
        };
        let (source, target) = (port(from, output, true)?, port(to, input, false)?);
        // A join takes values of any type, lowering says if they do not go
        // together.
        if self
            .graph()
            .node(to)
            .is_some_and(|node| node.kind == NodeKind::Join)
        {
            return Some(false);
        }
        let takes = |found: &TypeInfo| match target.ty {
            PinType::Exact(expected) => *found == expected,
            PinType::Trait(tr) => self.registry.implements(found, tr),
            PinType::Unknown => true,
        };
        let converts = |found: &TypeInfo| self.registry.conversion(found, takes).is_some();
        let several = source.members.len() > 1;
        match source.ty {
            PinType::Exact(found) if !takes(&found) => {
                converts(&found).then_some(found.prototype.is_some())
            }
            _ if several => {
                let types = || source.members.iter().map(|member| &member.ty);
                let fits = types().all(|ty| takes(ty) || converts(ty));
                fits.then(|| types().any(|ty| !takes(ty) && ty.prototype.is_some()))
            }
            // Only lowering can tell once a trait or an unknown node is involved.
            _ => Some(self.realized_together(to, input)),
        }
    }

    /// Whether the references linked to `input` of a node are made into shapes as
    /// the node takes each of its inputs, but not all of them together: references
    /// on points spread over a surface.
    fn realized_together(&self, node: NodeId, input: &str) -> bool {
        let Some(NodeKind::Node(id)) = self.graph().node(node).map(|node| &node.kind) else {
            return false;
        };
        let Some(generic) = self.registry.generic(id) else {
            return false;
        };
        let types: Option<Vec<TypeInfo>> = generic
            .inputs
            .iter()
            .map(
                |port| match (self.graph().input_of(node, port.name), port.ty) {
                    (_, PortType::Exact(ty)) => Some(ty),
                    (Some(Input::Link { node, output, .. }), PortType::Trait(_)) => {
                        match self.carried(*node, output) {
                            [member] => Some(member.ty),
                            _ => None,
                        }
                    }
                    _ => None,
                },
            )
            .collect();
        let at = generic.inputs.iter().position(|port| port.name == input);
        let (Some(types), Some(at)) = (types, at) else {
            return false;
        };
        types[at].prototype.is_some() && self.registry.resolve(generic, &types).is_none()
    }

    /// Returns whether the link was made. A link to the [new port](NEW_PORT)
    /// of the output node makes a new output of the graph, named after what
    /// is linked. One from that of an input node makes a new parameter, of
    /// the type of the input it goes to, which starts at what that input had.
    pub fn connect(&mut self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        if !self.accepts(from, output, to, input) {
            return false;
        }
        let kind = |node: NodeId| self.graph().node(node).map(|node| node.kind.clone());
        let (from_kind, to_kind) = (kind(from), kind(to));
        let (output, input) = (output.to_string(), input.to_string());
        let (output, input) = match (from_kind, to_kind) {
            (_, Some(NodeKind::Output)) if input == NEW_PORT => {
                let label = self.port_label(from, Side::Output, &output);
                let graph = self.graph();
                let name = unique(&name_after(&output, &label), |name| {
                    graph.outputs().iter().any(|o| o.name == name)
                });
                (output, name)
            }
            (Some(NodeKind::Input), _) if output == NEW_PORT => {
                let Some(port) = self
                    .info(to)
                    .and_then(|info| info.inputs.iter().find(|p| p.name == input))
                    .cloned()
                else {
                    return false;
                };
                let graph = self.graph_mut();
                let name = name_after(&input, &port.label);
                let name = unique(&name, |name| graph.param(name).is_some());
                let (ty, cardinality) = match port.ty {
                    PinType::Exact(ty) => (Some(ty.name.to_string()), Some(port.cardinality)),
                    _ => (None, None),
                };
                let default = match graph.input_of(to, &input) {
                    Some(Input::Value(value)) => Some(value.clone()),
                    _ => None,
                };
                let param = GraphParam {
                    ty,
                    cardinality,
                    default,
                    ..GraphParam::new(name.clone())
                };
                if graph.add_param(param).is_err() {
                    return false;
                }
                (name, input)
            }
            _ => (output, input),
        };
        let connected = self.graph_mut().connect(from, &output, to, &input).is_ok();
        if connected {
            self.refresh();
        }
        connected
    }

    /// Removes the link into `input` of `to` if it comes from `from`.
    pub fn disconnect(&mut self, from: NodeId, output: &str, to: NodeId, input: &str) {
        if self.graph().output_node() == Some(to) {
            let linked = self
                .graph()
                .outputs()
                .iter()
                .any(|o| o.name == input && o.node == from && o.output == output);
            if linked {
                self.reset(to, input);
            }
            return;
        }
        let linked = self
            .graph()
            .node(to)
            .and_then(|node| node.inputs.get(input));
        if matches!(linked, Some(Input::Link { node, output: o, .. }) if *node == from && o == output)
        {
            self.reset(to, input);
        }
    }

    /// Puts an input back to its default.
    pub fn reset(&mut self, node: NodeId, input: &str) {
        self.graph_mut().reset(node, input);
        self.refresh();
    }

    /// Whether a node runs for each element of what is linked to `input`.
    pub fn is_each(&self, node: NodeId, input: &str) -> bool {
        matches!(
            self.graph().input_of(node, input),
            Some(Input::Link { each: true, .. })
        )
    }

    /// Whether a node can run for each element of an input: it is another
    /// graph and something is linked there.
    pub fn can_be_each(&self, node: NodeId, input: &str) -> bool {
        let graph = matches!(
            self.graph().node(node).map(|n| &n.kind),
            Some(NodeKind::Graph(_))
        );
        graph && matches!(self.graph().input_of(node, input), Some(Input::Link { .. }))
    }

    /// Lets a node which is another graph run for each element of what is
    /// linked to `input`, or once for all of it again.
    pub fn toggle_each(&mut self, node: NodeId, input: &str) {
        if self.can_be_each(node, input) {
            let each = !self.is_each(node, input);
            self.graph_mut().set_each(node, input, each);
            self.refresh();
        }
    }
}
