//! The static, compiled form of a graph.
//!
//! A [`Program`] is built once per graph definition and shared by all of
//! its instances. A graph inside a graph is never copied into its parent:
//! the parent holds a call to the other program, so every definition
//! exists exactly once in a [`ProgramSet`].

mod builder;
mod fold;
mod set;
#[cfg(test)]
mod tests;

pub use builder::{BuildError, ProgramBuilder};
pub use set::ProgramSet;

use std::hash::Hash;

use crate::{
    material::MaterialDecl,
    node::{Cardinality, Items, NodeDef},
    store::ContentKey,
    types::TypeInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotId(pub(crate) u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProgramId {
    /// Its place in the [`ProgramSet`], which another program can take once
    /// it is removed.
    pub(crate) index: u32,
    /// How many programs had the place before.
    generation: u32,
}

/// Where the value of a slot comes from.
#[derive(Debug)]
pub enum SlotSource {
    /// Supplied from outside: by an instance, or by the calling program.
    Param(u32),
    /// Baked into the program.
    Const { words: Box<[u32]>, key: ContentKey },
    /// The `output`-th result of the `op`-th operation.
    Op { op: u32, output: u32 },
}

#[derive(Debug)]
pub struct SlotDecl {
    pub ty: TypeInfo,
    pub source: SlotSource,
    pub cardinality: Cardinality,
    /// The offsets of its groups, a `u32` slot, if it is grouped.
    pub groups: Option<SlotId>,
    /// For instances: the shape they refer to.
    pub prototype: Option<Prototype>,
    /// For instances: how many elements all of their copies have together,
    /// a single `u32`.
    pub total: Option<SlotId>,
}

/// The shape instances refer to: a value of the type of their prototype
/// and its offsets. These are the slots of the value itself, nothing is
/// copied for the instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Prototype {
    pub elements: SlotId,
    pub groups: SlotId,
}

#[derive(Debug)]
pub struct ParamDecl {
    pub name: String,
    pub slot: SlotId,
    pub default: Box<[u32]>,
    /// Holds the offsets of another parameter. Nobody sets it by name:
    /// it comes along with what is passed for that one.
    pub hidden: bool,
}

#[derive(Debug)]
pub struct OutputDecl {
    pub name: String,
    pub slot: SlotId,
    /// The material it is drawn with, an index into
    /// [`Program::materials`], if one was set on it.
    pub material: Option<u32>,
    /// Holds a constant of a material. Nobody reads it by name: it comes
    /// along with the outputs drawn with that material.
    pub hidden: bool,
}

/// The name of the hidden parameter which holds the groups of `param`.
pub fn groups_param(param: &str) -> String {
    format!("{param}#groups")
}

/// The name of the hidden parameter which holds the shape of `param`, a
/// parameter of instances. Its offsets are in [`groups_param`] of it.
pub fn prototype_param(param: &str) -> String {
    format!("{param}#prototype")
}

/// The name of the hidden parameter which holds the total of `param`, a
/// parameter of instances.
pub fn total_param(param: &str) -> String {
    format!("{param}#total")
}

#[derive(Debug, Clone, Copy)]
pub enum OpKind {
    Node(&'static NodeDef),
    /// Runs another program. `inputs` are its parameters, in order.
    Call(ProgramId),
    /// Runs another program once for every element of its parameter
    /// `element`, with that element alone as the value of it, or once for
    /// every group if what is passed for it is grouped. Every output is
    /// what all of the runs gave, one group per run. At most `max` runs are
    /// made, the rest is left out and reported.
    ///
    /// Its inputs are those of a call, and then the offsets of what the
    /// elements are taken of. Its outputs are those of a call, and then
    /// the offsets of every one of them.
    ForEach {
        callee: ProgramId,
        element: u32,
        max: u32,
    },
    /// Puts values of one type one after the other, as one value: every
    /// element of the first input, then every element of the second and
    /// so on. Nothing after it can tell that it was several.
    ///
    /// Its inputs are the parts, and then, if it is `grouped`, the offsets
    /// of every part. Its output is the parts together, and then, if it is
    /// `grouped`, its offsets: each part brings its groups along, and a
    /// part without groups is one group. With `starts`, a last output says
    /// at which element every part starts, and then how many there are in
    /// all: what the CPU knows of their lengths, never read back.
    Join {
        grouped: bool,
        starts: bool,
    },
    /// The elements of parts `first` up to `end` of its first input, where
    /// its second input says they start: the starts of a [`OpKind::Join`]
    /// of the parts which made the value, or of anything which keeps the
    /// elements of it where they are. Nothing is copied: the run is a part
    /// of the value, and only the CPU knows where it starts. Its output is
    /// a plain list of elements, without groups.
    Run {
        first: u32,
        end: u32,
    },
}

#[derive(Debug)]
pub struct Op {
    pub kind: OpKind,
    pub inputs: Box<[SlotId]>,
    pub outputs: Box<[SlotId]>,
}

#[derive(Debug)]
pub struct Program {
    pub name: String,
    /// Identifies the structure of the program, not its parameter values.
    pub hash: u64,
    pub slots: Box<[SlotDecl]>,
    pub params: Box<[ParamDecl]>,
    /// In dependency order: an operation only reads earlier slots.
    pub ops: Box<[Op]>,
    pub outputs: Box<[OutputDecl]>,
    /// The materials outputs are drawn with.
    pub materials: Box<[MaterialDecl]>,
    /// See [`Program::call_output_slot`].
    call_outputs: Box<[SlotId]>,
    /// For each parameter, the operations which depend on it, in order.
    param_ops: Box<[Box<[u32]>]>,
}

impl Program {
    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|param| param.name == name)
    }

    pub fn output_index(&self, name: &str) -> Option<usize> {
        self.outputs.iter().position(|output| output.name == name)
    }

    pub fn slot(&self, slot: SlotId) -> &SlotDecl {
        &self.slots[slot.0 as usize]
    }

    /// How many things `slot` holds, see [`Cardinality::items`].
    pub fn items(&self, slot: SlotId) -> Items {
        let slot = self.slot(slot);
        slot.cardinality.items(&slot.ty)
    }

    /// The outputs somebody reads, without the hidden ones.
    pub fn visible_outputs(&self) -> impl Iterator<Item = &OutputDecl> {
        self.outputs.iter().filter(|output| !output.hidden)
    }

    /// The material output `index` is drawn with, if one was set on it.
    pub fn material(&self, output: usize) -> Option<&MaterialDecl> {
        self.outputs[output]
            .material
            .map(|material| &self.materials[material as usize])
    }

    /// The parameters somebody sets, without the hidden ones.
    pub fn visible_params(&self) -> impl Iterator<Item = &ParamDecl> {
        self.params.iter().filter(|param| !param.hidden)
    }

    /// The slot of the callee which output `index` of a call to it is: one
    /// of its outputs, behind those the offsets of a grouped one, and then
    /// the shape and its offsets of one which is instances.
    pub fn call_output_slot(&self, index: usize) -> SlotId {
        self.call_outputs[index]
    }

    /// The operations which depend on parameter `param`, in order.
    pub(crate) fn param_ops(&self, param: usize) -> &[u32] {
        &self.param_ops[param]
    }

    /// Fills in what is found once from the rest of the program.
    fn indexed(mut self) -> Self {
        self.call_outputs = self.find_call_outputs();
        self.param_ops = self.find_param_ops();
        self
    }

    fn find_param_ops(&self) -> Box<[Box<[u32]>]> {
        // The parameters each slot depends on, a bit for each.
        let words = self.params.len().div_ceil(64).max(1);
        let mut depends = vec![0u64; self.slots.len() * words];
        for (index, param) in self.params.iter().enumerate() {
            depends[param.slot.0 as usize * words + index / 64] |= 1 << (index % 64);
        }
        let mut param_ops = vec![Vec::new(); self.params.len()];
        let mut mask = vec![0u64; words];
        for (index, op) in self.ops.iter().enumerate() {
            mask.fill(0);
            for input in &op.inputs {
                let from = &depends[input.0 as usize * words..][..words];
                for (word, from) in mask.iter_mut().zip(from) {
                    *word |= from;
                }
            }
            for output in &op.outputs {
                depends[output.0 as usize * words..][..words].copy_from_slice(&mask);
            }
            for (param, ops) in param_ops.iter_mut().enumerate() {
                if mask[param / 64] & (1 << (param % 64)) != 0 {
                    ops.push(index as u32);
                }
            }
        }
        param_ops.into_iter().map(Vec::into_boxed_slice).collect()
    }

    fn find_call_outputs(&self) -> Box<[SlotId]> {
        let slots = self.outputs.iter().map(|output| self.slot(output.slot));
        self.outputs
            .iter()
            .map(|output| output.slot)
            .chain(slots.clone().filter_map(|slot| slot.groups))
            .chain(slots.flat_map(|slot| {
                let along = slot.prototype.zip(slot.total);
                along
                    .map(|(p, total)| [p.elements, p.groups, total])
                    .into_iter()
                    .flatten()
            }))
            .collect()
    }

    /// The parameter `slot` holds.
    fn param_of(&self, slot: SlotId) -> Option<usize> {
        match self.slot(slot).source {
            SlotSource::Param(index) => Some(index as usize),
            SlotSource::Const { .. } | SlotSource::Op { .. } => None,
        }
    }

    fn param_slot(&self, param: usize) -> &SlotDecl {
        self.slot(self.params[param].slot)
    }

    /// The hidden parameters which hold the shape of `param` and its
    /// offsets, if it is a parameter of instances.
    pub fn prototype_of_param(&self, param: usize) -> Option<(usize, usize)> {
        let prototype = self.param_slot(param).prototype?;
        Some((
            self.param_of(prototype.elements)?,
            self.param_of(prototype.groups)?,
        ))
    }

    /// The hidden parameter which holds the total of `param`, if it is a
    /// parameter of instances.
    pub fn total_of_param(&self, param: usize) -> Option<usize> {
        self.param_of(self.param_slot(param).total?)
    }

    /// The hidden parameter which holds the groups of `param`, if any.
    pub fn groups_of_param(&self, param: usize) -> Option<usize> {
        self.param_of(self.param_slot(param).groups?)
    }
}
