//! Turning a [`Graph`] into a [`Program`].

use std::{
    collections::{HashMap, HashSet},
    fmt,
};

mod carried;
mod material;
mod slices;

use oneiroi_core::{
    material::{Expr, IMAGE, Shaded},
    node::{Cardinality, GenericNode, NodeDef, NodeRegistry, PortType},
    program::{BuildError, Program, ProgramBuilder, ProgramId, ProgramSet, SlotId},
    types::{DataType, Scalar, TypeInfo},
};

use crate::{Graph, Inline, Input, NodeId, NodeKind, Value};
pub use carried::Member;
use material::{Lowered, MaterialId};
use slices::{Slices, SlicesId};

/// What the ids and names inside a graph are looked up in.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub registry: &'a NodeRegistry,
    pub programs: &'a ProgramSet,
    /// The programs of the graphs which can be used as nodes, by name.
    pub graphs: &'a HashMap<String, ProgramId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LowerError {
    /// The node the graph is broken at, to point at it in an editor.
    pub node: Option<NodeId>,
    pub port: Option<String>,
    pub kind: LowerErrorKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LowerErrorKind {
    /// No node with this id is registered.
    UnknownNode(String),
    /// No graph with this name is known.
    UnknownGraph(String),
    /// The node has no input with the name of the port.
    UnknownInput,
    /// A link comes from a node which is gone.
    MissingNode(NodeId),
    /// A link comes from an output its node does not have.
    UnknownOutput {
        node: NodeId,
        output: String,
    },
    /// A node depends on itself.
    Cycle,
    /// Nothing is linked to a required port: one without a default, or one
    /// which takes a trait, so only a link can tell which type it has.
    NeedsLink,
    /// A written out value does not fit the type of the port.
    Value {
        expected: &'static str,
    },
    /// The port takes a single value, and a list was written out for it.
    NotOne,
    /// The parameter has no type of its own and is linked to no port of
    /// one type it could take.
    ParamType(String),
    /// Only a node which is another graph can run for each element.
    EachOnNode,
    /// A graph runs for each element of one input, not of several.
    EachTwice,
    DuplicateOutput(String),
    /// A value of several types goes into a graph, whose parameters each
    /// take one.
    MixedIntoGraph,
    /// A list goes where values per pixel are taken: only a single value
    /// is the same for every pixel.
    ListPerPixel,
    /// A choice of a node which works per pixel is linked: it is part of
    /// the shader, so it has to be picked.
    LinkedChoice,
    /// Values per pixel or a material go somewhere which keeps values:
    /// into a join, into or out of a graph.
    NotStored,
    /// A material is set on what a graph gives for each element.
    MaterialForEach,
    /// An image is linked: it has to be named right at the input.
    LinkedImage,
    /// A whole number is measured from a shape, which only the device may know.
    MeasuredCount,
    /// A material reads more images than a draw can bind.
    TooManyImages,
    Build(BuildError),
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(node) = self.node {
            write!(f, "node {}", node.0)?;
            if let Some(port) = &self.port {
                write!(f, ", `{port}`")?;
            }
            write!(f, ": ")?;
        }
        match &self.kind {
            LowerErrorKind::UnknownNode(id) => write!(f, "there is no node `{id}`"),
            LowerErrorKind::UnknownGraph(name) => write!(f, "there is no graph `{name}`"),
            LowerErrorKind::UnknownInput => write!(f, "the node has no such input"),
            LowerErrorKind::MissingNode(node) => {
                write!(f, "linked to node {} which is gone", node.0)
            }
            LowerErrorKind::UnknownOutput { node, output } => {
                write!(f, "node {} has no output `{output}`", node.0)
            }
            LowerErrorKind::Cycle => write!(f, "the node depends on itself"),
            LowerErrorKind::NeedsLink => write!(f, "something has to be connected here"),
            LowerErrorKind::Value { expected } => {
                write!(f, "the value is not a list of `{expected}`")
            }
            LowerErrorKind::NotOne => write!(f, "only a single value can go here"),
            LowerErrorKind::ParamType(name) => write!(
                f,
                "the parameter `{name}` needs a type of its own, or a link to a port of one type"
            ),
            LowerErrorKind::EachOnNode => {
                write!(f, "only a graph can run for each element")
            }
            LowerErrorKind::EachTwice => {
                write!(f, "a graph can run for each element of one input only")
            }
            LowerErrorKind::DuplicateOutput(name) => {
                write!(f, "there are two outputs `{name}`")
            }
            LowerErrorKind::MixedIntoGraph => write!(
                f,
                "a graph takes one type at each parameter, and this is a join of several"
            ),
            LowerErrorKind::ListPerPixel => write!(
                f,
                "a list can not be a value per pixel, only a single value can"
            ),
            LowerErrorKind::LinkedChoice => write!(
                f,
                "in a material this is part of the shader, so it has to be picked, not linked"
            ),
            LowerErrorKind::LinkedImage => write!(
                f,
                "an image has to be named right here, by the path of its file"
            ),
            LowerErrorKind::MeasuredCount => write!(
                f,
                "a number measured from a shape can not say how many there are"
            ),
            LowerErrorKind::TooManyImages => write!(
                f,
                "a material reads {} images at most",
                oneiroi_core::material::MAX_MATERIAL_TEXTURES
            ),
            LowerErrorKind::NotStored => write!(
                f,
                "values per pixel and materials can only go into material nodes and Set Material"
            ),
            LowerErrorKind::MaterialForEach => write!(
                f,
                "a graph which runs for each element can not set materials yet"
            ),
            LowerErrorKind::Build(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LowerError {}

impl Value {
    /// The value as elements of `ty`, if it is some.
    fn words(&self, ty: &TypeInfo) -> Option<&[u32]> {
        let words: &[u32] = match (self, ty.scalar) {
            (Self::F32(values), Scalar::F32) => bytemuck::cast_slice(values),
            (Self::U32(values), Scalar::U32) => values,
            _ => return None,
        };
        words
            .len()
            .is_multiple_of(ty.words as usize)
            .then_some(words)
    }
}

/// What a node of the graph turned out to be.
#[derive(Clone, Copy)]
enum Target<'a> {
    Node(&'static NodeDef),
    Generic(&'static GenericNode),
    Graph(ProgramId, &'a Program),
}

struct Port {
    name: String,
    ty: PortType,
    cardinality: Cardinality,
    default: Vec<u32>,
    /// The type of the default, and of a value written out for the port.
    value_ty: Option<TypeInfo>,
    /// Whether lowering fails while nothing is linked to it.
    required: bool,
}

impl Target<'_> {
    fn inputs(&self, registry: &NodeRegistry) -> Vec<Port> {
        match self {
            Self::Node(node) => node
                .inputs
                .iter()
                .map(|port| Port {
                    name: port.name.into(),
                    ty: PortType::Exact(port.ty),
                    cardinality: port.cardinality,
                    default: port.default.words().into(),
                    value_ty: Some(port.ty),
                    required: port.default.is_none(),
                })
                .collect(),
            Self::Generic(node) => node
                .inputs
                .iter()
                .map(|port| Port {
                    name: port.name.into(),
                    ty: port.ty,
                    cardinality: port.cardinality,
                    default: port.default.words().into(),
                    value_ty: match port.ty {
                        PortType::Exact(ty) => Some(ty),
                        PortType::Trait(_) => port
                            .default
                            .type_name()
                            .and_then(|name| registry.type_named(name)),
                    },
                    required: port.is_required(),
                })
                .collect(),
            // The offsets of grouped parameters go along with them, and
            // are no ports of their own.
            Self::Graph(_, program) => program
                .visible_params()
                .map(|param| Port {
                    name: param.name.clone(),
                    ty: PortType::Exact(program.slot(param.slot).ty),
                    cardinality: program.slot(param.slot).cardinality,
                    default: param.default.to_vec(),
                    value_ty: Some(program.slot(param.slot).ty),
                    required: false,
                })
                .collect(),
        }
    }

    fn outputs(&self) -> Vec<String> {
        match self {
            Self::Node(node) => node.outputs.iter().map(|p| p.name.into()).collect(),
            Self::Generic(node) => node.outputs.iter().map(|p| p.name.into()).collect(),
            Self::Graph(_, program) => program.visible_outputs().map(|o| o.name.clone()).collect(),
        }
    }
}

/// What an output of a lowered node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arg {
    /// A value, and the material it is drawn with if one was set on it.
    Slot(SlotId, Option<MaterialId>),
    /// A value of one type joined of parts with several materials, drawn
    /// in slices of [`Lowerer::slices`].
    Slices(SlotId, SlicesId),
    /// A value per pixel: an expression of [`Lowerer::exprs`].
    Shaded(u32, Shaded),
    /// A material of [`Lowerer::materials`].
    Material(MaterialId),
}

impl Arg {
    fn slot(self) -> Option<SlotId> {
        match self {
            Self::Slot(slot, _) | Self::Slices(slot, _) => Some(slot),
            Self::Shaded(..) | Self::Material(_) => None,
        }
    }
}

struct Lowerer<'a> {
    graph: &'a Graph,
    context: Context<'a>,
    builder: ProgramBuilder,
    /// The outputs of every node that is lowered already, by name.
    done: HashMap<NodeId, Vec<(String, Arg)>>,
    /// The parts of every join in their order, of which its members are
    /// put together by type. A port which takes them all as one type gets
    /// them in this order.
    ordered: HashMap<NodeId, Vec<Arg>>,
    visiting: HashSet<NodeId>,
    /// The parameters of the graph, by name, as far as they have a type.
    params: Vec<(String, Arg)>,
    /// Every step of working out a value per pixel.
    exprs: Vec<Expr>,
    /// The slots of the value expressions, by expression.
    material_values: HashMap<u32, SlotId>,
    materials: Vec<Lowered>,
    /// The materials of the program, by the material they are.
    program_materials: HashMap<MaterialId, u32>,
    slices: Vec<Slices>,
    /// The names images are given by, see [`Lowerer::text`].
    texts: Vec<std::sync::Arc<str>>,
}

impl<'a> Lowerer<'a> {
    fn target(&self, kind: &NodeKind) -> Result<Target<'a>, LowerErrorKind> {
        match kind {
            NodeKind::Node(id) => {
                let registry = self.context.registry;
                if let Some(generic) = registry.generic(id) {
                    Ok(Target::Generic(generic))
                } else if let Some(node) = registry.get(id) {
                    Ok(Target::Node(node))
                } else {
                    Err(LowerErrorKind::UnknownNode(id.clone()))
                }
            }
            NodeKind::Graph(name) => match self.context.graphs.get(name) {
                Some(id) => Ok(Target::Graph(*id, self.context.programs.get(*id))),
                None => Err(LowerErrorKind::UnknownGraph(name.clone())),
            },
            // Their ports are the parameters and outputs of the graph, see
            // `Lowerer::node`.
            NodeKind::Input => Err(LowerErrorKind::UnknownNode("input".into())),
            NodeKind::Output => Err(LowerErrorKind::UnknownNode("output".into())),
            // Its ports are its parts, see `Lowerer::join`.
            NodeKind::Join => Err(LowerErrorKind::UnknownNode("join".into())),
        }
    }

    /// Makes every parameter of the graph, in their order, which has a
    /// type: its own, or the one of the first port it is linked to.
    fn params(&mut self) -> Result<(), LowerError> {
        for param in self.graph.params() {
            let at = |kind| LowerError {
                node: None,
                port: Some(param.name.clone()),
                kind,
            };
            let source = self
                .graph
                .param_source(&param.name)
                .and_then(|(node, port)| {
                    let node = self.graph.node(node)?;
                    let target = self.target(&node.kind).ok()?;
                    target
                        .inputs(self.context.registry)
                        .into_iter()
                        .find(|input| input.name == port)
                });
            let registry = self.context.registry;
            let (ty, cardinality) = match (&param.ty, source.as_ref()) {
                (Some(name), _) => {
                    let ty = registry.type_named(name).ok_or_else(|| {
                        at(LowerErrorKind::Value {
                            expected: "a known type",
                        })
                    })?;
                    let cardinality = param
                        .cardinality
                        .or(source.as_ref().map(|port| port.cardinality))
                        .unwrap_or(Cardinality::Many);
                    (ty, cardinality)
                }
                (
                    None,
                    Some(Port {
                        ty: PortType::Exact(ty),
                        cardinality,
                        ..
                    }),
                ) => (*ty, *cardinality),
                // A port of a trait with a default of one type takes values
                // of that type written out for it, so a parameter too.
                (
                    None,
                    Some(Port {
                        ty: PortType::Trait(_),
                        value_ty: Some(ty),
                        cardinality,
                        ..
                    }),
                ) => (*ty, *cardinality),
                // Nothing to tell its type by, so it can not be made. Where
                // something takes it anyway, that is an error there.
                (None, _) => continue,
            };
            let from_port = source.as_ref().filter(|port| port.value_ty == Some(ty));
            let default: Vec<u32> = match &param.default {
                Some(value) => value
                    .words(&ty)
                    .ok_or_else(|| at(LowerErrorKind::Value { expected: ty.name }))?
                    .to_vec(),
                None => from_port
                    .map(|port| port.default.clone())
                    .unwrap_or_default(),
            };
            let default = match (cardinality, default.is_empty()) {
                (Cardinality::One, true) => vec![0; ty.words as usize],
                (Cardinality::One, false) if default.len() != ty.words as usize => {
                    return Err(at(LowerErrorKind::NotOne));
                }
                _ => default,
            };
            let name = param.name.clone();
            let slot = match cardinality {
                Cardinality::One => self.builder.param_one(name.clone(), ty, &default),
                Cardinality::Many => self.builder.param_words(name.clone(), ty, &default),
                Cardinality::Grouped => self.builder.param_grouped(name.clone(), ty, &default),
            };
            self.params.push((name, Arg::Slot(slot, None)));
        }
        Ok(())
    }

    /// Lowers `id` and everything it depends on.
    fn node(&mut self, id: NodeId) -> Result<(), LowerError> {
        if self.done.contains_key(&id) {
            return Ok(());
        }
        // The input node gives the parameters, the output node gives nothing.
        match self.graph.node(id).map(|node| &node.kind) {
            Some(NodeKind::Input) => {
                self.done.insert(id, self.params.clone());
                return Ok(());
            }
            Some(NodeKind::Output) => {
                self.done.insert(id, Vec::new());
                return Ok(());
            }
            Some(NodeKind::Join) => return self.join(id),
            _ => {}
        }
        let at = |port: Option<&str>, kind| LowerError {
            node: Some(id),
            port: port.map(Into::into),
            kind,
        };

        let node = self
            .graph
            .node(id)
            .ok_or_else(|| at(None, LowerErrorKind::MissingNode(id)))?;
        if !self.visiting.insert(id) {
            return Err(at(None, LowerErrorKind::Cycle));
        }
        let target = self.target(&node.kind).map_err(|kind| at(None, kind))?;

        let ports = target.inputs(self.context.registry);
        if let Some(unknown) = node
            .inputs
            .keys()
            .find(|name| !ports.iter().any(|port| port.name == **name))
        {
            return Err(at(Some(unknown), LowerErrorKind::UnknownInput));
        }

        let mut slots = Vec::with_capacity(ports.len());
        // The input the node runs for each element of, if there is one.
        let mut each = None;
        for port in &ports {
            let exact = |kind| port.value_ty.ok_or_else(|| at(Some(&port.name), kind));
            let words = |value: &'a Value, ty: &TypeInfo| {
                let words = value.words(ty).ok_or_else(|| {
                    at(
                        Some(&port.name),
                        LowerErrorKind::Value { expected: ty.name },
                    )
                })?;
                match port.cardinality == Cardinality::One && words.len() != ty.words as usize {
                    true => Err(at(Some(&port.name), LowerErrorKind::NotOne)),
                    false => Ok(words),
                }
            };

            let slot = match node.inputs.get(&port.name) {
                // A graph fills in its own defaults.
                None if matches!(target, Target::Graph(..)) => None,
                None if port.required => {
                    return Err(at(Some(&port.name), LowerErrorKind::NeedsLink));
                }
                None => {
                    let ty = exact(LowerErrorKind::NeedsLink)?;
                    let slot = self.builder.constant_words(ty, &port.default);
                    Some(vec![Arg::Slot(slot, None)])
                }
                Some(Input::Value(Value::Text(text))) => {
                    let ty = exact(LowerErrorKind::NeedsLink)?;
                    if ty != IMAGE {
                        return Err(at(
                            Some(&port.name),
                            LowerErrorKind::Value { expected: ty.name },
                        ));
                    }
                    let word = self.text(text);
                    let slot = self.builder.constant_words(ty, &[word]);
                    Some(vec![Arg::Slot(slot, None)])
                }
                Some(Input::Value(value)) => {
                    let ty = exact(LowerErrorKind::NeedsLink)?;
                    let slot = self.builder.constant_words(ty, words(value, &ty)?);
                    Some(vec![Arg::Slot(slot, None)])
                }
                Some(Input::Inline(inline)) => Some(vec![
                    self.inline(inline, port)
                        .map_err(|kind| at(Some(&port.name), kind))?,
                ]),
                Some(Input::Link {
                    node,
                    output,
                    each: per_element,
                }) => {
                    if *per_element {
                        let kind = match (&target, each) {
                            (Target::Graph(..), None) => None,
                            (Target::Graph(..), Some(_)) => Some(LowerErrorKind::EachTwice),
                            _ => Some(LowerErrorKind::EachOnNode),
                        };
                        if let Some(kind) = kind {
                            return Err(at(Some(&port.name), kind));
                        }
                        each = Some(slots.len());
                    }
                    if self.graph.node(*node).is_none() {
                        return Err(at(Some(&port.name), LowerErrorKind::MissingNode(*node)));
                    }
                    self.node(*node)?;
                    let mut members = self.members(*node, output);
                    if members.len() > 1
                        && let Some(ordered) = self.ordered.get(node)
                    {
                        members.clone_from(ordered);
                    }
                    if members.is_empty() {
                        let kind = match self.graph.node(*node).map(|node| &node.kind) {
                            Some(NodeKind::Input) if self.graph.param(output).is_some() => {
                                LowerErrorKind::ParamType(output.clone())
                            }
                            _ => LowerErrorKind::UnknownOutput {
                                node: *node,
                                output: output.clone(),
                            },
                        };
                        return Err(at(Some(&port.name), kind));
                    }
                    // Only a node which keeps its elements where they are
                    // gets a value of several materials as it is, and
                    // Set Material, which draws all of it with one.
                    let keeps = members.len() == 1
                        && match target {
                            Target::Node(node) => Self::keeps_elements(node, slots.len()),
                            Target::Generic(generic) => slots.is_empty() && self.binds(generic),
                            Target::Graph(..) => false,
                        };
                    if !keeps {
                        members = self.split(members);
                    }
                    let mut realized = Vec::with_capacity(members.len());
                    for arg in members {
                        realized.push(
                            self.realized(arg, port)
                                .map_err(|kind| at(Some(&port.name), kind))?,
                        );
                    }
                    Some(
                        self.unified(realized)
                            .map_err(|kind| at(Some(&port.name), kind))?,
                    )
                }
            };
            slots.push(slot);
        }

        // A value of several types is a member for each of them: the node
        // is made once for every member, and for every combination of them
        // if several of its inputs have some. Graphs take one type at each
        // parameter.
        if let Some((index, _)) = slots
            .iter()
            .enumerate()
            .find(|(_, members)| members.as_ref().is_some_and(|members| members.len() > 1))
        {
            let mixed = match (&target, each) {
                (Target::Graph(..), _) => Some(LowerErrorKind::MixedIntoGraph),
                (_, Some(_)) => Some(LowerErrorKind::EachOnNode),
                _ => None,
            };
            if let Some(kind) = mixed {
                return Err(at(Some(&ports[index].name), kind));
            }
        }
        let mut combinations: Vec<Vec<Option<Arg>>> = vec![Vec::new()];
        for members in &slots {
            combinations = match members {
                None => combinations
                    .into_iter()
                    .map(|mut given| {
                        given.push(None);
                        given
                    })
                    .collect(),
                Some(members) => combinations
                    .into_iter()
                    .flat_map(|given| {
                        members.iter().map(move |member| {
                            let mut given = given.clone();
                            given.push(Some(*member));
                            given
                        })
                    })
                    .collect(),
            };
        }

        let names = target.outputs();
        let mut made: Vec<(String, Arg)> = Vec::new();
        for args in &combinations {
            let outputs = match target {
                Target::Node(node) => {
                    let given: Vec<Arg> = args.iter().map(|arg| arg.unwrap()).collect();
                    self.apply(node, &given)
                }
                Target::Generic(generic) => {
                    let given: Vec<Arg> = args.iter().map(|arg| arg.unwrap()).collect();
                    self.generic(generic, &given)
                }
                Target::Graph(callee, program) => self.call(callee, program, args, each),
            }
            .map_err(|(port, kind)| at(port.as_deref(), kind))?;
            made.extend(names.iter().cloned().zip(outputs));
        }
        // Members which came out of one type are one again.
        let made = match combinations.len() {
            1 => made,
            _ => self.regrouped(made).map_err(|kind| at(None, kind))?,
        };

        self.visiting.remove(&id);
        self.done.insert(id, made);
        Ok(())
    }

    /// The slots of output `output` of a lowered node: one, or a member
    /// for each type of a value of several. None if there is no such
    /// output.
    fn members(&self, node: NodeId, output: &str) -> Vec<Arg> {
        self.done[&node]
            .iter()
            .filter(|(name, _)| name == output)
            .map(|(_, arg)| *arg)
            .collect()
    }

    /// The members a port gets, as it takes them: all joined in their order
    /// if they are of one type and drawn with one material, else one for
    /// each type and material, which the node is made once for each of.
    fn unified(&mut self, members: Vec<Arg>) -> Result<Vec<Arg>, LowerErrorKind> {
        if members.len() == 1 {
            return Ok(members);
        }
        let named = members
            .into_iter()
            .map(|arg| (String::new(), arg))
            .collect();
        Ok(self
            .regrouped(named)?
            .into_iter()
            .map(|(_, arg)| arg)
            .collect())
    }

    /// `made` with every output joined into one member per type and
    /// material, in the order they first come.
    fn regrouped(
        &mut self,
        made: Vec<(String, Arg)>,
    ) -> Result<Vec<(String, Arg)>, LowerErrorKind> {
        type Group = (String, TypeInfo, Option<MaterialId>, Vec<SlotId>);
        let mut groups: Vec<Group> = Vec::new();
        let mut split = Vec::with_capacity(made.len());
        for (name, arg) in made {
            split.extend(
                self.split(vec![arg])
                    .into_iter()
                    .map(|arg| (name.clone(), arg)),
            );
        }
        for (name, arg) in split {
            let Arg::Slot(slot, material) = arg else {
                return Err(LowerErrorKind::NotStored);
            };
            let ty = self.builder.slot_type(slot);
            match groups
                .iter_mut()
                .find(|(other, other_ty, other_material, _)| {
                    // References stay side by side, see `Lowerer::by_material`.
                    *other == name
                        && *other_ty == ty
                        && *other_material == material
                        && ty.prototype.is_none()
                }) {
                Some((_, _, _, slots)) => slots.push(slot),
                None => groups.push((name, ty, material, vec![slot])),
            }
        }
        groups
            .into_iter()
            .map(|(name, _, material, slots)| {
                let slot = match slots.as_slice() {
                    [one] => *one,
                    _ => self.builder.join(&slots).map_err(LowerErrorKind::Build)?,
                };
                Ok((name, Arg::Slot(slot, material)))
            })
            .collect()
    }

    /// Lowers a [join](NodeKind::Join): its parts in their order, each of
    /// which has to be linked.
    fn join(&mut self, id: NodeId) -> Result<(), LowerError> {
        let at = |port: Option<&str>, kind| LowerError {
            node: Some(id),
            port: port.map(Into::into),
            kind,
        };
        if !self.visiting.insert(id) {
            return Err(at(None, LowerErrorKind::Cycle));
        }
        let inputs: Vec<(String, Input)> = self
            .graph
            .join_inputs(id)
            .into_iter()
            .map(|(name, input)| (name.to_owned(), input.clone()))
            .collect();
        let mut slots = Vec::with_capacity(inputs.len());
        for (name, input) in &inputs {
            let Input::Link { node, output, each } = input else {
                return Err(at(Some(name), LowerErrorKind::NeedsLink));
            };
            if *each {
                return Err(at(Some(name), LowerErrorKind::EachOnNode));
            }
            if self.graph.node(*node).is_none() {
                return Err(at(Some(name), LowerErrorKind::MissingNode(*node)));
            }
            self.node(*node)?;
            let members = self.members(*node, output);
            if members.is_empty() {
                return Err(at(
                    Some(name),
                    LowerErrorKind::UnknownOutput {
                        node: *node,
                        output: output.clone(),
                    },
                ));
            }
            slots.extend(members);
        }
        if slots.is_empty() {
            return Err(at(None, LowerErrorKind::Build(BuildError::JoinNothing)));
        }

        // One join for each type, in the order the types first come: the
        // result is a value of several types, a member for each, which is
        // drawn with the materials of its parts. A port which takes them
        // all as one type joins the parts in their order instead, see
        // `Lowerer::unified`.
        let joined: Vec<(String, Arg)> = self
            .joined(slots.clone())
            .map_err(|kind| at(None, kind))?
            .into_iter()
            .map(|arg| (crate::JOINED.to_owned(), arg))
            .collect();
        if joined.len() > 1 {
            self.ordered.insert(id, slots);
        }
        self.visiting.remove(&id);
        self.done.insert(id, joined);
        Ok(())
    }

    /// The first output of the node `inline` makes for `port`, as the port
    /// takes it.
    fn inline(&mut self, inline: &Inline, port: &Port) -> Result<Arg, LowerErrorKind> {
        let node = self
            .context
            .registry
            .get(&inline.node)
            .ok_or_else(|| LowerErrorKind::UnknownNode(inline.node.clone()))?;
        if inline
            .inputs
            .keys()
            .any(|name| !node.inputs.iter().any(|input| input.name == name))
        {
            return Err(LowerErrorKind::UnknownInput);
        }
        let mut inputs = Vec::with_capacity(node.inputs.len());
        for input in node.inputs {
            let words = match inline.inputs.get(input.name) {
                Some(value) => value.words(&input.ty).ok_or(LowerErrorKind::Value {
                    expected: input.ty.name,
                })?,
                None if input.default.is_none() => return Err(LowerErrorKind::NeedsLink),
                None => input.default.words(),
            };
            if input.cardinality == Cardinality::One && words.len() != input.ty.words as usize {
                return Err(LowerErrorKind::NotOne);
            }
            inputs.push(self.builder.constant_words(input.ty, words));
        }
        let made = self
            .builder
            .node(node, &inputs)
            .map_err(LowerErrorKind::Build)?;
        let first = *made
            .first()
            .ok_or_else(|| LowerErrorKind::UnknownNode(inline.node.clone()))?;
        self.realized(Arg::Slot(first, None), port)
    }

    /// `slot` as `port` takes it: a value of a type the port does not take
    /// goes through a conversion into one it does, like instances linked
    /// to a port which takes their shape.
    fn realized(&mut self, arg: Arg, port: &Port) -> Result<Arg, LowerErrorKind> {
        let registry = self.context.registry;
        let Arg::Slot(slot, material) = arg else {
            return Ok(arg);
        };
        let ty = self.builder.slot_type(slot);
        let takes = |ty: &TypeInfo| match port.ty {
            PortType::Exact(expected) => expected == *ty,
            PortType::Trait(tr) => registry.implements(ty, tr),
        };
        if takes(&ty) {
            return Ok(arg);
        }
        match registry.conversion(&ty, takes) {
            // How much there is of something is set by the CPU, which must not
            // wait for the device to know it.
            Some((_, to)) if to == u32::INFO && self.builder.is_measured(slot) => {
                Err(LowerErrorKind::MeasuredCount)
            }
            Some((conversion, _)) => self.converted(conversion, slot, material),
            None => Ok(arg),
        }
    }

    /// `slot` turned into another type by `conversion`, drawn with `material` if it
    /// is still of the same shape.
    fn converted(
        &mut self,
        conversion: &'static GenericNode,
        slot: SlotId,
        material: Option<MaterialId>,
    ) -> Result<Arg, LowerErrorKind> {
        let ty = self.builder.slot_type(slot);
        let made = self
            .builder
            .generic(self.context.registry, conversion, &[slot])
            .map_err(LowerErrorKind::Build)?[0];
        Ok(Arg::Slot(made, self.kept(material, &ty, &made)))
    }

    /// Makes `output` of `node` an output of the program called `name`.
    /// A value of several types is an output of that name for each of its
    /// members, and a graph which uses this one gets them back as one.
    fn output(&mut self, name: &str, node: NodeId, output: &str) -> Result<(), LowerError> {
        for arg in self.output_members(node, output)? {
            match arg {
                Arg::Slot(slot, material) => self.output_slot(name, slot, material),
                Arg::Slices(slot, slices) => self.output_slices(name, slot, slices),
                Arg::Shaded(..) | Arg::Material(_) => {
                    return Err(LowerError {
                        node: Some(node),
                        port: Some(output.into()),
                        kind: LowerErrorKind::NotStored,
                    });
                }
            }
        }
        Ok(())
    }

    /// Makes `slot` an output called `name`, drawn with `material`.
    fn output_slot(&mut self, name: &str, slot: SlotId, material: Option<MaterialId>) {
        match material {
            Some(material) => {
                let material = self.program_material(material);
                self.builder.output_drawn_with(name, slot, material);
            }
            None => self.builder.output(name, slot),
        }
    }

    /// [`Lowerer::members`] of a node which is lowered here first, or the
    /// error if there is no such output.
    fn output_members(&mut self, node: NodeId, output: &str) -> Result<Vec<Arg>, LowerError> {
        self.node(node)?;
        let members = self.members(node, output);
        match members.is_empty() {
            true => Err(LowerError {
                node: Some(node),
                port: None,
                kind: LowerErrorKind::UnknownOutput {
                    node,
                    output: output.into(),
                },
            }),
            false => Ok(members),
        }
    }
}

