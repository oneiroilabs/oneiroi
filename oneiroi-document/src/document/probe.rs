//! What a few nodes of a graph give, found on the CPU while the graph is
//! edited: where a gizmo is shown, and what the inputs which are linked are.
//!
//! The nodes are copied into a graph of their own with their parameters as plain
//! numbers. The same graph gives the same values, so it only runs when it is
//! another one than before.

use std::collections::{BTreeMap, HashMap, HashSet};

use glam::{Quat, Vec3};
use oneiroi_core::{
    engine::{CpuExecutor, Engine},
    node::NodeRegistry,
    types::{DataType, Similarity},
};
use oneiroi_graph::{Context, Graph, Input, Node, NodeId, NodeKind};
use oneiroi_nodes::{
    curve::TRANSLATE,
    primitive::CIRCLE,
    reference::{REFERENCE, TRANSFORM},
    value::{F32, VEC3},
};

use crate::{Host, PinType, values::words_to_value};

use super::Document;

/// How many words of results are kept from one graph to the next.
const BUDGET_WORDS: u64 = 1 << 16;
/// How many words of an output are looked at: enough for every handle somebody can
/// tell apart, and no more of a list of a million points.
const MOST_WORDS: usize = 3 << 10;

/// The words of each output of a graph, `None` for one which can not be used.
type Outputs = Vec<Option<Vec<u32>>>;

/// Runs small graphs on the CPU.
#[derive(Default)]
pub(super) struct Probe {
    engine: Option<Engine<CpuExecutor>>,
    /// The graphs which ran last for each [`Use`], and what they gave.
    ran: [Option<(Graph, Outputs)>; 2],
}

/// What a graph is run for. Each keeps its own last result, since a drag changes
/// one of them every frame and the other one never.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Place,
    Inputs,
}

impl Probe {
    /// What the outputs of `graph` are. Nothing if it does not run.
    fn read(&mut self, of: Use, graph: Graph, registry: &NodeRegistry) -> &Outputs {
        let ran = &mut self.ran[of as usize];
        if ran.as_ref().is_none_or(|(before, _)| *before != graph) {
            let engine = self
                .engine
                .get_or_insert_with(|| Engine::new(CpuExecutor::default()));
            let outputs = run(of, engine, &graph, registry).unwrap_or_default();
            *ran = Some((graph, outputs));
        }
        &ran.as_ref().expect("it ran").1
    }
}

fn run(
    of: Use,
    engine: &mut Engine<CpuExecutor>,
    graph: &Graph,
    registry: &NodeRegistry,
) -> Option<Outputs> {
    let context = Context {
        registry,
        programs: engine.programs(),
        graphs: &HashMap::new(),
    };
    let program = graph.lower(context).ok()?;
    let program = engine.add_program(program);
    let mut instance = engine.instantiate(program);
    engine.evaluate([&mut instance]);
    let words = |name: &str| {
        let key = engine.output_key(&instance, name)?;
        let words = engine.store().read::<u32>(key)?;
        match of {
            // Where the first reference goes, which is what its row starts with.
            Use::Place => {
                let row = size_of::<Similarity>() / 4;
                words
                    .get(..row.min(words.len()))
                    .filter(|words| !words.is_empty())
            }
            Use::Inputs => Some(words).filter(|words| words.len() <= MOST_WORDS),
        }
        .map(<[u32]>::to_vec)
    };
    let outputs = graph.outputs().iter().map(|output| words(&output.name));
    let outputs = outputs.collect();
    engine.programs_mut().retain([]);
    engine.end_frame(BUDGET_WORDS);
    Some(outputs)
}

/// The part of the open graph which is copied to run it.
struct Copied {
    graph: Graph,
    /// Where the nodes of the open graph went.
    nodes: HashMap<NodeId, NodeId>,
}

impl Copied {
    fn new() -> Self {
        Self {
            graph: Graph::new("probe"),
            nodes: HashMap::new(),
        }
    }
}

/// How a node puts a shape somewhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placing {
    /// It makes references to what is linked to `shape`.
    References,
    /// It moves a curve by its `offset`.
    Offset,
}

