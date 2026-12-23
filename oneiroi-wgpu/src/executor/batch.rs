//! Gathering the calls of a node into batches and planning their
//! dispatches.

use std::{cmp::Reverse, ops::Range};

use oneiroi_core::{
    cost::{self, Place},
    engine::{Executor, Work},
    node::{GpuKernel, Inputs, NodeDef},
    shader::{CALL_WINDOW, WORKGROUP_SIZE},
    store::{ContentKey, Handle, Store},
};

use super::{
    GpuExecutor,
    pipelines::{Pass, passes},
    record::Dispatch,
};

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

/// How many workgroups a call takes, and which call of the batch it is.
type Sized = (u32, usize);

/// Splits calls into dispatches, all of whose calls get as many workgroups
/// as its largest takes. One dispatch, unless large calls next to small
/// ones would start too many workgroups for nothing: then they are sorted,
/// largest first, and a dispatch ends where a call takes at most half of
/// what its largest does, if that saves more than `dispatch` workgroups with
/// nothing to do, which take as long as the dispatch costs.
fn split(calls: &mut [Sized], dispatch: u64) -> Vec<Range<usize>> {
    let largest = calls.iter().map(|call| call.0).max().unwrap_or(0);
    let padding: u64 = calls.iter().map(|call| u64::from(largest - call.0)).sum();
    if padding <= dispatch {
        return vec![0..calls.len()];
    }
    calls.sort_by_key(|call| Reverse(call.0));
    let mut dispatches = Vec::new();
    let mut start = 0;
    for at in 1..calls.len() {
        let (first, next) = (calls[start].0, calls[at].0);
        let saved = u64::from(first - next) * (calls.len() - at) as u64;
        if next <= first / 2 && saved > dispatch {
            dispatches.push(start..at);
            start = at;
        }
    }
    dispatches.push(start..calls.len());
    dispatches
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

        let inputs = items.iter().flat_map(|item| item.inputs.iter().copied());
        if self.cpu_may(store, inputs) {
            let work = self.work(store, node, kernel, &passes, items);
            match self.prices.place(&work) {
                Place::Cpu => {
                    for item in items {
                        self.run_on_cpu(store, item);
                    }
                    return;
                }
                Place::Gpu => {}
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

    /// What all calls of `items` have to do together. On the device they are
    /// one dispatch for each pass.
    fn work(
        &self,
        store: &Store,
        node: &'static NodeDef,
        kernel: &GpuKernel,
        passes: &[Pass],
        items: &[&Work],
    ) -> cost::Batch {
        let mut all = cost::Batch {
            dispatches: passes.iter().filter(|pass| pass.words_of.is_none()).count() as u32,
            submitted: self.submits_anyway(),
            ..cost::Batch::default()
        };
        let mut handles = Vec::new();
        for item in items {
            handles.clear();
            handles.extend(item.inputs.iter().filter_map(|key| store.get(*key)));
            let view = Inputs::new(store, node, &handles);
            let mut longest = 0;
            for pass in passes.iter().filter(|pass| !pass.stage) {
                let elements = (pass.len)(&view);
                longest = longest.max(elements);
                all.words_out += (elements * pass.words) as u64;
            }
            all.words_in += handles
                .iter()
                .map(|handle| u64::from(handle.len))
                .sum::<u64>();
            all.add((kernel.work)(&view, longest));
        }
        all
    }

    /// Plans a dispatch per stage and per output for all of `batch`, more
    /// where its calls [differ a lot](split) in size. They are recorded with
    /// the rest of the level.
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
        let mut sized = Vec::with_capacity(batch.len());
        for (index, pass) in passes.iter().enumerate() {
            if pass.words_of.is_some() {
                continue;
            }
            sized.clear();
            sized.extend((0..batch.len()).filter_map(|call| {
                let elements = batch.elements(call)[index];
                let groups = elements.div_ceil(WORKGROUP_SIZE as usize) as u32;
                (groups > 0).then_some((groups, call))
            }));
            if sized.is_empty() {
                continue;
            }
            for dispatch in split(&mut sized, self.prices.workgroups_per_dispatch()) {
                let start = level.calls.len();
                let calls = &sized[dispatch];
                for &(_, call) in calls {
                    let targets = &targets[call * count..][..count];
                    for input in batch.inputs(call) {
                        level.calls.extend([input.page, input.offset, input.len]);
                    }
                    for (stage, handle) in passes.iter().zip(targets).filter(|(pass, _)| pass.stage)
                    {
                        let handle = handle.expect("every stage has a place");
                        debug_assert!(stage.stage);
                        level.calls.extend([handle.page, handle.offset, handle.len]);
                    }
                    let target = targets[index].unwrap();
                    let elements = batch.elements(call)[index] as u32;
                    level.calls.extend([target.page, target.offset, elements]);
                }
                let largest = calls.iter().map(|call| call.0).max().unwrap_or(0);
                level.dispatches.push(Dispatch {
                    step: index.min(stages) as u32,
                    label: node.id,
                    pipeline: pipelines[index]
                        .clone()
                        .expect("passes made on the GPU have a pipeline"),
                    calls: start as u32..level.calls.len() as u32,
                    groups: (largest, calls.len() as u32),
                });
            }
        }
        self.stats.gpu += batch.len();
    }

    fn run_on_cpu(&mut self, store: &mut Store, item: &Work) {
        // A node on the CPU reads all of its inputs.
        self.download(store, &item.inputs);
        let start = self.phases.start();
        self.cpu.execute(store, std::slice::from_ref(item));
        self.phases.since("cpu", start);
        self.stats.cpu += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{Sized, split};

    /// About what a dispatch costs on a desktop.
    const DISPATCH: u64 = 16384;

    /// The workgroups all dispatches start together, after checking that
    /// each call is in one of them, and gets all it takes.
    fn started(calls: &[u32]) -> (usize, u64) {
        let mut sized: Vec<Sized> = calls.iter().copied().zip(0..).collect();
        let dispatches = split(&mut sized, DISPATCH);
        let mut seen = vec![false; calls.len()];
        let mut started = 0;
        for dispatch in &dispatches {
            let part = &sized[dispatch.clone()];
            let largest = part.iter().map(|call| call.0).max().unwrap();
            started += u64::from(largest) * part.len() as u64;
            for &(groups, call) in part {
                assert_eq!(groups, calls[call]);
                assert!(!std::mem::replace(&mut seen[call], true));
            }
        }
        assert!(seen.iter().all(|seen| *seen));
        (dispatches.len(), started)
    }

    #[test]
    fn calls_share_a_dispatch_unless_much_is_started_for_nothing() {
        assert_eq!(started(&[7; 100]), (1, 700));
        // A little padding is cheaper than another dispatch.
        assert_eq!(started(&[1, 40, 1, 1]), (1, 160));
        // One large call among small ones, wherever it is.
        let mut calls = [1; 100];
        calls[50] = 10_000;
        assert_eq!(started(&calls), (2, 10_099));
    }

    #[test]
    fn padding_stays_below_the_work_and_a_few_dispatches() {
        // Every size from large to small, in an order which mixes them.
        let calls: Vec<u32> = (0..1000u32).map(|i| 1 + (i * 37 % 1000) * 16).collect();
        let work: u64 = calls.iter().map(|groups| u64::from(*groups)).sum();
        let (dispatches, started) = started(&calls);
        assert!(dispatches <= 15, "{dispatches}");
        let max_started = 2 * work + dispatches as u64 * DISPATCH;
        assert!(started <= max_started, "{started} for {work}");
        // All in one would be twice as many as any size takes on average.
        assert!(started < 16_000_000 * 3 / 4, "{started}");
    }
}