impl Graph {
    fn lowerer<'a>(&'a self, context: Context<'a>) -> Lowerer<'a> {
        Lowerer {
            graph: self,
            context,
            builder: ProgramBuilder::new(self.name.clone()),
            done: HashMap::new(),
            ordered: HashMap::new(),
            visiting: HashSet::new(),
            params: Vec::new(),
            exprs: Vec::new(),
            material_values: HashMap::new(),
            materials: Vec::new(),
            program_materials: HashMap::new(),
            texts: Vec::new(),
            slices: Vec::new(),
        }
    }

    /// The program which computes the outputs of the graph.
    ///
    /// Only what those outputs depend on is looked at. A node nothing
    /// reads can be broken or unknown without getting in the way.
    pub fn lower(&self, context: Context<'_>) -> Result<Program, LowerError> {
        let mut lowerer = self.lowerer(context);
        lowerer.params()?;
        let mut names = HashSet::new();
        for output in self.outputs() {
            if !names.insert(&output.name) {
                return Err(LowerError {
                    node: Some(output.node),
                    port: None,
                    kind: LowerErrorKind::DuplicateOutput(output.name.clone()),
                });
            }
            lowerer.output(&output.name, output.node, &output.output)?;
        }
        Ok(lowerer.builder.finish())
    }

