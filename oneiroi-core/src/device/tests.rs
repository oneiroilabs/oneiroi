//! A whole backend, as small as it gets: its kernels are functions here.
//! What runs at the same time on a device reads only what was there before,
//! so whatever is planned too early makes wrong values.

use super::*;
use crate::{
    compute::WORKGROUP_SIZE,
    cost,
    engine::{Engine, Executor, GatherRange},
    node::{DeviceCaps, GpuOutput, GpuStage, PortDecl},
    program::ProgramBuilder,
    types::DataType,
};

const NUMBER: PortDecl = PortDecl::new::<u32>("numbers");

/// Adds one to every number.
static NEXT: NodeDef = NodeDef {
    id: "test.next",
    version: 0,
    inputs: &[NUMBER],
    outputs: &[NUMBER],
    cpu: |_, _| panic!("the device can run it"),
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: "",
        outputs: &[GpuOutput {
            entry: "",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[],
        work: cost::write,
        stages: &[],
    }],
};

/// Adds one in a stage and doubles that.
static STAGED: NodeDef = NodeDef {
    id: "test.staged",
    bounds: None,
    gpu: &[GpuKernel {
        stages: &[GpuStage {
            name: "next",
            ty: u32::INFO,
            entry: "",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        ..NEXT.gpu[0]
    }],
    ..NEXT
};

/// Adds one too, but has no kernel.
static ONLY_CPU: NodeDef = NodeDef {
    id: "test.only_cpu",
    cpu: |inputs, outputs| {
        let numbers = inputs.get::<u32>(0);
        let next = outputs.alloc::<u32>(0, numbers.len());
        for (next, number) in next.iter_mut().zip(numbers) {
            *next = number + 1;
        }
    },
    bounds: None,
    gpu: &[],
    ..NEXT
};

#[derive(Default)]
struct Tiny {
    plan: Plan,
    pages: Vec<Vec<u32>>,
    /// How many dispatches each round had.
    rounds: Vec<usize>,
    brought_back: usize,
    /// How many times it was waited for.
    waits: usize,
    most_groups: u32,
}

impl Device for Tiny {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn plan_mut(&mut self) -> &mut Plan {
        &mut self.plan
    }

    fn limits(&self) -> Limits {
        Limits {
            value_bytes: u64::MAX,
            groups: self.most_groups,
        }
    }

    fn ready(&mut self, node: &'static NodeDef) -> Option<Ready> {
        node.gpu.first().map(|kernel| Ready {
            kernel,
            call_words: 3 * (2 + kernel.stages.len()),
        })
    }

    fn reachable(&self, _: &Location) -> bool {
        true
    }

    fn records(&self) -> bool {
        false
    }

    fn upload(&mut self, store: &mut Store) {
        for page in store.pages().skip(self.pages.len()) {
            self.pages.push(vec![0; page.len()]);
        }
        for (page, range) in store.take_dirty() {
            let page = page as usize;
            let words = store.pages().nth(page).unwrap();
            let range = range.start as usize..range.end as usize;
            self.pages[page][range.clone()].copy_from_slice(&words[range]);
        }
    }

    fn bring_back(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.record();
        self.waits += 1;
        for &key in keys {
            if store.is_resident(key) {
                continue;
            }
            let location = store.get(key).unwrap();
            let words = &self.pages[location.page as usize][location.offset as usize..];
            store.fill(key, &words[..location.len as usize]);
            self.brought_back += 1;
        }
    }

    fn record(&mut self) {
        let mut level = std::mem::take(&mut self.plan.level);
        for round in level.rounds() {
            let before = self.pages.clone();
            let read = |page: u32, at: u32| before[page as usize][at as usize];
            for dispatch in round {
                let (width, rows) = dispatch.groups;
                assert!(width.max(rows) <= self.most_groups);
                let calls = &level.calls()[dispatch.calls.start as usize..];
                let calls = &calls[..dispatch.calls.len()];
                for call in calls.chunks_exact(calls.len() / rows as usize) {
                    let [target, into, len] = match dispatch.runs {
                        Runs::Kernel { .. } => call[call.len() - 3..].try_into().unwrap(),
                        Runs::Gather => [call[3], call[4], call[2]],
                    };
                    assert!(len <= width * WORKGROUP_SIZE);
                    for i in 0..len {
                        let from = |input: usize| read(call[input], call[input + 1] + i);
                        let value = match dispatch.runs {
                            Runs::Kernel { node, pass: 1 } if node.id == STAGED.id => from(3) * 2,
                            Runs::Kernel { .. } => from(0) + 1,
                            Runs::Gather => from(0),
                        };
                        self.pages[target as usize][(into + i) as usize] = value;
                    }
                }
            }
            self.rounds.push(round.len());
        }
        level.clear();
        self.plan.level = level;
    }
}

impl Tiny {
    fn new(most_groups: u32) -> Self {
        let mut tiny = Self {
            most_groups,
            ..Self::default()
        };
        tiny.plan.set_processor_choice(ProcessorChoice::Device);
        tiny
    }
}

impl Executor for Tiny {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        execute(self, store, work);
    }

    fn submit(&mut self) {
        self.record();
        self.plan.submitted();
    }

    fn gather_ranges(&mut self, store: &mut Store, ranges: &[GatherRange], output: ContentKey) {
        gather(self, store, ranges, output);
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        self.bring_back(store, keys);
    }
}

/// Runs `nodes` one after the other for each of `inputs`, on a device which
/// takes `most_groups` along each side of a dispatch, and returns what
/// comes out of each.
fn run(nodes: &[&'static NodeDef], inputs: &[Vec<u32>], most_groups: u32) -> (Tiny, Vec<Vec<u32>>) {
    let mut b = ProgramBuilder::new("chain");
    let mut slot = b.param::<u32>("numbers", &[]);
    for node in nodes {
        slot = b.node(node, &[slot]).unwrap()[0];
    }
    b.output("numbers", slot);
    let mut engine = Engine::new(Tiny::new(most_groups));
    let program = engine.add_program(b.finish());
    let mut instances: Vec<_> = inputs
        .iter()
        .map(|numbers| {
            let mut instance = engine.instantiate(program);
            engine.set_param(&mut instance, "numbers", numbers).unwrap();
            instance
        })
        .collect();
    engine.evaluate(instances.iter_mut());
    let made = instances
        .iter()
        .map(|instance| engine.fetch::<u32>(instance, "numbers").unwrap().to_vec())
        .collect();
    (std::mem::take(engine.executor_mut()), made)
}

#[test]
fn a_stage_and_a_level_are_done_before_what_reads_them() {
    let inputs = [vec![1, 2, 3], vec![10; 100]];
    let (device, made) = run(&[&STAGED, &NEXT], &inputs, 1024);
    assert_eq!(made, [vec![5, 7, 9], vec![23; 100]]);
    // Both calls of a node share a dispatch: the stage, its output, the next node.
    assert_eq!(device.rounds, [1, 1, 1]);
    assert_eq!(device.plan.stats.gpu, 4);
    let levels = device.plan.levels();
    assert_eq!(
        levels.iter().map(|level| level.nodes).collect::<Vec<_>>(),
        [2, 2]
    );
}

#[test]
fn a_node_without_a_kernel_gets_what_the_device_made() {
    let (device, made) = run(&[&NEXT, &ONLY_CPU, &NEXT], &[vec![1, 2]], 1024);
    assert_eq!(made, [[4, 5]]);
    assert_eq!((device.plan.stats.gpu, device.plan.stats.cpu), (2, 1));
    // For the node on the CPU, and in the end.
    assert_eq!(device.brought_back, 2);
}

#[test]
fn no_dispatch_is_larger_than_the_device_takes() {
    // More calls than fit in one dispatch of this device.
    let inputs: Vec<Vec<u32>> = (0..10).map(|i| vec![i; 1 + i as usize]).collect();
    let (device, made) = run(&[&NEXT], &inputs, 4);
    for (input, made) in inputs.iter().zip(made) {
        assert_eq!(made, input.iter().map(|n| n + 1).collect::<Vec<_>>());
    }
    assert_eq!(device.rounds, [3]);
}

/// `joins` joins, each of what [`NEXT`] makes of numbers of its own.
fn joined(joins: u32) -> (Tiny, Vec<Vec<u32>>) {
    let mut b = ProgramBuilder::new("joined");
    let numbers = b.param::<u32>("numbers", &[]);
    let next = b.node(&NEXT, &[numbers]).unwrap()[0];
    let joined = b.join(&[next, numbers]).unwrap();
    b.output("numbers", joined);
    let mut engine = Engine::new(Tiny::new(1024));
    let program = engine.add_program(b.finish());
    let mut instances: Vec<_> = (0..joins)
        .map(|number| {
            let mut instance = engine.instantiate(program);
            let numbers = vec![number * 10; 1 + number as usize];
            engine
                .set_param(&mut instance, "numbers", &numbers)
                .unwrap();
            instance
        })
        .collect();
    engine.evaluate(instances.iter_mut());
    let made = instances
        .iter()
        .map(|instance| engine.fetch::<u32>(instance, "numbers").unwrap().to_vec())
        .collect();
    (std::mem::take(engine.executor_mut()), made)
}

#[test]
fn joins_of_many_instances_share_a_dispatch() {
    let (device, made) = joined(8);
    for (number, made) in made.iter().enumerate() {
        let from = number as u32 * 10;
        let mut expected = vec![from + 1; 1 + number];
        expected.extend(vec![from; 1 + number]);
        assert_eq!(*made, expected);
    }
    // The nodes, then the joins.
    assert_eq!(device.rounds, [1, 1]);
}

#[test]
fn a_join_of_a_join_reads_what_the_first_made() {
    let mut b = ProgramBuilder::new("joins");
    let numbers = b.param::<u32>("numbers", &[]);
    let next = b.node(&NEXT, &[numbers]).unwrap()[0];
    let first = b.join(&[next, numbers]).unwrap();
    let second = b.join(&[first, next]).unwrap();
    b.output("numbers", second);
    let mut engine = Engine::new(Tiny::new(1024));
    let program = engine.add_program(b.finish());
    let mut instance = engine.instantiate(program);
    engine.set_param(&mut instance, "numbers", &[1u32]).unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(
        engine.fetch::<u32>(&instance, "numbers").unwrap(),
        [2, 1, 2]
    );
}

#[test]
fn a_call_for_each_element_may_end_in_a_join() {
    let mut inner = ProgramBuilder::new("one");
    let number = inner.param::<u32>("number", &[]);
    let next = inner.node(&NEXT, &[number]).unwrap()[0];
    let both = inner.join(&[next, number]).unwrap();
    inner.output("numbers", both);

    let mut engine = Engine::new(Tiny::new(1024));
    let inner = engine.add_program(inner.finish());
    let mut b = ProgramBuilder::new("all");
    let numbers = b.param::<u32>("numbers", &[]);
    let all = b
        .for_each(engine.programs_mut(), inner, &[Some(numbers)], 0, 16)
        .unwrap()[0];
    b.output("numbers", all);
    let program = engine.add_program(b.finish());
    let mut instance = engine.instantiate(program);
    engine
        .set_param(&mut instance, "numbers", &[1u32, 5])
        .unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(
        engine.fetch::<u32>(&instance, "numbers").unwrap(),
        [2, 1, 6, 5]
    );
}

#[test]
fn nodes_on_the_cpu_wait_once_for_all_they_read() {
    let mut b = ProgramBuilder::new("cpu");
    let numbers = b.param::<u32>("numbers", &[]);
    let next = b.node(&NEXT, &[numbers]).unwrap()[0];
    let slow = b.node(&ONLY_CPU, &[next]).unwrap()[0];
    b.output("numbers", slow);
    let mut engine = Engine::new(Tiny::new(1024));
    let program = engine.add_program(b.finish());
    let mut instances: Vec<_> = (0..5u32)
        .map(|number| {
            let mut instance = engine.instantiate(program);
            engine
                .set_param(&mut instance, "numbers", &[number])
                .unwrap();
            instance
        })
        .collect();
    engine.evaluate(instances.iter_mut());
    let device = engine.executor();
    assert_eq!((device.waits, device.brought_back), (1, 5));
    for (number, instance) in instances.iter().enumerate() {
        let made = engine.read::<u32>(instance, "numbers").unwrap();
        assert_eq!(made, [number as u32 + 2]);
    }
}
