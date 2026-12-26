//! How nodes and their pins are shown.

use oneiroi_core::{
    material::Shaded,
    node::{Cardinality, PortType},
    types::{Trait, TypeInfo},
};
use oneiroi_graph::Carried;
use oneiroi_nodes::meta::{Quantity, label_of};

/// What a pin carries, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinType {
    Exact(TypeInfo),
    Trait(Trait),
    /// The node is not registered, so nothing is known about its pins.
    Unknown,
}

impl PinType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Exact(ty) => ty.name,
            Self::Trait(tr) => tr.name,
            Self::Unknown => "?",
        }
    }
}

impl From<PortType> for PinType {
    fn from(ty: PortType) -> Self {
        match ty {
            PortType::Exact(ty) => Self::Exact(ty),
            PortType::Trait(tr) => Self::Trait(tr),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortView {
    pub name: String,
    /// What it is called where it is shown.
    pub label: String,
    /// How the node uses it, as markdown.
    pub doc: String,
    pub ty: PinType,
    /// How many elements it carries.
    pub cardinality: Cardinality,
    /// The value of an input nothing is set on.
    pub default: Vec<u32>,
    /// Whether an input has to be linked, see `PortDefault::NONE`. One
    /// which is not, and has no default, gets nothing.
    pub required: bool,
    /// The names of what an input of a single `u32` can say, if it is one
    /// to pick from.
    pub choices: Vec<String>,
    /// The type of the default of an input which takes a trait, like a
    /// number which can be one per pixel too: what is typed in is one.
    pub default_ty: Option<TypeInfo>,
    /// What the numbers of an input are.
    pub quantity: Quantity,
    /// The heading an input is under, empty for none.
    pub section: &'static str,
    /// What an output carries in this graph, as far as it runs, and an output of
    /// the graph gets: a part for each type and material.
    pub parts: Vec<Carried>,
}

impl PortView {
    /// A pin without text which nothing is typed into.
    pub fn new(name: impl Into<String>, ty: PinType, cardinality: Cardinality) -> Self {
        Self {
            name: name.into(),
            label: String::new(),
            doc: String::new(),
            ty,
            cardinality,
            default: Vec::new(),
            required: false,
            choices: Vec::new(),
            default_ty: None,
            quantity: Quantity::Number,
            section: "",
            parts: Vec::new(),
        }
    }

    /// Whether an input is neither required nor has a default: the node works
    /// without it.
    pub fn optional(&self) -> bool {
        !self.required && self.default.is_empty()
    }

    /// What an [optional](Self::optional) input reads while nothing is linked
    /// to it, if not nothing: where on an image to read is the Surface UV then.
    pub fn unlinked(&self) -> Option<&'static str> {
        (self.optional() && self.typed() == Some(Shaded::VEC3_INFO)).then_some("Surface UV")
    }

    /// The type of what can be typed in: of the port, or of its default.
    pub fn typed(&self) -> Option<TypeInfo> {
        match self.ty {
            PinType::Exact(ty) => Some(ty),
            PinType::Trait(_) | PinType::Unknown => self.default_ty,
        }
    }
}

/// What a parameter or an output of a graph is named after a port which is
/// called `label`: the port, unless its name says something else than what people
/// see of it, like the `segments` of a curve.
pub(crate) fn name_after(port: &str, label: &str) -> String {
    match label_of(port) == label {
        true => port.into(),
        false => label.to_lowercase(),
    }
}

/// The pins of `outputs`. A value of several parts, like a tree of wood and
/// leaves, comes as an output of the same name for each, and is one pin: of
/// their type if they share one, else of any.
pub(crate) fn one_for_each_name(outputs: impl Iterator<Item = PortView>) -> Vec<PortView> {
    let mut pins: Vec<PortView> = Vec::new();
    for output in outputs {
        match pins.iter_mut().find(|pin| pin.name == output.name) {
            Some(pin) => {
                if pin.ty != output.ty {
                    pin.ty = PinType::Unknown;
                }
                pin.cardinality = match output.ty {
                    PinType::Exact(ty) if ty.composite => Cardinality::Grouped,
                    _ => Cardinality::Many,
                };
            }
            None => pins.push(output),
        }
    }
    pins
}

/// The pin of an input or output node which makes a new parameter or
/// output of what is linked to it.
pub const NEW_PORT: &str = "+";

/// A port called like `name`, with a number behind it if `taken` says that
/// one is taken already.
pub(crate) fn unique(name: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|number| match number {
            1 => name.to_string(),
            _ => format!("{name} {number}"),
        })
        .find(|name| !taken(name))
        .unwrap()
}

pub(crate) fn new_port() -> PortView {
    PortView::new(NEW_PORT, PinType::Unknown, Cardinality::Many)
}

/// Which side of a node a port is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Input,
    Output,
}

/// A node as it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    pub title: String,
    /// What the node does, as markdown.
    pub doc: String,
    pub inputs: Vec<PortView>,
    pub outputs: Vec<PortView>,
    /// Whether the registry knows the node.
    pub known: bool,
}
