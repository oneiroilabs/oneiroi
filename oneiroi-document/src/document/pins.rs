//! How the nodes and pins of the open graph are shown.

use std::time::Instant;

use oneiroi_core::{node::Cardinality, program::Program, types::TypeInfo};
use oneiroi_graph::{Context, Graph, GraphParam, Input, JOINED, Member, NodeId, NodeKind};
use oneiroi_nodes::meta::{Kind, KindText, Quantity, TypeMeta, label_of, markdown};

use crate::{
    Host, NEW_PORT, NodeInfo, PinInfo, PinType, Side,
    info::{new_port, one_for_each_name},
    values::value_words,
};

use super::Document;

impl<H: Host> Document<H> {
    /// What node `id` is called, by its description.
    pub(super) fn label(&self, id: &str) -> String {
        self.meta
            .node(id)
            .map_or_else(|| id.to_string(), |meta| meta.label.to_string())
    }

    /// What is known of a type for people.
    pub fn type_meta(&self, ty: &TypeInfo) -> Option<&TypeMeta> {
        self.meta.ty(ty.name)
    }

    /// The kinds of what a pin carries, or takes.
    pub fn kinds(&self, port: &PinInfo) -> Vec<Kind> {
        if !port.members.is_empty() {
            let kinds = port.members.iter().map(|member| self.type_meta(&member.ty));
            return kinds.map_while(|meta| Some(meta?.kind)).collect();
        }
        match port.ty {
            PinType::Exact(ty) => self
                .type_meta(&ty)
                .map(|meta| meta.kind)
                .into_iter()
                .collect(),
            PinType::Trait(tr) => self.kinds_named(tr.name),
            PinType::Unknown => Vec::new(),
        }
    }

    /// The kinds of the type or trait called `name`.
    pub(super) fn kinds_named(&self, name: &str) -> Vec<Kind> {
        match (self.meta.ty(name), self.meta.tr(name)) {
            (Some(ty), _) => vec![ty.kind],
            (None, Some(tr)) => tr.kinds.to_vec(),
            (None, None) => Vec::new(),
        }
    }

    /// What a pin carries, as people see it.
    pub fn kind_text(&self, port: &PinInfo) -> KindText {
        Kind::text_of(&self.kinds(port))
    }

    /// Node `id` of the open graph as it is shown: its pins, and what they
    /// are called and do.
    pub fn info(&self, id: NodeId) -> Option<&NodeInfo> {
        let infos = self.infos.get_or_init(|| {
            let ids = self.graph().nodes().map(|(id, _)| id);
            ids.filter_map(|id| Some((id, self.make_info(id)?)))
                .collect()
        });
        infos.get(&id)
    }

    pub(super) fn make_info(&self, id: NodeId) -> Option<NodeInfo> {
        let mut info = self.pins(id)?;
        let graph = self.graph();
        let kind = &graph.node(id)?.kind;
        info.doc = self.node_doc(kind);
        for (side, ports) in [
            (Side::Input, &mut info.inputs),
            (Side::Output, &mut info.outputs),
        ] {
            for port in ports {
                (port.label, port.doc) = self.port_text(graph, id, side, &port.name, 0);
                if side == Side::Input {
                    port.quantity = self.input_quantity(graph, id, &port.name, 0);
                    port.section = self.section(kind, &port.name);
                }
            }
        }
        Some(info)
    }

    /// What `port` of node `id` of the open graph is called.
    pub(super) fn port_label(&self, id: NodeId, side: Side, port: &str) -> String {
        self.port_text(self.graph(), id, side, port, 0).0
    }