/// How `node` puts what is linked to its input `port` somewhere else, if it does.
fn placing(node: &Node, port: &str) -> Option<Placing> {
    let NodeKind::Node(id) = &node.kind else {
        return None;
    };
    let is = |known: &str| id == known;
    match port {
        "shape" if is(TRANSFORM.id) || is(REFERENCE.id) => Some(Placing::References),
        "segments" if is(TRANSLATE.id) => Some(Placing::Offset),
        _ => None,
    }
}

impl<H: Host> Document<H> {
    /// Whether `node` is one to run just to show a gizmo: one which only
    /// calculates with numbers, points and curves.
    fn is_light(&self, node: &Node) -> bool {
        match &node.kind {
            NodeKind::Node(id) => self
                .meta
                .node(id)
                .is_some_and(|meta| matches!(meta.category, "Value" | "Points" | "Curve")),
            NodeKind::Join => true,
            NodeKind::Input | NodeKind::Output | NodeKind::Graph(_) => false,
        }
    }

    /// Copies `node` and all it depends on, unless something of that is too much
    /// to run.
    fn copy_node(&self, to: &mut Copied, id: NodeId) -> Option<NodeId> {
        if let Some(copy) = to.nodes.get(&id) {
            return Some(*copy);
        }
        let node = self.graph().node(id).filter(|node| self.is_light(node))?;
        let copy = to.graph.add_node(node.kind.clone());
        to.nodes.insert(id, copy);
        for (port, input) in &node.inputs {
            self.copy_input(to, input, copy, port)?;
        }
        Some(copy)
    }

    /// Gives `port` of the copy `node` what `input` is.
    fn copy_input(&self, to: &mut Copied, input: &Input, node: NodeId, port: &str) -> Option<()> {
        match input {
            Input::Value(value) => to.graph.set(node, port, value.clone()).ok(),
            Input::Inline(inline) => to.graph.set_inline(node, port, inline.clone()).ok(),
            Input::Link { each: true, .. } => None,
            Input::Link {
                node: from, output, ..
            } => {
                let source = self.graph().node(*from)?;
                // What a parameter is while the graph is edited.
                if matches!(source.kind, NodeKind::Input) {
                    let info = self.param_info(self.graph().param(output)?);
                    let PinType::Exact(ty) = info.ty else {
                        return None;
                    };
                    let words = self.seen_with.get(output).unwrap_or(&info.default);
                    let value = words_to_value(words, ty.scalar);
                    return to.graph.set(node, port, value).ok();
                }
                let from = self.copy_node(to, *from)?;
                to.graph.connect(from, output, node, port).ok()
            }
        }
    }

    /// The words of the inputs `ports` of `node`, which are linked: only of
    /// those whose values are easy to find.
    pub(super) fn linked_words(
        &self,
        node: NodeId,
        ports: &[(&str, &Input)],
    ) -> Vec<Option<Vec<u32>>> {
        let mut copied = Copied::new();
        let info = self.info(node);
        let mut wanted = |port: &str, input: &Input| {
            let ports = &info?.inputs;
            let ty = ports.iter().find(|known| known.name == port)?.typed()?;
            // A node which hands on what it is given, as its own type.
            let reader = [F32.id, VEC3.id]
                .into_iter()
                .zip([f32::INFO, Vec3::INFO])
                .find(|(_, read)| *read == ty)?
                .0;
            let before = (copied.graph.clone(), copied.nodes.clone());
            let reader = copied.graph.add(reader);
            match self.copy_input(&mut copied, input, reader, "values") {
                Some(()) => Some(reader),
                None => {
                    (copied.graph, copied.nodes) = before;
                    None
                }
            }
        };
        let readers: Vec<Option<NodeId>> = ports
            .iter()
            .map(|(port, input)| wanted(port, input))
            .collect();
        for (index, reader) in readers.iter().enumerate() {
            if let Some(reader) = reader {
                let added = copied
                    .graph
                    .add_output(&index.to_string(), *reader, "values");
                added.expect("it was just made");
            }
        }
        if copied.graph.outputs().is_empty() {
            return vec![None; ports.len()];
        }
        let mut probe = self.probe.borrow_mut();
        let mut read = probe.read(Use::Inputs, copied.graph, &self.registry).iter();
        readers
            .into_iter()
            .map(|reader| reader.and_then(|_| read.next().cloned().flatten()))
            .collect()
    }

