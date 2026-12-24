//! Planning instances, and running what was planned: a frame.

use std::sync::{Arc, atomic::Ordering};

use crate::{
    engine::{
        Engine, Executor, Instance, Step, Work, bounds,
        join::{Join, Slice},
        keys::Keys,
        planner::{Planner, Scope},
    },
    key::{ContentKey, KeyMap},
};

/// The work of one batch, and what comes between it and the next.
type Batch = (Vec<Work>, Vec<Between>);

/// What the engine does itself between two batches of work.
enum Between {
    Join(Join),
    Slice(Slice),
}

/// When a value is there.
#[derive(Clone, Copy)]
enum Made {
    /// Made by the work of a batch, whose nodes are run in order.
    In(usize),
    /// Made between a batch and the next one.
    After(usize),
}

impl Made {
    /// The first batch which can read it.
    fn read_by(self) -> usize {
        match self {
            Self::In(batch) => batch,
            Self::After(batch) => batch + 1,
        }
    }

    /// The first batch a slice of it can be cut after.
    fn cut_after(self) -> usize {
        match self {
            Self::In(batch) | Self::After(batch) => batch,
        }
    }
}

impl<E: Executor> Engine<E> {
    /// Brings every output of every instance into the store.
    ///
    /// All instances are planned first and executed as a single batch, so
    /// a backend sees everything that is new this frame at once. Returns
    /// how many nodes had to run.
    pub fn evaluate<'a>(&mut self, instances: impl IntoIterator<Item = &'a mut Instance>) -> usize {
        self.plan(instances);
        self.flush()
    }

    /// The first half of [`Engine::evaluate`]: finds out what has to run, without
    /// running it. Returns how many nodes that is.
    ///
    /// The keys of all outputs are known afterwards. Planning never needs the
    /// backend, so [`Engine::flush`] can happen later, where the graphics device is
    /// at hand.
    pub fn plan<'a>(&mut self, instances: impl IntoIterator<Item = &'a mut Instance>) -> usize {
        let before = self.work.len();
        self.forget_removed();
        self.plans += 1;
        let now = self.plans;
        // What follows others comes after everything else, so that it sees
        // what it follows as it is now.
        let mut follow = Vec::new();
        for instance in instances {
            if let Some(published) = instance.published.get() {
                published.listed.store(now, Ordering::Relaxed);
            }
            match instance.links.is_empty() {
                true => self.plan_one(instance, now),
                false => follow.push(instance),
            }
        }
        // And each after what it follows, if that is planned here too.
        while !follow.is_empty() {
            let waiting = follow.len();
            let mut index = 0;
            while index < follow.len() {
                let ready = follow[index].links.iter().all(|link| {
                    link.source.listed.load(Ordering::Relaxed) != now
                        || link.source.planned.load(Ordering::Relaxed) == now
                });
                if ready {
                    let instance = follow.swap_remove(index);
                    self.plan_one(instance, now);
                } else {
                    index += 1;
                }
            }
            assert!(follow.len() < waiting, "links never go round in a circle");
        }
        self.work.len() - before
    }

    fn plan_one(&mut self, instance: &mut Instance, now: u64) {
        self.plan_instance(instance);
        if let Some(published) = instance.published.get() {
            published.planned.store(now, Ordering::Relaxed);
        }
    }

    fn plan_instance(&mut self, instance: &mut Instance) {
        self.follow(instance);
        // Nothing changed, and its outputs are held: there is nothing to
        // plan, and nothing to keep from being evicted.
        if instance.held.is_some() && instance.changed.is_empty() {
            return;
        }
        instance.held = None;
        self.derive_keys(instance);
        let planned = self.work.len();
        let wanted = self.ensure_outputs(instance);
        self.settle(instance, planned, wanted);
        self.publish(instance);
    }

    /// The keys of `instance` for the parameters it has now: all of them the
    /// first time, then only what depends on a parameter which changed.
    fn derive_keys(&mut self, instance: &mut Instance) {
        let id = instance.program;
        let statics = &*self.statics.find(&self.programs, id);
        let program = self.programs.get(id);
        match &mut instance.keys {
            None => {
                let keys =
                    Keys::of_instance(statics, &self.programs, program, &instance.param_keys);
                instance.keys = Some(Arc::new(keys));
            }
            // Only copied while an instance which follows it still has them.
            Some(keys) if !instance.changed.is_empty() => Arc::make_mut(keys).update(
                &self.programs,
                program,
                &instance.param_keys,
                &instance.changed,
            ),
            Some(_) => {}
        }
        instance.changed.clear();
        if !statics.pinned && !self.to_pin.contains(&id) {
            self.to_pin.push(id);
        }
    }

    /// Plans what the outputs of `instance` need and the store does not have, and
    /// returns their keys and those of their companions.
    fn ensure_outputs(&mut self, instance: &Instance) -> Vec<ContentKey> {
        let program = self.programs.get(instance.program);
        let statics = self.statics.get(instance.program).unwrap();
        let keys = instance.keys.as_ref().unwrap();
        // Once its boundary is pinned, the constant part is there for sure.
        let constant = statics.pinned.then_some(statics.dynamic.as_slice());
        let scope = Scope {
            program,
            keys,
            caller: None,
            constant,
            links: &instance.links,
        };
        let mut planner = Planner {
            programs: &self.programs,
            store: &mut self.store,
            defaults: true,
            work: &mut self.work,
            scheduled: &mut self.scheduled,
        };
        // Once the boundary is pinned, the constant outputs are there.
        let all: Vec<usize>;
        let outputs = match constant {
            Some(_) => &statics.dynamic_outputs,
            None => {
                all = (0..program.outputs.len()).collect();
                &all
            }
        };
        let mut wanted = Vec::new();
        for output in outputs.iter().map(|index| &program.outputs[*index]) {
            // Its companions are needed by everything which reads it.
            let slot = program.slot(output.slot);
            let companions = slot.prototype.map(|p| [p.elements, p.groups]);
            let companions = companions.into_iter().flatten().chain(slot.total);
            for slot in [output.slot]
                .into_iter()
                .chain(slot.groups)
                .chain(companions)
            {
                planner.ensure(&scope, slot);
                wanted.push(keys.slots[slot.0 as usize]);
            }
        }
        wanted
    }

    /// Holds the outputs of `instance` once all of them are there and its
    /// constant part is pinned: until a parameter changes, planning it is
    /// skipped. `planned` is how much work there was before its outputs.
    fn settle(&mut self, instance: &mut Instance, planned: usize, wanted: Vec<ContentKey>) {
        let pinned = self.statics.get(instance.program).unwrap().pinned;
        let settled = pinned
            && self.work.len() == planned
            && wanted.iter().all(|key| self.store.contains(*key));
        if settled {
            let holder = Arc::new(());
            self.store.hold_all(wanted, &holder);
            instance.held = Some(holder);
        }
    }

    /// The second half of [`Engine::evaluate`]: runs everything which was
    /// planned since the last time. Returns how many nodes ran.
    ///
    /// A call for each element can only be planned once it is known how
    /// many elements there are, so that part of the planning happens here.
    pub fn flush(&mut self) -> usize {
        let steps = std::mem::take(&mut self.work);
        self.scheduled.clear();
        self.overflows.clear();
        let ran = self.run(steps);
        self.executor.submit();
        self.pin_edges();
        ran
    }

    pub(super) fn run(&mut self, steps: Vec<Step>) -> usize {
        let mut ran = 0;
        let mut around = Vec::new();
        for step in steps {
            match step {
                Step::ForEach(expansion) => {
                    // The elements have to be there.
                    ran += self.run_around_joins(std::mem::take(&mut around));
                    ran += self.expand(expansion);
                }
                step => around.push(step),
            }
        }
        ran + self.run_around_joins(around)
    }

    /// Runs work and the joins between it. Returns how many nodes ran.
    ///
    /// Work goes to the backend in batches by how many joins it waits for one after
    /// the other, and every join runs right after the batch which makes the last of
    /// its inputs. That is as many batches as the longest chain of joins, however
    /// many joins there are.
    fn run_around_joins(&mut self, steps: Vec<Step>) -> usize {
        // Values from before are there from the start.
        let mut made: KeyMap<Made> = KeyMap::default();
        let mut batches: Vec<Batch> = Vec::new();
        let batch = |index: Option<usize>, batches: &mut Vec<Batch>| {
            let index = index.unwrap_or(0);
            if batches.len() <= index {
                batches.resize_with(index + 1, Default::default);
            }
            index
        };
        for step in steps {
            match step {
                Step::Work(work) => {
                    let inputs = work.inputs.iter().filter_map(|key| made.get(key));
                    let index = batch(inputs.map(|made| made.read_by()).max(), &mut batches);
                    made.extend(work.outputs.iter().map(|key| (*key, Made::In(index))));
                    batches[index].0.push(work);
                }
                Step::Join(join) => {
                    let inputs = join.inputs.iter().chain(&join.groups);
                    let inputs = inputs.filter_map(|key| made.get(key));
                    // A join of a join waits for a batch as well: both write on the backend.
                    let index = batch(inputs.map(|made| made.read_by()).max(), &mut batches);
                    let outputs = [Some(join.output), join.offsets, join.starts];
                    made.extend(
                        outputs
                            .into_iter()
                            .flatten()
                            .map(|key| (key, Made::After(index))),
                    );
                    batches[index].1.push(Between::Join(join));
                }
                // A slice is only another name for a part of what is there, so it can be
                // cut right after the join which made that.
                Step::Slice(slice) => {
                    let inputs = [slice.value, slice.starts];
                    let inputs = inputs.iter().filter_map(|key| made.get(key));
                    let index = batch(inputs.map(|made| made.cut_after()).max(), &mut batches);
                    made.insert(slice.output, Made::After(index));
                    batches[index].1.push(Between::Slice(slice));
                }
                Step::ForEach(_) => unreachable!("calls for each element are run apart"),
            }
        }
        let mut ran = 0;
        for (work, joins) in batches {
            // Also without any work, as joins of joins have none between them.
            ran += work.len();
            self.executor.execute(&mut self.store, &work);
            bounds::of_work(&mut self.store, &work);
            for between in joins {
                match between {
                    Between::Join(join) => self.join(join),
                    Between::Slice(slice) => self.cut_slice(slice),
                }
            }
        }
        ran
    }

    /// Forgets what was planned and did not run yet. Nothing is lost: it is planned
    /// again when it is needed.
    pub fn discard(&mut self) {
        self.work.clear();
        self.scheduled.clear();
    }

    /// How many nodes are planned and did not run yet.
    pub fn pending(&self) -> usize {
        self.work.len()
    }

    /// Ends the frame: the results not used for longest are dropped until the store
    /// fits into `budget_words`.
    pub fn end_frame(&mut self, budget_words: u64) {
        self.forget_removed();
        self.store.evict(budget_words);
        self.store.end_frame();
    }
}