    /// What a node of `kind` does, as markdown.
    fn node_doc(&self, kind: &NodeKind) -> String {
        match kind {
            NodeKind::Node(id) => self
                .meta
                .node(id)
                .map_or_else(String::new, |meta| markdown(meta.doc)),
            NodeKind::Graph(name) => self
                .library
                .get(name)
                .and_then(|graph| graph.about.doc.clone())
                .unwrap_or_default(),
            NodeKind::Input => "The parameters of the graph: what it takes where another graph \
                uses it. Each is set there, or starts at its default."
                .into(),
            NodeKind::Output => "The outputs of the graph: what another graph which uses it gets, \
                and what the preview shows of the graph as a whole."
                .into(),
            NodeKind::Join => "Puts what is linked to it one after the other, as one value. \
                Whatever comes after it can not tell that it was several: joined curves \
                are a list of curves, joined points one list of points."
                .into(),
        }
    }

    /// What `port` of node `id` of `graph` is called and how it is used:
    /// the note on the node if there is one, else what describes the node.
    /// A graph used as a node says so for its parameters and outputs, or
    /// they are described like the ports they come from.
    pub(super) fn port_text(
        &self,
        graph: &Graph,
        id: NodeId,
        side: Side,
        port: &str,
        depth: u32,
    ) -> (String, String) {
        let Some(node) = graph.node(id) else {
            return (label_of(port), String::new());
        };
        if port == NEW_PORT
            && matches!(
                node.kind,
                NodeKind::Input | NodeKind::Output | NodeKind::Join
            )
        {
            let doc = match node.kind {
                NodeKind::Input => "Link to an input to make it a new parameter of the graph.",
                NodeKind::Join => "Link an output to it to join it after the others.",
                _ => "Link an output to it to make it a new output of the graph.",
            };
            return (NEW_PORT.into(), doc.into());
        }
        let notes = match side {
            Side::Input => &node.meta.inputs,
            Side::Output => &node.meta.outputs,
        };
        let note = notes.get(port);
        let (label, doc) = match &node.kind {
            NodeKind::Node(node) => self
                .meta
                .node(node)
                .and_then(|meta| match side {
                    Side::Input => meta.inputs.iter().find(|p| p.name == port),
                    Side::Output => meta.outputs.iter().find(|p| p.name == port),
                })
                .map_or_else(
                    || (label_of(port), String::new()),
                    |meta| (meta.label(), markdown(meta.doc)),
                ),
            // Graphs can not use themselves, the depth only guards against
            // a library which was edited by hand.
            NodeKind::Graph(name) if depth < 32 => match self.library.get(name) {
                Some(inner) => {
                    let (note, source) = match side {
                        Side::Input => (
                            inner.about.params.get(port),
                            inner
                                .param_source(port)
                                .map(|(node, port)| (node, Side::Input, port)),
                        ),
                        Side::Output => (
                            inner.about.outputs.get(port),
                            inner
                                .outputs()
                                .iter()
                                .find(|output| output.name == port)
                                .map(|output| (output.node, Side::Output, output.output.as_str())),
                        ),
                    };
                    let doc = note.and_then(|note| note.doc.clone()).unwrap_or_else(|| {
                        source.map_or_else(String::new, |(node, side, port)| {
                            self.port_text(inner, node, side, port, depth + 1).1
                        })
                    });
                    // A parameter is called what the graph calls it.
                    let label = note
                        .and_then(|note| note.label.clone())
                        .unwrap_or_else(|| label_of(port));
                    (label, doc)
                }
                None => (label_of(port), String::new()),
            },
            NodeKind::Graph(_) => (label_of(port), String::new()),
            // A parameter and an output of this graph are described by their
            // note, or like the port they come from.
            NodeKind::Input | NodeKind::Output if depth < 32 => {
                let (note, source) = match node.kind {
                    NodeKind::Input => (
                        graph.about.params.get(port),
                        graph
                            .param_source(port)
                            .map(|(node, port)| (node, Side::Input, port)),
                    ),
                    _ => (
                        graph.about.outputs.get(port),
                        graph
                            .outputs()
                            .iter()
                            .find(|output| output.name == port)
                            .map(|output| (output.node, Side::Output, output.output.as_str())),
                    ),
                };
                let doc = note.and_then(|note| note.doc.clone()).unwrap_or_else(|| {
                    source.map_or_else(String::new, |(node, side, port)| {
                        self.port_text(graph, node, side, port, depth + 1).1
                    })
                });
                (
                    note.and_then(|note| note.label.clone())
                        .unwrap_or_else(|| label_of(port)),
                    doc,
                )
            }
            NodeKind::Input | NodeKind::Output => (label_of(port), String::new()),
            // A member is called after what is linked to it.
            NodeKind::Join => match side {
                Side::Output => ("Joined".into(), "All members, one after the other.".into()),
                Side::Input => {
                    let label = match node.inputs.get(port) {
                        Some(Input::Link { node, output, .. }) => {
                            let source = self
                                .pins(*node)
                                .map_or_else(|| label_of(output), |info| info.title);
                            format!("{port}. {source}: {}", label_of(output))
                        }
                        _ => label_of(port),
                    };
                    (label, format!("Part {port} of the join."))
                }
            },
        };
        (
            note.and_then(|note| note.label.clone()).unwrap_or(label),
            note.and_then(|note| note.doc.clone()).unwrap_or(doc),
        )
    }

