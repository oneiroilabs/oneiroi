//! What every output of a graph carries, for an editor to show.

use std::collections::HashMap;

use oneiroi_core::{
    node::{Cardinality, Items},
    types::TypeInfo,
};

use super::{Arg, Context, Lowerer};
use crate::{Graph, NodeId};

/// A part of what an output of a node carries: all of it, unless it is a
/// value of several types or materials.
#[derive(Debug, Clone, PartialEq)]
pub struct Carried {
    pub ty: TypeInfo,
    pub cardinality: Cardinality,
    /// The materials it is drawn with, by numbers which are the same for the same
    /// material within the graph. None if none was set.
    pub materials: Vec<usize>,
}

impl Carried {
    pub fn items(&self) -> Items {
        self.cardinality.items(&self.ty)
    }
}

impl Graph {
    /// What the outputs of every node carry, by the node and the name of the
    /// output. A Transform says that it takes any shape, and here that it is
    /// a curve which it moves. Nodes which do not lower are left out, so this
    /// also works while a graph is being built.
    pub fn carried(&self, context: Context<'_>) -> HashMap<NodeId, Vec<(String, Vec<Carried>)>> {
        let mut lowerer = self.lowerer(context);
        // Parameters which can not be made are missed by what takes them.
        let _ = lowerer.params();
        let mut carried = HashMap::new();
        for (id, _) in self.nodes() {
            if lowerer.node(id).is_err() {
                continue;
            }
            let mut outputs: Vec<(String, Vec<Carried>)> = Vec::new();
            for (name, arg) in &lowerer.done[&id] {
                let part = lowerer.carried(*arg);
                match outputs.iter_mut().find(|(other, _)| other == name) {
                    Some((_, parts)) => parts.push(part),
                    None => outputs.push((name.clone(), vec![part])),
                }
            }
            carried.insert(id, outputs);
        }
        carried
    }
}

impl Lowerer<'_> {
    fn carried(&self, arg: Arg) -> Carried {
        let ty = self.arg_type(arg);
        match arg {
            Arg::Slot(slot, material) => Carried {
                ty,
                cardinality: self.builder.slot(slot).cardinality,
                materials: material.into_iter().collect(),
            },
            Arg::Slices(slot, slices) => Carried {
                ty,
                cardinality: self.builder.slot(slot).cardinality,
                materials: self.materials_of(slices),
            },
            Arg::Shaded(..) | Arg::Material(_) => Carried {
                ty,
                cardinality: Cardinality::One,
                materials: Vec::new(),
            },
        }
    }
}
