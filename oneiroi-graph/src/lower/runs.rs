//! Values of one type joined of parts with different materials: one value,
//! made once, which is drawn as a run of parts for each material. Nodes
//! which keep its elements where they are work on all of it at once; any
//! other node gets the parts, a member for each material, as if they had
//! never been joined.

use std::ops::Range;

use oneiroi_core::{
    material::ShaderOp,
    node::{GenericNode, Groups, NodeDef},
    program::SlotId,
    types::TypeInfo,
};

use super::{Arg, LowerErrorKind, Lowerer, material::MaterialId};

/// An index into [`Lowerer::runs`].
pub(super) type RunsId = usize;

/// What a value of several materials is made of.
pub(super) struct Runs {
    /// The element every part starts at, and then how many there are.
    starts: SlotId,
    /// The parts of every run, which are next to each other and have one
    /// material.
    runs: Vec<(Range<u32>, Option<MaterialId>)>,
    split: Split,
}

/// How the parts of a value of several materials are made on their own.
enum Split {
    /// They are the parts of a join.
    Parts(Vec<SlotId>),
    /// They are output `output` of `node` made of each run of `of`, at
    /// input `at`, with the other inputs as they are in `args`.
    Node {
        node: &'static NodeDef,
        args: Vec<Arg>,
        at: usize,
        output: usize,
        of: RunsId,
    },
}

impl Lowerer<'_> {
    /// Members of one type each, in the order the parts first come: a
    /// join of the parts of a type, which are drawn with the materials
    /// that were set on them, each on its own run.
    pub(super) fn joined(&mut self, parts: Vec<Arg>) -> Result<Vec<Arg>, LowerErrorKind> {
        type Group = (TypeInfo, Vec<(SlotId, Option<MaterialId>)>);
        let mut groups: Vec<Group> = Vec::new();
        for arg in self.split(parts) {
            let Arg::Slot(slot, material) = arg else {
                return Err(LowerErrorKind::NotStored);
            };
            let ty = self.builder.slot_type(slot);
            match groups.iter_mut().find(|(other, _)| *other == ty) {
                Some((_, parts)) => parts.push((slot, material)),
                None => groups.push((ty, vec![(slot, material)])),
            }
        }

        let mut joined = Vec::with_capacity(groups.len());
        for (ty, parts) in groups {
            let material = parts[0].1;
            let slots: Vec<SlotId> = parts.iter().map(|(slot, _)| *slot).collect();
            // Instances are of their shape, which a join cannot put
            // together: each material is a member of its own.
            if parts.iter().all(|(_, other)| *other == material) || ty.prototype.is_some() {
                joined.extend(self.by_material(parts)?);
                continue;
            }
            let (value, starts) = self
                .builder
                .join_starts(&slots)
                .map_err(LowerErrorKind::Build)?;
            let mut runs: Vec<(Range<u32>, Option<MaterialId>)> = Vec::new();
            for (index, (_, material)) in parts.iter().enumerate() {
                let index = index as u32;
                match runs.last_mut() {
                    Some((range, last)) if last == material => range.end = index + 1,
                    _ => runs.push((index..index + 1, *material)),
                }
            }
            self.runs.push(Runs {
                starts,
                runs,
                split: Split::Parts(slots),
            });
            joined.push(Arg::Runs(value, self.runs.len() - 1));
        }
        Ok(joined)
    }

    /// `parts` of one type, a member for each material, each joined in
    /// the order they come.
    fn by_material(
        &mut self,
        parts: Vec<(SlotId, Option<MaterialId>)>,
    ) -> Result<Vec<Arg>, LowerErrorKind> {
        let mut materials: Vec<(Option<MaterialId>, Vec<SlotId>)> = Vec::new();
        for (slot, material) in parts {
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
    /// parts, in their order, each with its material.
    pub(super) fn split(&mut self, args: Vec<Arg>) -> Vec<Arg> {
        let mut split = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                Arg::Runs(_, runs) => split.extend(
                    self.parts(runs)
                        .into_iter()
                        .map(|(slot, material)| Arg::Slot(slot, material)),
                ),
                other => split.push(other),
            }
        }
        split
    }

    /// The parts of `runs` with their materials: those of the join, or of
    /// a node which kept its elements, a part for each run then.
    fn parts(&mut self, runs: RunsId) -> Vec<(SlotId, Option<MaterialId>)> {
        let table = &self.runs[runs];
        match &table.split {
            Split::Parts(parts) => table
                .runs
                .iter()
                .flat_map(|(range, material)| {
                    parts[range.start as usize..range.end as usize]
                        .iter()
                        .map(|part| (*part, *material))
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
                    table.runs.iter().map(|(_, material)| *material).collect();
                let runs = self.run_values(of);
                runs.into_iter()
                    .zip(materials)
                    .map(|(run, material)| {
                        args[at] = Arg::Slot(run, material);
                        let slots: Vec<SlotId> = args
                            .iter()
                            .map(|arg| arg.slot().expect("only stored values are kept"))
                            .collect();
                        let made = self
                            .builder
                            .node(node, &slots)
                            .expect("the node was made of all runs together");
                        (made[output], material)
                    })
                    .collect()
            }
        }
    }

    /// Every run of `runs` as a value of its own, made like `runs` was.
    fn run_values(&mut self, runs: RunsId) -> Vec<SlotId> {
        match &self.runs[runs].split {
            Split::Parts(parts) => {
                let joins: Vec<Vec<SlotId>> = self.runs[runs]
                    .runs
                    .iter()
                    .map(|(range, _)| parts[range.start as usize..range.end as usize].to_vec())
                    .collect();
                joins
                    .into_iter()
                    .map(|parts| match parts.as_slice() {
                        [one] => *one,
                        _ => self
                            .builder
                            .join(&parts)
                            .expect("parts of a join join again"),
                    })
                    .collect()
            }
            Split::Node { .. } => self.parts(runs).into_iter().map(|(slot, _)| slot).collect(),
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
            .instances(generic)
            .iter()
            .any(|node| matches!(registry.shader(node), Some(ShaderOp::Bind)))
    }

    /// `node` made of `args`, of which the one at `at` has several
    /// materials, which `node` keeps the elements of: made once of all of
    /// it, with the runs of the materials where they were.
    pub(super) fn kept_runs(
        &mut self,
        node: &'static NodeDef,
        args: &[Arg],
        at: usize,
        made: &[SlotId],
    ) -> Vec<Arg> {
        let Arg::Runs(_, of) = args[at] else {
            unreachable!("the runs are at `at`");
        };
        made.iter()
            .enumerate()
            .map(|(output, slot)| {
                let port = &node.outputs[output];
                if port.groups != Groups::Like(at) || port.ty != node.inputs[at].ty {
                    return Arg::Slot(*slot, None);
                }
                let table = &self.runs[of];
                let runs = Runs {
                    starts: table.starts,
                    runs: table.runs.clone(),
                    split: Split::Node {
                        node,
                        args: args.to_vec(),
                        at,
                        output,
                        of,
                    },
                };
                self.runs.push(runs);
                Arg::Runs(*slot, self.runs.len() - 1)
            })
            .collect()
    }

    /// Makes `value`, of the materials of `runs`, outputs called `name`:
    /// one for each run, which is a part of `value`, drawn with its
    /// material.
    pub(super) fn output_runs(&mut self, name: &str, value: SlotId, runs: RunsId) {
        let table = &self.runs[runs];
        let (starts, runs) = (table.starts, table.runs.clone());
        for (parts, material) in runs {
            let run = self.builder.run(value, starts, parts);
            self.output_slot(name, run, material);
        }
    }
}
