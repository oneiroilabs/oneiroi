//! Gathering the calls of a node into batches and planning their
//! dispatches.

use oneiroi_core::{
    engine::{Executor, Work},
    node::{Inputs, NodeDef},
    shader::{CALL_WINDOW, WORKGROUP_SIZE},
    store::{ContentKey, Handle, Store},
};

use super::{GpuExecutor, pipelines::passes, record::Dispatch};

/// Calls of one node to run on the GPU together, with what is known before
/// they do. Kept flat, so that a call costs no allocation of its own.
struct Batch<'a> {
    items: Vec<&'a Work>,
    /// The inputs of every call and the offsets of the grouped ones, one
    /// call after the other.
    inputs: Vec<Handle>,
    /// Where the inputs of each call start in `inputs`, and where the last
    /// ends.
    starts: Vec<usize>,
    /// How many elements each pass makes, `passes` for each call.
    elements: Vec<usize>,
    passes: usize,
}

impl<'a> Batch<'a> {
    fn new(passes: usize) -> Self {
        Self {
            items: Vec::new(),
            inputs: Vec::new(),
            starts: vec![0],
            elements: Vec::new(),
            passes,
        }
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn inputs(&self, call: usize) -> &[Handle] {
        &self.inputs[self.starts[call]..self.starts[call + 1]]
    }

    fn elements(&self, call: usize) -> &[usize] {
        &self.elements[call * self.passes..][..self.passes]
    }

    /// Takes back the inputs and the elements of a call which was looked
    /// at, and does not go into the batch.
    fn drop_last_inputs(&mut self) {
        let start = *self.starts.last().unwrap();
        self.inputs.truncate(start);
        self.elements.truncate(self.items.len() * self.passes);
    }

    fn clear(&mut self) {
        self.items.clear();
        self.inputs.clear();
        self.starts.truncate(1);
        self.elements.clear();
    }
}

impl GpuExecutor {
    /// Runs every call of one node which is in `items`. The ones the device
    /// can not take are left to the CPU.
    pub(super) fn run_node(&mut self, store: &mut Store, node: &'static NodeDef, items: &[&Work]) {
        let Some(pipeline) = self.pipeline(node) else {
            for item in items {
                self.run_on_cpu(store, item);
            }
            return;
        };
        let (kernel, call_words) = (pipeline.kernel, pipeline.call_words);
        let passes = passes(node, kernel);
        let limits = &self.limits;
        let max_bytes = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let max_groups = limits.max_compute_workgroups_per_dimension as usize;
        let max_rows = (CALL_WINDOW as usize / call_words).min(max_groups);

        // What the lengths depend on, for all calls at once.
        if !kernel.reads.is_empty() {
            let reads: Vec<ContentKey> = items
                .iter()
                .flat_map(|item| kernel.reads.iter().map(|index| item.inputs[*index]))
                .collect();
            self.download(store, &reads);
        }

        // All calls together, which on the device would be one dispatch
        // a pass.
        let inputs = items.iter().flat_map(|item| item.inputs.iter().copied());
        if self.cpu_has(store, inputs) {
            let mut words = 0;
            let mut handles = Vec::new();
            for item in items {
                handles.clear();
                handles.extend(item.inputs.iter().filter_map(|key| store.get(*key)));
                let view = Inputs::new(store, node, &handles);
                words += passes
                    .iter()
                    .filter(|pass| !pass.stage)
                    .map(|pass| (pass.len)(&view) * pass.words)
                    .sum::<usize>();
            }
            if words <= self.small_on_cpu {
                for item in items {
                    self.run_on_cpu(store, item);
                }
                return;
            }
        }

        let mut batch = Batch::new(passes.len());
        for item in items {
            let start = batch.inputs.len();
            batch.inputs.extend(item.inputs.iter().map(|key| {
                store
                    .get(*key)
                    .expect("planned inputs are stored before they are read")
            }));
            let view = Inputs::new(store, node, &batch.inputs[start..]);
            if kernel.accepts.is_some_and(|accepts| !accepts(&view)) {
                batch.drop_last_inputs();
                self.run_on_cpu(store, item);
                continue;
            }
            let first = batch.elements.len();
            batch
                .elements
                .extend(passes.iter().map(|pass| (pass.len)(&view)));
            let fits = batch.elements[first..]
                .iter()
                .zip(&passes)
                .all(|(elements, pass)| {
                    (*elements * pass.words) as u64 * 4 <= max_bytes
                        && elements.div_ceil(WORKGROUP_SIZE as usize) <= max_groups
                })
                && batch.inputs[start..]
                    .iter()
                    .all(|handle| self.reachable(handle));
            if !fits {
                batch.drop_last_inputs();
                self.run_on_cpu(store, item);
                continue;
            }
            if batch.len() == max_rows {
                // This call goes first into the next batch.
                let inputs = batch.inputs.split_off(start);
                let elements = batch.elements.split_off(first);
                self.dispatch(store, node, &batch);
                batch.clear();
                batch.inputs = inputs;
                batch.elements = elements;
            }
            batch.items.push(item);
            batch.starts.push(batch.inputs.len());
        }
        self.dispatch(store, node, &batch);
    }