    /// The nodes something is linked to on the way from `node` to what is shown,
    /// each with the input it comes in at.
    fn way_to_shown(&self, node: NodeId, shown: Option<NodeId>) -> Vec<(NodeId, &str)> {
        let graph = self.graph();
        // Everything which is shown depends on, up to `node`.
        let mut open: Vec<NodeId> = match shown.or(graph.output_node()) {
            Some(shown) if Some(shown) != graph.output_node() => vec![shown],
            _ => graph.outputs().iter().map(|output| output.node).collect(),
        };
        // For each of them, who asked for it first.
        let mut next: HashMap<NodeId, (NodeId, &str)> = HashMap::new();
        let mut seen: HashSet<NodeId> = open.iter().copied().collect();
        while let Some(id) = open.pop() {
            if id == node {
                break;
            }
            for (port, input) in graph.node(id).into_iter().flat_map(|node| &node.inputs) {
                if let Input::Link { node: from, .. } = input
                    && seen.insert(*from)
                {
                    next.insert(*from, (id, port));
                    open.push(*from);
                }
            }
        }
        let first = next.get(&node).copied();
        std::iter::successors(first, |(id, _)| next.get(id).copied()).collect()
    }

    /// Where what `node` makes is put by the nodes after it, on the way to what is
    /// shown: the first of its references. Where it is if nothing moves it, or it
    /// takes too much to find out.
    pub fn placement(&self, node: NodeId) -> Similarity {
        self.placement_within(node, self.graph().display)
    }

    /// [`Document::placement`] where only the node `shown` is shown, or the whole graph.
    pub fn placement_within(&self, node: NodeId, shown: Option<NodeId>) -> Similarity {
        self.find_placement(node, shown)
            .unwrap_or(Similarity::IDENTITY)
    }

    /// The graph is seen with other parameters than those it starts with, like where a
    /// scene sets them. Handles go where they are with these, and a drag of one of these
    /// is not one of the graph, see [`Document::dragged`].
    pub fn see_with(&mut self, params: BTreeMap<String, Vec<u32>>) {
        self.seen_with = params;
    }

    pub(crate) fn params_seen(&self) -> &BTreeMap<String, Vec<u32>> {
        &self.seen_with
    }

    fn find_placement(&self, node: NodeId, shown: Option<NodeId>) -> Option<Similarity> {
        let mut copied = Copied::new();
        // Any shape will do, it is only about where it goes.
        let mut shape = None;
        let mut steps = Vec::new();
        for (id, port) in self.way_to_shown(node, shown) {
            let node = self.graph().node(id)?;
            let Some(how) = placing(node, port) else {
                continue;
            };
            let (reader, output) = match how {
                Placing::References => {
                    let copy = copied.graph.add_node(node.kind.clone());
                    let shape = *shape.get_or_insert_with(|| copied.graph.add(CIRCLE.id));
                    copied.graph.connect(shape, "circle", copy, port).ok()?;
                    for (other, input) in node.inputs.iter().filter(|(other, _)| *other != port) {
                        self.copy_input(&mut copied, input, copy, other)?;
                    }
                    (copy, "instances")
                }
                Placing::Offset => {
                    let copy = copied.graph.add(VEC3.id);
                    if let Some(input) = node.inputs.get("offset") {
                        self.copy_input(&mut copied, input, copy, "values")?;
                    }
                    (copy, "values")
                }
            };
            let name = steps.len().to_string();
            copied.graph.add_output(&name, reader, output).ok()?;
            steps.push(how);
        }
        if steps.is_empty() {
            return None;
        }
        let mut probe = self.probe.borrow_mut();
        let read = probe.read(Use::Place, copied.graph, &self.registry);
        let mut place = Similarity::IDENTITY;
        for (index, how) in steps.into_iter().enumerate() {
            let words = read.get(index)?.as_deref()?;
            let step: Similarity = match how {
                Placing::References => bytemuck::pod_read_unaligned(bytemuck::cast_slice(words)),
                Placing::Offset => {
                    let offset: Vec3 = bytemuck::pod_read_unaligned(bytemuck::cast_slice(words));
                    Similarity::new(Quat::IDENTITY, 1.0, offset)
                }
            };
            place = step.then(&place);
        }
        // What is as small as nothing can not be dragged.
        (place.scale.abs() > 1e-6).then_some(place)
    }
}
