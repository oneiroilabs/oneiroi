//! Joins of one type whose inputs have different materials: one value,
//! made once, which is drawn as a slice for each material. Nodes
//! which keep its elements where they are work on all of it at once; any
//! other node gets the inputs, a member for each material, as if they had
//! never been joined.

use std::ops::Range;

use oneiroi_core::{
    material::ShaderOp,
    node::{GenericNode, Groups, NodeDef},
    program::SlotId,
    types::TypeInfo,
};

use super::{Arg, LowerErrorKind, Lowerer, material::MaterialId};

/// An index into [`Lowerer::slices`].
pub(super) type SlicesId = usize;

/// What a value of several materials is made of.
pub(super) struct Slices {
    /// The element every input starts at, and then how many there are.
    starts: SlotId,
    /// The inputs of every slice, which are next to each other and have one
    /// material.
    slices: Vec<(Range<u32>, Option<MaterialId>)>,
    split: Split,
}

/// How the inputs of a value of several materials are made on their own.
enum Split {
    /// They are the inputs of a join.
    Inputs(Vec<SlotId>),
    /// They are output `output` of `node` made of each slice of `of`, at
    /// input `at`, with the other inputs as they are in `args`.
    Node {
        node: &'static NodeDef,
        args: Vec<Arg>,
        at: usize,
        output: usize,
        of: SlicesId,
    },
}