    /// Plans a dispatch per stage and per output for all of `batch`, which
    /// are recorded with the rest of the level.
    fn dispatch(&mut self, store: &mut Store, node: &'static NodeDef, batch: &Batch<'_>) {
        if batch.len() == 0 {
            return;
        }
        let kernel = self.pipelines[node.id].as_ref().unwrap().kernel;
        let passes = passes(node, kernel);
        let count = passes.len();

        // Make room for what the passes make, all at once, or write what
        // the CPU knows already, then bring the device up to date with what
        // the CPU wrote and the new pages. A stage is kept in the store
        // under a key of its own, for every pass after it to read.
        let mut targets: Vec<Option<Handle>> = Vec::with_capacity(batch.len() * count);
        let mut wanted: Vec<(ContentKey, u32)> = Vec::with_capacity(batch.len() * count);
        let mut at: Vec<usize> = Vec::with_capacity(batch.len() * count);
        for call in 0..batch.len() {
            let item = batch.items[call];
            let elements = batch.elements(call);
            let mut output = 0;
            for (index, pass) in passes.iter().enumerate() {
                let key = match pass.stage {
                    true => ContentKey::derive("stage", index as u32, &[item.outputs[0]]),
                    false => {
                        output += 1;
                        item.outputs[output - 1]
                    }
                };
                match pass.words_of {
                    Some(make) => {
                        let values = make(&Inputs::new(store, node, batch.inputs(call)));
                        let handle = store.insert(key, &values);
                        targets.push(pass.stage.then_some(handle));
                    }
                    None => {
                        at.push(targets.len());
                        targets.push(None);
                        wanted.push((key, (elements[index] * pass.words) as u32));
                    }
                }
            }
        }
        let mut handles = Vec::with_capacity(wanted.len());
        store.reserve_many(&wanted, &mut handles);
        for (at, handle) in at.into_iter().zip(handles) {
            targets[at] = Some(handle);
        }
        self.upload(store);
        let reachable = targets
            .iter()
            .flatten()
            .all(|target| self.reachable(target));
        if !reachable {
            for item in &batch.items {
                self.run_on_cpu(store, item);
            }
            return;
        }

        let stages = passes.iter().filter(|pass| pass.stage).count();
        let pipelines = &self.pipelines[node.id].as_ref().unwrap().pipelines;
        let level = &mut self.level;
        for (index, pass) in passes.iter().enumerate() {
            if pass.words_of.is_some() {
                continue;
            }
            let start = level.calls.len();
            let mut most = 0;
            for call in 0..batch.len() {
                let targets = &targets[call * count..][..count];
                for input in batch.inputs(call) {
                    level.calls.extend([input.page, input.offset, input.len]);
                }
                for (stage, handle) in passes.iter().zip(targets).filter(|(pass, _)| pass.stage) {
                    let handle = handle.expect("every stage has a place");
                    debug_assert!(stage.stage);
                    level.calls.extend([handle.page, handle.offset, handle.len]);
                }
                let target = targets[index].unwrap();
                let elements = batch.elements(call)[index];
                most = most.max(elements);
                level
                    .calls
                    .extend([target.page, target.offset, elements as u32]);
            }
            if most == 0 {
                level.calls.truncate(start);
                continue;
            }
            level.dispatches.push(Dispatch {
                step: index.min(stages) as u32,
                label: node.id,
                pipeline: pipelines[index]
                    .clone()
                    .expect("passes made on the GPU have a pipeline"),
                calls: start as u32..level.calls.len() as u32,
                groups: (
                    most.div_ceil(WORKGROUP_SIZE as usize) as u32,
                    batch.len() as u32,
                ),
            });
        }
        self.stats.gpu += batch.len();
    }

    fn run_on_cpu(&mut self, store: &mut Store, item: &Work) {
        // A node on the CPU reads all of its inputs.
        self.download(store, &item.inputs);
        let start = std::time::Instant::now();
        self.cpu.execute(store, std::slice::from_ref(item));
        self.phases.since("cpu", start);
        self.stats.cpu += 1;
    }
}
