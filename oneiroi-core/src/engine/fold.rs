//! Folding the constants of a program into its slots, once, for a host
//! which never edits it.

use crate::{
    engine::{
        Engine, Executor,
        keys::Keys,
        planner::{Planner, Scope},
    },
    program::{ProgramId, SlotId, SlotSource},
    store::ContentKey,
};

impl<E: Executor> Engine<E> {
    /// The program `id` with its constants folded: run once, here, and put
    /// into the new program as constants. Only what depends on a parameter is left
    /// to run.
    ///
    /// For a host which loads a graph and never edits it. The folded program has
    /// the same parameters and outputs and gives the same results. Its constants
    /// keep their keys, so they are still shared with other programs.
    pub fn fold(&mut self, id: ProgramId) -> ProgramId {
        let program = self.programs.get(id);
        let constants = &*self.constants.find(&self.programs, id);
        let mut keep = vec![false; program.ops.len()];
        for op in &constants.dynamic_ops {
            keep[*op as usize] = true;
        }
        // What of the constants is still needed, and is not a constant slot
        // already: those values are run for.
        let needed: Vec<SlotId> = program
            .needed(&keep)
            .iter()
            .enumerate()
            .filter(|(index, needed)| {
                **needed
                    && !constants.dynamic[*index]
                    && matches!(program.slots[*index].source, SlotSource::Op { .. })
            })
            .map(|(index, _)| SlotId(index as u32))
            .collect();

        let keys = Keys {
            slots: constants.keys.clone(),
            calls: constants.calls.clone(),
        };
        let scope = Scope {
            program,
            keys: &keys,
            caller: None,
            constant: None,
            links: &[],
        };
        let mut planner = Planner {
            programs: &self.programs,
            store: &mut self.store,
            defaults: true,
            work: &mut self.work,
            scheduled: &mut self.scheduled,
        };
        for slot in &needed {
            planner.ensure(&scope, *slot);
        }
        let values: Vec<(SlotId, ContentKey)> = needed
            .iter()
            .map(|slot| (*slot, keys.slots[slot.0 as usize]))
            .collect();
        self.flush();
        let wanted: Vec<ContentKey> = values.iter().map(|(_, key)| *key).collect();
        self.executor.download(&mut self.store, &wanted);
        let values = values
            .into_iter()
            .map(|(slot, key)| {
                let location = self.store.get(key).expect("the constants ran");
                (slot, (key, self.store.words(location).into()))
            })
            .collect();

        let folded = self.programs.get(id).folded(&keep, &values);
        self.add_program(folded)
    }
}