    /// The program which computes every output of one node, under the
    /// names of its ports. This is what a preview of that node runs.
    pub fn lower_node(&self, context: Context<'_>, node: NodeId) -> Result<Program, LowerError> {
        self.lower_preview(context, node, |_| true)
    }

    /// [`Graph::lower_node`] for a preview which can only show what
    /// `shown` says yes to: an output of another type which a conversion
    /// turns into one it can show is converted.
    pub fn lower_preview(
        &self,
        context: Context<'_>,
        node: NodeId,
        shown: impl Fn(&TypeInfo) -> bool,
    ) -> Result<Program, LowerError> {
        let registry = context.registry;
        let mut lowerer = self.lowerer(context);
        lowerer.params()?;
        // The output node shows every output of the graph.
        let shown_outputs = match self.node(node).map(|node| &node.kind) {
            Some(NodeKind::Output) => {
                let mut outputs = Vec::new();
                for output in self.outputs() {
                    for slot in lowerer.output_members(output.node, &output.output)? {
                        outputs.push((output.name.clone(), slot));
                    }
                }
                outputs
            }
            _ => {
                lowerer.node(node)?;
                lowerer.done[&node].clone()
            }
        };
        for (name, arg) in shown_outputs {
            // A value of several materials shows in slices, as it is.
            if let Arg::Slices(slot, slices) = arg
                && shown(&lowerer.builder.slot_type(slot))
            {
                lowerer.output_slices(&name, slot, slices);
                continue;
            }
            for arg in lowerer.split(vec![arg]) {
                lowerer.preview_output(registry, node, &name, arg, &shown)?;
            }
        }
        Ok(lowerer.builder.finish())
    }
}

impl Lowerer<'_> {
    /// Makes `arg` an output called `name` of a preview of `node`, which
    /// can only show what `shown` says yes to.
    fn preview_output(
        &mut self,
        registry: &NodeRegistry,
        node: NodeId,
        name: &str,
        arg: Arg,
        shown: &impl Fn(&TypeInfo) -> bool,
    ) -> Result<(), LowerError> {
        // Values per pixel and materials show on a surface only.
        let Arg::Slot(slot, material) = arg else {
            return Ok(());
        };
        let ty = self.builder.slot_type(slot);
        let conversion = match shown(&ty) {
            true => None,
            false => registry.conversion(&ty, shown),
        };
        let slot = match conversion {
            Some((conversion, _)) => self
                .builder
                .generic(registry, conversion, &[slot])
                .map_err(|error| LowerError {
                    node: Some(node),
                    port: Some(name.into()),
                    kind: LowerErrorKind::Build(error),
                })?[0],
            None => slot,
        };
        let material = self.kept(material, &ty, &slot);
        self.output_slot(name, slot, material);
        Ok(())
    }
}