    fn section(&self, kind: &NodeKind, input: &str) -> &'static str {
        let meta = match kind {
            NodeKind::Node(id) => self.meta.node(id),
            NodeKind::Graph(_) | NodeKind::Input | NodeKind::Output | NodeKind::Join => None,
        };
        meta.and_then(|meta| meta.inputs.iter().find(|port| port.name == input))
            .map_or("", |port| port.section)
    }

    /// What the numbers of an input are: what the node says, and for a node which is
    /// a graph, what the input its parameter is linked to says.
    pub(super) fn input_quantity(
        &self,
        graph: &Graph,
        id: NodeId,
        input: &str,
        depth: u32,
    ) -> Quantity {
        match graph.node(id).map(|node| &node.kind) {
            Some(NodeKind::Node(node)) => self
                .meta
                .node(node)
                .and_then(|meta| meta.inputs.iter().find(|port| port.name == input))
                .map_or(Quantity::Number, |port| port.quantity),
            // The depth guards against a graph which uses itself.
            Some(NodeKind::Graph(name)) if depth < 32 => {
                self.library.get(name).map_or(Quantity::Number, |graph| {
                    self.param_quantity(graph, input, depth + 1)
                })
            }
            Some(NodeKind::Graph(_) | NodeKind::Input | NodeKind::Output | NodeKind::Join)
            | None => Quantity::Number,
        }
    }

    /// What the numbers of a parameter of `graph` are.
    pub(super) fn param_quantity(&self, graph: &Graph, name: &str, depth: u32) -> Quantity {
        match graph.param_source(name) {
            Some((node, input)) => self.input_quantity(graph, node, input, depth),
            None => Quantity::Number,
        }
    }

    /// A parameter of the open graph as a port: of its own type, or of the
    /// type of the first port it is linked to.
    pub(super) fn param_info(&self, param: &GraphParam) -> PinInfo {
        let source = self
            .graph()
            .param_source(&param.name)
            .and_then(|(node, port)| {
                let info = self.pins(node)?;
                info.inputs.into_iter().find(|input| input.name == port)
            });
        let ty = match &param.ty {
            Some(name) => self
                .registry
                .type_named(name)
                .map_or(PinType::Unknown, PinType::Exact),
            None => source.as_ref().map_or(PinType::Unknown, |port| {
                port.typed().map_or(port.ty, PinType::Exact)
            }),
        };
        let default = match (&param.default, &ty) {
            (Some(value), _) => value_words(value),
            (None, _) => source
                .as_ref()
                .map(|port| port.default.clone())
                .unwrap_or_default(),
        };
        let cardinality = param
            .cardinality
            .or(source.as_ref().map(|port| port.cardinality))
            .unwrap_or(Cardinality::Many);
        PinInfo {
            default,
            choices: source.map(|port| port.choices).unwrap_or_default(),
            ..PinInfo::new(param.name.clone(), ty, cardinality)
        }
    }

    /// The pins of node `id` of the open graph, without their text.
    fn pins(&self, id: NodeId) -> Option<NodeInfo> {
        let mut info = self.declared_pins(id)?;
        if self.graph().output_node() == Some(id) {
            for (pin, output) in info.inputs.iter_mut().zip(self.graph().outputs()) {
                pin.members = self.carried(output.node, &output.output).to_vec();
            }
        }
        for pin in &mut info.outputs {
            pin.members = self.carried(id, &pin.name).to_vec();
            // A node which takes any shape gives what it was given.
            match &pin.members[..] {
                [] => {}
                [member] => {
                    (pin.ty, pin.cardinality) = (PinType::Exact(member.ty), member.cardinality)
                }
                _ => pin.ty = PinType::Unknown,
            }
        }
        Some(info)
    }

    /// What `output` of `node` carries, nothing if the graph does not run that
    /// far.
    pub(super) fn carried(&self, node: NodeId, output: &str) -> &[Member] {
        let carried = self.carried.get_or_init(|| {
            let start = Instant::now();
            let carried = self.host.programs(|programs| {
                self.graph().carried(Context {
                    registry: &self.registry,
                    programs,
                    graphs: &self.programs,
                })
            });
            self.host.took("document.carried", start.elapsed());
            carried
        });
        carried
            .get(&node)
            .and_then(|outputs| outputs.iter().find(|(name, _)| name == output))
            .map_or(&[], |(_, members)| members)
    }

    /// The pins of a node by what it says of itself, wherever it is used.
    fn declared_pins(&self, id: NodeId) -> Option<NodeInfo> {
        let node = self.graph().node(id)?;
        let name = match &node.kind {
            NodeKind::Node(id) | NodeKind::Graph(id) => id.as_str(),
            NodeKind::Input => "Input",
            NodeKind::Output => "Output",
            NodeKind::Join => "Join",
        };
        let custom = node.meta.name.clone();

        // The parameters of the graph are the outputs of its input node, and
        // its outputs the inputs of the output node.
        match node.kind {
            NodeKind::Input => {
                let outputs = self
                    .graph()
                    .params()
                    .iter()
                    .map(|param| self.param_info(param))
                    .chain([new_port()])
                    .collect();
                return Some(NodeInfo {
                    title: custom.unwrap_or_else(|| name.into()),
                    doc: String::new(),
                    inputs: Vec::new(),
                    outputs,
                    known: true,
                });
            }
            NodeKind::Output => {
                let inputs = self
                    .graph()
                    .outputs()
                    .iter()
                    // It takes any type.
                    .map(|output| PinInfo::new(&*output.name, PinType::Unknown, Cardinality::Many))
                    .chain([new_port()])
                    .collect();
                return Some(NodeInfo {
                    title: custom.unwrap_or_else(|| name.into()),
                    doc: String::new(),
                    inputs,
                    outputs: Vec::new(),
                    known: true,
                });
            }
            NodeKind::Join => {
                return Some(self.join_pins(id, custom.unwrap_or_else(|| name.into())));
            }
            _ => {}
        }

        // Another graph shows up with its parameters and outputs as pins.
        if let NodeKind::Graph(graph) = &node.kind
            && let Some(program) = self.programs.get(graph)
        {
            let info = |program: &Program| NodeInfo {
                title: custom.unwrap_or_else(|| graph.clone()),
                doc: String::new(),
                inputs: program
                    .visible_params()
                    .map(|param| PinInfo {
                        default: param.default.to_vec(),
                        ..PinInfo::new(
                            param.name.clone(),
                            PinType::Exact(program.slot(param.slot).ty),
                            program.slot(param.slot).cardinality,
                        )
                    })
                    .collect(),
                outputs: one_for_each_name(program.visible_outputs().map(|output| {
                    PinInfo::new(
                        output.name.clone(),
                        PinType::Exact(program.slot(output.slot).ty),
                        program.slot(output.slot).cardinality,
                    )
                })),
                known: true,
            };
            return Some(self.host.programs(|programs| info(programs.get(*program))));
        }
        let is_graph = matches!(node.kind, NodeKind::Graph(_));

        if let Some(generic) = self.registry.generic(name).filter(|_| !is_graph) {
            let port = |port: &oneiroi_core::node::GenericPort| PinInfo {
                default: port.default.words().into(),
                required: port.is_required(),
                default_ty: port
                    .default
                    .type_name()
                    .and_then(|name| self.registry.type_named(name)),
                choices: port
                    .choices
                    .iter()
                    .map(|choice| choice.to_string())
                    .collect(),
                ..PinInfo::new(port.name, port.ty.into(), port.cardinality)
            };
            return Some(NodeInfo {
                title: custom.unwrap_or_else(|| self.label(generic.id)),
                doc: String::new(),
                inputs: generic.inputs.iter().map(port).collect(),
                outputs: generic.outputs.iter().map(port).collect(),
                known: true,
            });
        }
        if let Some(def) = self.registry.get(name).filter(|_| !is_graph) {
            let port = |port: &oneiroi_core::node::PortDecl| PinInfo {
                default: port.default.words().into(),
                required: port.default.is_none(),
                choices: port
                    .choices
                    .iter()
                    .map(|choice| choice.to_string())
                    .collect(),
                ..PinInfo::new(port.name, PinType::Exact(port.ty), port.cardinality)
            };
            return Some(NodeInfo {
                title: custom.unwrap_or_else(|| self.label(def.id)),
                doc: String::new(),
                inputs: def.inputs.iter().map(port).collect(),
                outputs: def.outputs.iter().map(port).collect(),
                known: true,
            });
        }

        // Show what the file says about a node of an unknown type, so its links stay
        // visible and nothing is lost.
        let unknown = |name: &str| PinInfo::new(name, PinType::Unknown, Cardinality::Many);
        let mut outputs: Vec<String> = self
            .graph()
            .nodes()
            .flat_map(|(_, other)| other.inputs.values())
            .filter_map(|input| match input {
                Input::Link { node, output, .. } if *node == id => Some(output.clone()),
                _ => None,
            })
            .collect();
        outputs.sort();
        outputs.dedup();
        Some(NodeInfo {
            title: custom.unwrap_or_else(|| name.into()),
            doc: String::new(),
            inputs: node.inputs.keys().map(|name| unknown(name)).collect(),
            outputs: outputs.iter().map(|name| unknown(name)).collect(),
            known: false,
        })
    }

    /// The pins of a join: a member for each link, in their order, and a new
    /// one after them. Each shows what is linked to it, and the output what
    /// the first member is.
    fn join_pins(&self, id: NodeId, title: String) -> NodeInfo {
        let graph = self.graph();
        let source = |input: &Input| match input {
            Input::Link { node, output, .. } => self
                .pins(*node)?
                .outputs
                .into_iter()
                .find(|port| port.name == *output),
            _ => None,
        };
        let members: Vec<PinInfo> = graph
            .join_inputs(id)
            .into_iter()
            .map(|(name, input)| {
                let source = source(input);
                PinInfo::new(
                    name,
                    source.as_ref().map_or(PinType::Unknown, |port| port.ty),
                    source
                        .as_ref()
                        .map_or(Cardinality::Many, |port| port.cardinality),
                )
            })
            .collect();
        // Parts of several types are a value of all of them, which nothing
        // tells about but what comes of it.
        let ty = match members.first().map(|member| member.ty) {
            Some(first) if members.iter().all(|member| member.ty == first) => first,
            _ => PinType::Unknown,
        };
        let joined = PinInfo::new(
            JOINED,
            ty,
            match ty {
                PinType::Exact(ty) if ty.composite => Cardinality::Grouped,
                _ if members
                    .iter()
                    .any(|member| member.cardinality == Cardinality::Grouped) =>
                {
                    Cardinality::Grouped
                }
                _ => Cardinality::Many,
            },
        );
        NodeInfo {
            title,
            doc: String::new(),
            inputs: members.into_iter().chain([new_port()]).collect(),
            outputs: vec![joined],
            known: true,
        }
    }
}