impl Lowerer<'_> {
    /// The materials a value of several is drawn with, each once.
    pub(super) fn materials_of(&self, slices: SlicesId) -> Vec<MaterialId> {
        let mut materials: Vec<MaterialId> = Vec::new();
        for material in self.slices[slices].slices.iter().filter_map(|(_, m)| *m) {
            if !materials.contains(&material) {
                materials.push(material);
            }
        }
        materials
    }

    /// Members of one type each, in the order the inputs first come: a
    /// join of the inputs of a type, which are drawn with the materials
    /// that were set on them, each on its own slice.
    pub(super) fn joined(&mut self, inputs: Vec<Arg>) -> Result<Vec<Arg>, LowerErrorKind> {
        type Group = (TypeInfo, Vec<(SlotId, Option<MaterialId>)>);
        let mut groups: Vec<Group> = Vec::new();
        for arg in self.split(inputs) {
            let Arg::Slot(slot, material) = arg else {
                return Err(LowerErrorKind::NotStored);
            };
            let ty = self.builder.slot_type(slot);
            match groups.iter_mut().find(|(other, _)| *other == ty) {
                Some((_, inputs)) => inputs.push((slot, material)),
                None => groups.push((ty, vec![(slot, material)])),
            }
        }

        let mut joined = Vec::with_capacity(groups.len());
        for (ty, inputs) in groups {
            let material = inputs[0].1;
            let slots: Vec<SlotId> = inputs.iter().map(|(slot, _)| *slot).collect();
            // References are of their shape, which a join cannot put together:
            // each input is a member of its own.
            if inputs.iter().all(|(_, other)| *other == material) || ty.prototype.is_some() {
                joined.extend(self.by_material(inputs)?);
                continue;
            }
            let (value, starts) = self
                .builder
                .join_starts(&slots)
                .map_err(LowerErrorKind::Build)?;
            let mut slices: Vec<(Range<u32>, Option<MaterialId>)> = Vec::new();
            for (index, (_, material)) in inputs.iter().enumerate() {
                let index = index as u32;
                match slices.last_mut() {
                    Some((range, last)) if last == material => range.end = index + 1,
                    _ => slices.push((index..index + 1, *material)),
                }
            }
            self.slices.push(Slices {
                starts,
                slices,
                split: Split::Inputs(slots),
            });
            joined.push(Arg::Slices(value, self.slices.len() - 1));
        }
        Ok(joined)
    }

    /// `inputs` of one type, a member for each material, each joined in
    /// the order they come. References are a member each.
    fn by_material(
        &mut self,
        inputs: Vec<(SlotId, Option<MaterialId>)>,
    ) -> Result<Vec<Arg>, LowerErrorKind> {
        let mut materials: Vec<(Option<MaterialId>, Vec<SlotId>)> = Vec::new();
        for (slot, material) in inputs {
            // References stand for a shape of their own each, so they stay side by
            // side: a node after them is made once for each.
            if self.builder.slot_type(slot).prototype.is_some() {
                materials.push((material, vec![slot]));
                continue;
            }
            match materials.iter_mut().find(|(other, _)| *other == material) {
                Some((_, slots)) => slots.push(slot),
                None => materials.push((material, vec![slot])),
            }
        }
        materials
            .into_iter()
            .map(|(material, slots)| {
                let slot = match slots.as_slice() {
                    [one] => *one,
                    _ => self.builder.join(&slots).map_err(LowerErrorKind::Build)?,
                };
                Ok(Arg::Slot(slot, material))
            })
            .collect()
    }

    /// `args` with every value of several materials taken apart into its
    /// inputs, in their order, each with its material.
    pub(super) fn split(&mut self, args: Vec<Arg>) -> Vec<Arg> {
        let mut split = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                Arg::Slices(_, slices) => split.extend(
                    self.inputs(slices)
                        .into_iter()
                        .map(|(slot, material)| Arg::Slot(slot, material)),
                ),
                other => split.push(other),
            }
        }
        split
    }

    /// The inputs of `slices` with their materials: those of the join, or of
    /// a node which kept its elements, one for each slice then.
    fn inputs(&mut self, slices: SlicesId) -> Vec<(SlotId, Option<MaterialId>)> {
        let table = &self.slices[slices];
        match &table.split {
            Split::Inputs(inputs) => table
                .slices
                .iter()
                .flat_map(|(range, material)| {
                    inputs[range.start as usize..range.end as usize]
                        .iter()
                        .map(|input| (*input, *material))
                })
                .collect(),
            Split::Node {
                node,
                args,
                at,
                output,
                of,
            } => {
                let (node, mut args, at, output, of) = (*node, args.clone(), *at, *output, *of);
                let materials: Vec<Option<MaterialId>> =
                    table.slices.iter().map(|(_, material)| *material).collect();
                let slices = self.slice_values(of);
                slices
                    .into_iter()
                    .zip(materials)
                    .map(|(slice, material)| {
                        args[at] = Arg::Slot(slice, material);
                        let slots: Vec<SlotId> = args
                            .iter()
                            .map(|arg| arg.slot().expect("only stored values are kept"))
                            .collect();
                        let made = self
                            .builder
                            .node(node, &slots)
                            .expect("the node was made of all slices together");
                        (made[output], material)
                    })
                    .collect()
            }
        }
    }

    /// Every slice of `slices` as a value of its own, made like `slices` was.
    fn slice_values(&mut self, slices: SlicesId) -> Vec<SlotId> {
        match &self.slices[slices].split {
            Split::Inputs(inputs) => {
                let joins: Vec<Vec<SlotId>> = self.slices[slices]
                    .slices
                    .iter()
                    .map(|(range, _)| inputs[range.start as usize..range.end as usize].to_vec())
                    .collect();
                joins
                    .into_iter()
                    .map(|inputs| match inputs.as_slice() {
                        [one] => *one,
                        _ => self
                            .builder
                            .join(&inputs)
                            .expect("inputs of a join join again"),
                    })
                    .collect()
            }
            Split::Node { .. } => self
                .inputs(slices)
                .into_iter()
                .map(|(slot, _)| slot)
                .collect(),
        }
    }

    /// Whether `node` keeps the elements of what it gets at input `input`
    /// where they are, in an output of the same type: one which is grouped
    /// like it.
    pub(super) fn keeps_elements(node: &NodeDef, input: usize) -> bool {
        let ty = node.inputs[input].ty;
        node.outputs
            .iter()
            .any(|output| output.groups == Groups::Like(input) && output.ty == ty)
    }

    /// Whether `generic` is Set Material, which binds a material to its
    /// first input.
    pub(super) fn binds(&self, generic: &GenericNode) -> bool {
        let registry = self.context.registry;
        registry
            .variants(generic)
            .iter()
            .any(|node| matches!(registry.shader(node), Some(ShaderOp::Bind)))
    }

    /// `node` made of `args`, of which the one at `at` has several
    /// materials, which `node` keeps the elements of: made once of all of
    /// it, with the slices of the materials where they were.
    pub(super) fn kept_slices(
        &mut self,
        node: &'static NodeDef,
        args: &[Arg],
        at: usize,
        made: &[SlotId],
    ) -> Vec<Arg> {
        let Arg::Slices(_, of) = args[at] else {
            unreachable!("the slices are at `at`");
        };
        made.iter()
            .enumerate()
            .map(|(output, slot)| {
                let port = &node.outputs[output];
                if port.groups != Groups::Like(at) || port.ty != node.inputs[at].ty {
                    return Arg::Slot(*slot, None);
                }
                let table = &self.slices[of];
                let slices = Slices {
                    starts: table.starts,
                    slices: table.slices.clone(),
                    split: Split::Node {
                        node,
                        args: args.to_vec(),
                        at,
                        output,
                        of,
                    },
                };
                self.slices.push(slices);
                Arg::Slices(*slot, self.slices.len() - 1)
            })
            .collect()
    }

    /// Makes `value`, of the materials of `slices`, outputs called `name`:
    /// one for each slice of `value`, drawn with its
    /// material.
    pub(super) fn output_slices(&mut self, name: &str, value: SlotId, slices: SlicesId) {
        let table = &self.slices[slices];
        let (starts, slices) = (table.starts, table.slices.clone());
        for (inputs, material) in slices {
            let slice = self.builder.slice(value, starts, inputs);
            self.output_slot(name, slice, material);
        }
    }
}
