//! What of a program depends on none of its parameters: found once, and
//! pinned in the store once it ran, so that it is never planned again.

use std::sync::Arc;

use crate::{
    engine::{Engine, Executor, keys::Keys},
    program::{Program, ProgramId, ProgramSet, SlotId, SlotSource},
    store::ContentKey,
};

/// What of a program does not depend on its parameters, found once for
/// every instance of it and every value they are set to.
///
/// Values a host does not expose are constants of the program, so most of
/// a graph is usually constant. Its keys are derived here once, an edit of
/// a parameter derives again only what depends on that parameter, and the
/// boundary of the constant part, which everything else reads of it, is
/// pinned in the store for as long as the program is there: it is never
/// computed twice, and planning does not even look at it anymore.
pub(super) struct Statics {
    /// Whether each slot depends on a parameter.
    pub(super) dynamic: Vec<bool>,
    /// The key of each slot which does not, unset for the others.
    pub(super) keys: Vec<ContentKey>,
    /// The keys inside the calls which have only constant arguments.
    pub(super) calls: Vec<(u32, Arc<Keys>)>,
    /// The operations which depend on some parameter, in their order.
    pub(super) dynamic_ops: Vec<u32>,
    /// The outputs which depend on some parameter: the only ones planned
    /// once the boundary is pinned.
    pub(super) dynamic_outputs: Vec<usize>,
    /// The constant slots the rest reads, and the constant outputs with
    /// what comes along with them: all of the constant part that is ever
    /// needed once it ran.
    pub(super) constant_boundary: Vec<SlotId>,
    /// Lives as long as the program: what it pins stays for that long.
    alive: Arc<()>,
    /// Whether the boundary is in the store and pinned there.
    pub(super) pinned: bool,
}

impl Statics {
    pub(super) fn new(programs: &ProgramSet, program: &Program) -> Self {
        let mut depends = vec![false; program.ops.len()];
        for param in 0..program.params.len() {
            for op in program.param_ops(param) {
                depends[*op as usize] = true;
            }
        }
        let dynamic_ops: Vec<u32> = (0..program.ops.len() as u32)
            .filter(|op| depends[*op as usize])
            .collect();
        let dynamic: Vec<bool> = program
            .slots
            .iter()
            .map(|slot| match slot.source {
                SlotSource::Param(_) => true,
                SlotSource::Const { .. } => false,
                SlotSource::Op { op, .. } => depends[op as usize],
            })
            .collect();

        // The keys of the constant part, which need no parameter.
        let mut keys = Keys {
            slots: program
                .slots
                .iter()
                .map(|slot| match &slot.source {
                    SlotSource::Const { key, .. } => *key,
                    _ => ContentKey::UNSET,
                })
                .collect(),
            calls: Vec::new(),
        };
        for index in (0..program.ops.len()).filter(|op| !depends[*op]) {
            keys.derive_op(programs, program, index);
        }

        // What of the constant part is read by what is not, and the
        // constant outputs with the values they come along with.
        let mut constant_boundary = Vec::new();
        for op in &dynamic_ops {
            constant_boundary.extend(
                program.ops[*op as usize]
                    .inputs
                    .iter()
                    .filter(|slot| !dynamic[slot.0 as usize]),
            );
        }
        for output in &program.outputs {
            let slot = program.slot(output.slot);
            let companions = slot
                .prototype
                .map(|p| [p.elements, p.groups])
                .into_iter()
                .flatten();
            let companions = [output.slot]
                .into_iter()
                .chain(slot.groups)
                .chain(companions)
                .chain(slot.total);
            constant_boundary.extend(companions.filter(|slot| !dynamic[slot.0 as usize]));
        }
        constant_boundary.sort_unstable_by_key(|slot| slot.0);
        constant_boundary.dedup();

        let dynamic_outputs = (0..program.outputs.len())
            .filter(|index| dynamic[program.outputs[*index].slot.0 as usize])
            .collect();
        Self {
            dynamic,
            keys: keys.slots,
            calls: keys.calls,
            dynamic_ops,
            dynamic_outputs,
            constant_boundary,
            alive: Arc::new(()),
            pinned: false,
        }
    }
}

/// The [`Statics`] of every program which was planned, by its place in the
/// [`ProgramSet`].
#[derive(Default)]
pub(super) struct AllStatics(Vec<Option<(ProgramId, Statics)>>);

impl AllStatics {
    /// Those of program `id`, found the first time they are asked for.
    pub(super) fn find(&mut self, programs: &ProgramSet, id: ProgramId) -> &mut Statics {
        let index = id.index as usize;
        if self.0.len() <= index {
            self.0.resize_with(index + 1, || None);
        }
        let place = &mut self.0[index];
        // Another program can have had the place before.
        if place.as_ref().is_some_and(|(of, _)| *of != id) {
            *place = None;
        }
        let (_, statics) =
            place.get_or_insert_with(|| (id, Statics::new(programs, programs.get(id))));
        statics
    }

    /// Those of program `id`, once they were [found](Self::find).
    pub(super) fn get(&self, id: ProgramId) -> Option<&Statics> {
        self.0
            .get(id.index as usize)?
            .as_ref()
            .filter(|(of, _)| *of == id)
            .map(|(_, statics)| statics)
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &Statics> {
        self.0.iter().flatten().map(|(_, statics)| statics)
    }
}

impl<E: Executor> Engine<E> {
    /// Pins the boundary of the constant part of every program which ran for
    /// the first time, now that it is in the store.
    pub(super) fn pin_edges(&mut self) {
        for id in std::mem::take(&mut self.to_pin) {
            if !self.programs.contains(id) {
                continue;
            }
            let statics = self.statics.find(&self.programs, id);
            let keys: Vec<ContentKey> = statics
                .constant_boundary
                .iter()
                .map(|slot| statics.keys[slot.0 as usize])
                .collect();
            // Only once all of it is there: what was not planned yet is
            // pinned the next time.
            if keys.iter().all(|key| self.store.contains(*key)) {
                self.store.hold_all(keys, &statics.alive);
                statics.pinned = true;
            }
        }
    }

    /// Lets go of the constant part of programs which were removed, so what
    /// they pinned can be evicted.
    pub(super) fn forget_removed(&mut self) {
        for place in &mut self.statics.0 {
            if place
                .as_ref()
                .is_some_and(|(id, _)| !self.programs.contains(*id))
            {
                *place = None;
            }
        }
    }
}
