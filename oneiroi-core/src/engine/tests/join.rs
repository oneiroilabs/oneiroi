use glam::Vec2;

use super::{groups::SPLIT, *};
use crate::{
    node::Cardinality,
    program::SlotId,
    types::{DataType, TypeInfo},
};

/// A type whose elements are only parts of one thing, like the segments
/// of a curve.
static SEGMENT: TypeInfo = TypeInfo {
    name: "test.segment",
    composite: true,
    ..f32::INFO
};

/// The sum of every group, and how many elements each had.
static SUMS: NodeDef = NodeDef {
    id: "test.join_sums",
    version: 0,
    inputs: &[PortDecl::new::<f32>("values").grouped()],
    outputs: &[PortDecl::new::<f32>("sums")],
    cpu: |inputs, outputs| {
        let values = inputs.get::<f32>(0);
        let sums: Vec<f32> = inputs
            .groups(0)
            .into_iter()
            .map(|group| values[group].iter().sum())
            .collect();
        outputs.set(0, &sums);
    },
    bounds: None,
    gpu: &[],
};

fn segments(b: &mut ProgramBuilder, values: &[f32]) -> SlotId {
    b.constant_words(SEGMENT, bytemuck::cast_slice(values))
}

fn evaluated(b: ProgramBuilder) -> (Engine, Instance) {
    let mut engine = Engine::default();
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    (engine, instance)
}

#[test]
fn a_join_of_lists_is_one_list() {
    let mut b = ProgramBuilder::new("join");
    let parts = [
        b.constant::<f32>(&[1., 2.]),
        b.constant::<f32>(&[]),
        b.constant::<f32>(&[3., 4., 5.]),
    ];
    let joined = b.join(&parts).unwrap();
    // Nothing after it can tell that it was several.
    assert_eq!(
        (b.slot(joined).cardinality, b.slot(joined).groups),
        (Cardinality::Many, None)
    );
    b.output("joined", joined);

    let (engine, instance) = evaluated(b);
    assert_eq!(
        engine.read::<f32>(&instance, "joined"),
        Some(&[1., 2., 3., 4., 5.][..])
    );
    assert_eq!(engine.groups(&instance, "joined"), None);
}

#[test]
fn a_join_says_where_every_part_starts() {
    let mut b = ProgramBuilder::new("join");
    let one = segments(&mut b, &[1., 2.]);
    let two = b.param_grouped("two", SEGMENT, bytemuck::cast_slice(&[3f32, 4., 5.]));
    let empty = segments(&mut b, &[]);
    let four = segments(&mut b, &[6.]);
    let (joined, starts) = b.join_starts(&[one, two, empty, four]).unwrap();
    b.output("joined", joined);
    b.output("starts", starts);
    // The same join without starts is the same value.
    let plain = b.join(&[one, two, empty, four]).unwrap();
    b.output("plain", plain);

    let (mut engine, mut instance) = evaluated(b);
    assert_eq!(
        engine.read::<u32>(&instance, "starts"),
        Some(&[0, 2, 5, 5, 6][..])
    );
    assert_eq!(
        engine.read::<f32>(&instance, "joined"),
        engine.read::<f32>(&instance, "plain")
    );
    // Only lengths count: a part of other values starts at the same place.
    engine
        .set_param_words(
            &mut instance,
            "two",
            bytemuck::cast_slice(&[9f32, 9., 9., 9.]),
        )
        .unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(
        engine.read::<u32>(&instance, "starts"),
        Some(&[0, 2, 6, 6, 7][..])
    );
}

#[test]
fn a_slice_is_the_input_it_was_joined_of() {
    // Slices of what a node made of a join, which keeps every element where
    // it is: each is what that node makes of its input.
    let mut b = ProgramBuilder::new("slices");
    let one = b.constant::<f32>(&[1., 2.]);
    let two = b.param::<f32>("two", &[3., 4., 5.]);
    let empty = b.constant::<f32>(&[]);
    let four = b.constant::<f32>(&[6.]);
    let (joined, starts) = b.join_starts(&[one, two, empty, four]).unwrap();
    let by = b.constant::<f32>(&[10.]);
    let shifted = b.node(&OFFSET, &[joined, by]).unwrap()[0];
    for slice in 0..4 {
        let cut = b.slice(shifted, starts, slice..slice + 1);
        b.output(format!("slice {slice}"), cut);
    }

    let mut engine = Engine::new(Batches::default());
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    // Cutting slices out takes no batch of its own.
    assert_eq!(engine.executor().batches, 1);
    let slices = |engine: &Engine<Batches>, instance: &Instance| -> Vec<Vec<f32>> {
        (0..4)
            .map(|slice| {
                engine
                    .read::<f32>(instance, &format!("slice {slice}"))
                    .unwrap()
                    .to_vec()
            })
            .collect()
    };
    assert_eq!(
        slices(&engine, &instance),
        [vec![11., 12.], vec![13., 14., 15.], vec![], vec![16.]]
    );
    // An input of another length moves the slices behind it.
    engine.set_param(&mut instance, "two", &[7f32]).unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(
        slices(&engine, &instance),
        [vec![11., 12.], vec![17.], vec![], vec![16.]]
    );

    // Slices count elements, of however many words.
    let mut b = ProgramBuilder::new("wide slices");
    let one = b.constant(&[Vec2::new(1., 2.)]);
    let two = b.constant(&[Vec2::new(3., 4.), Vec2::new(5., 6.)]);
    let (joined, starts) = b.join_starts(&[one, two]).unwrap();
    let second = b.slice(joined, starts, 1..2);
    b.output("second", second);
    // A slice of several inputs is all of them.
    let both = b.slice(joined, starts, 0..2);
    b.output("both", both);
    let (engine, instance) = evaluated(b);
    assert_eq!(
        engine.read::<Vec2>(&instance, "both").map(<[_]>::len),
        Some(3)
    );
    assert_eq!(
        engine.read::<Vec2>(&instance, "second"),
        Some(&[Vec2::new(3., 4.), Vec2::new(5., 6.)][..])
    );
}

#[test]
fn a_join_of_shapes_is_a_list_of_them() {
    let mut b = ProgramBuilder::new("join");
    let one = segments(&mut b, &[1., 2.]);
    let two = b.param_grouped("two", SEGMENT, bytemuck::cast_slice(&[3f32, 4., 5., 6.]));
    let three = segments(&mut b, &[7.]);
    let joined = b.join(&[one, two, three]).unwrap();
    assert_eq!(b.slot(joined).cardinality, Cardinality::Grouped);
    b.output("joined", joined);

    let mut engine = Engine::default();
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    // The second part is three shapes, and its offsets reach past its end:
    // the last shape is empty, and starts where the part ends.
    engine
        .set_param(&mut instance, "two#groups", &[0u32, 1, 9, 9])
        .unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(
        engine.read::<f32>(&instance, "joined"),
        Some(&[1., 2., 3., 4., 5., 6., 7.][..])
    );
    assert_eq!(
        engine.groups(&instance, "joined"),
        Some(&[0, 2, 3, 6, 6, 7][..])
    );
}

#[test]
fn a_grouped_part_brings_its_groups() {
    let mut b = ProgramBuilder::new("join");
    let values = b.constant::<f32>(&[1., 2., 3., 4., 5.]);
    let two = b.constant::<u32>(&[2]);
    let split = b.node(&SPLIT, &[values, two]).unwrap()[0];
    let rest = b.constant::<f32>(&[10., 20.]);
    let joined = b.join(&[split, rest]).unwrap();
    // What comes after reads the groups as if one node had made them.
    let sums = b.node(&SUMS, &[joined]).unwrap()[0];
    b.output("joined", joined);
    b.output("sums", sums);

    let (engine, instance) = evaluated(b);
    assert_eq!(
        engine.groups(&instance, "joined"),
        Some(&[0, 2, 4, 5, 7][..])
    );
    assert_eq!(
        engine.read::<f32>(&instance, "sums"),
        Some(&[3., 7., 5., 30.][..])
    );
}

#[test]
fn joins_of_joins_and_of_one_part_twice() {
    let mut b = ProgramBuilder::new("join");
    let a = segments(&mut b, &[1.]);
    let c = segments(&mut b, &[2., 3.]);
    let inner = b.join(&[a, c]).unwrap();
    let outer = b.join(&[inner, a, inner]).unwrap();
    b.output("outer", outer);

    let (engine, instance) = evaluated(b);
    assert_eq!(
        engine.read::<f32>(&instance, "outer"),
        Some(&[1., 2., 3., 1., 1., 2., 3.][..])
    );
    assert_eq!(
        engine.groups(&instance, "outer"),
        Some(&[0, 1, 3, 4, 5, 7][..])
    );
}

#[test]
fn the_order_of_the_parts_is_part_of_the_key() {
    let mut b = ProgramBuilder::new("join");
    let a = b.constant::<f32>(&[1.]);
    let c = b.constant::<f32>(&[2.]);
    let forth = b.join(&[a, c]).unwrap();
    let back = b.join(&[c, a]).unwrap();
    b.output("forth", forth);
    b.output("back", back);

    let (engine, instance) = evaluated(b);
    assert_ne!(
        engine.output_key(&instance, "forth"),
        engine.output_key(&instance, "back")
    );
    assert_eq!(engine.read::<f32>(&instance, "forth"), Some(&[1., 2.][..]));
    assert_eq!(engine.read::<f32>(&instance, "back"), Some(&[2., 1.][..]));
}

#[test]
fn a_changed_part_is_the_only_one_made_again() {
    let mut b = ProgramBuilder::new("join");
    let values = b.constant::<f32>(&[1., 2.]);
    let (x, y) = (b.param::<f32>("x", &[10.]), b.param::<f32>("y", &[100.]));
    let first = b.node(&SCALE, &[values, x]).unwrap()[0];
    let second = b.node(&SCALE, &[values, y]).unwrap()[0];
    let joined = b.join(&[first, second]).unwrap();
    b.output("joined", joined);

    let mut engine = Engine::default();
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    assert_eq!(engine.evaluate([&mut instance]), 2);
    let before = engine.output_key(&instance, "joined");

    engine.set_param(&mut instance, "x", &[3f32]).unwrap();
    // Only the part which changed runs again, and the join is new.
    assert_eq!(engine.evaluate([&mut instance]), 1);
    assert_ne!(engine.output_key(&instance, "joined"), before);
    assert_eq!(
        engine.read::<f32>(&instance, "joined"),
        Some(&[3., 6., 100., 200.][..])
    );

    // Back where it was, everything is still there.
    engine.set_param(&mut instance, "x", &[10f32]).unwrap();
    assert_eq!(engine.evaluate([&mut instance]), 0);
    assert_eq!(engine.output_key(&instance, "joined"), before);
}

#[test]
fn work_around_a_join_runs_in_order() {
    // Nodes before the join, a node which reads it and one which does
    // not, planned around it.
    let mut b = ProgramBuilder::new("join");
    let values = b.constant::<f32>(&[1., 2.]);
    let two = b.constant::<f32>(&[2.]);
    let doubled = b.node(&SCALE, &[values, two]).unwrap()[0];
    let joined = b.join(&[values, doubled]).unwrap();
    let shifted = b.node(&OFFSET, &[joined, two]).unwrap()[0];
    let apart = b.node(&OFFSET, &[doubled, two]).unwrap()[0];
    b.output("shifted", shifted);
    b.output("apart", apart);

    let (engine, instance) = evaluated(b);
    assert_eq!(
        engine.read::<f32>(&instance, "shifted"),
        Some(&[3., 4., 4., 6.][..])
    );
    assert_eq!(engine.read::<f32>(&instance, "apart"), Some(&[4., 6.][..]));
}

#[test]
fn a_join_takes_one_type_of_something() {
    let mut b = ProgramBuilder::new("join");
    let values = b.constant::<f32>(&[1.]);
    let counts = b.constant::<u32>(&[1]);
    assert_eq!(b.join(&[]), Err(BuildError::JoinNothing));
    assert_eq!(
        b.join(&[values, values, counts]),
        Err(BuildError::JoinTypes {
            input: 2,
            expected: "f32",
            found: "u32"
        })
    );
}

/// Runs everything on the CPU, and counts the batches it is handed.
#[derive(Default)]
struct Batches {
    cpu: CpuExecutor,
    batches: usize,
}

impl Executor for Batches {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        self.batches += usize::from(!work.is_empty());
        self.cpu.execute(store, work);
    }
}

#[test]
fn joins_side_by_side_wait_for_one_batch_together() {
    // Eight joins of something made first, each read by a node after it:
    // the backend gets what comes before all of them, then what comes
    // after all of them, however they were planned.
    let mut b = ProgramBuilder::new("joins");
    let values = b.constant::<f32>(&[1., 2.]);
    let two = b.constant::<f32>(&[2.]);
    for index in 0..8 {
        let by = b.constant::<f32>(&[index as f32]);
        let scaled = b.node(&SCALE, &[values, by]).unwrap()[0];
        let joined = b.join(&[values, scaled]).unwrap();
        let shifted = b.node(&OFFSET, &[joined, two]).unwrap()[0];
        b.output(format!("shifted {index}"), shifted);
    }

    let mut engine = Engine::new(Batches::default());
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    assert_eq!(engine.executor().batches, 2);
    for index in 0..8 {
        let by = index as f32;
        assert_eq!(
            engine.read::<f32>(&instance, &format!("shifted {index}")),
            Some(&[3., 4., 1. * by + 2., 2. * by + 2.][..])
        );
    }

    // A join of joins waits for the batch after the first ones.
    let mut b = ProgramBuilder::new("chain");
    let values = b.constant::<f32>(&[1.]);
    let two = b.constant::<f32>(&[2.]);
    let first = b.join(&[values, values]).unwrap();
    let doubled = b.node(&SCALE, &[first, two]).unwrap()[0];
    let second = b.join(&[first, doubled]).unwrap();
    let shifted = b.node(&OFFSET, &[second, two]).unwrap()[0];
    b.output("shifted", shifted);
    let mut engine = Engine::new(Batches::default());
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    assert_eq!(engine.executor().batches, 2);
    assert_eq!(
        engine.read::<f32>(&instance, "shifted"),
        Some(&[3., 3., 4., 4.][..])
    );
}

/// One slice of what a node makes of a join, of inputs which are all constant
/// or not.
fn one_slice(constant: bool) -> (Engine, Instance) {
    let mut b = ProgramBuilder::new("slice");
    let one = b.constant::<f32>(&[1., 2.]);
    let two = match constant {
        true => b.constant::<f32>(&[3., 4., 5.]),
        false => b.param::<f32>("two", &[3., 4., 5.]),
    };
    let (joined, starts) = b.join_starts(&[one, two]).unwrap();
    let by = b.constant::<f32>(&[10.]);
    let shifted = b.node(&OFFSET, &[joined, by]).unwrap()[0];
    let slice = b.slice(shifted, starts, 1..2);
    b.output("slice", slice);
    evaluated(b)
}

#[test]
fn a_slice_stays_while_its_instance_holds_it() {
    for constant in [true, false] {
        let (mut engine, mut instance) = one_slice(constant);
        for _ in 0..5 {
            engine.evaluate([&mut instance]);
            engine.end_frame(0);
            assert_eq!(
                engine.read::<f32>(&instance, "slice"),
                Some(&[13., 14., 15.][..]),
                "constant: {constant}"
            );
        }
    }
}

/// A graph whose output is a slice may be used by another one, whose nodes read it.
#[test]
fn a_node_reads_a_slice() {
    // Of a join itself, and of what a node made of one.
    for (through_a_node, batches) in [(false, 1), (true, 2)] {
        let mut b = ProgramBuilder::new("slices");
        let one = b.param::<f32>("one", &[1., 2.]);
        let two = b.param::<f32>("two", &[3., 4., 5.]);
        let by = b.constant::<f32>(&[10.]);
        let (mut value, starts) = b.join_starts(&[one, two]).unwrap();
        if through_a_node {
            value = b.node(&OFFSET, &[value, by]).unwrap()[0];
        }
        let slice = b.slice(value, starts, 1..2);
        let read = b.node(&SCALE, &[slice, by]).unwrap()[0];
        b.output("read", read);
        // A join of a slice as well.
        let joined = b.join(&[slice, read]).unwrap();
        let shifted = b.node(&OFFSET, &[joined, by]).unwrap()[0];
        b.output("shifted", shifted);

        let mut engine = Engine::new(Batches::default());
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        let two = [3., 4., 5.].map(|value| value + if through_a_node { 10. } else { 0. });
        let scaled = two.map(|value| value * 10.);
        assert_eq!(engine.read::<f32>(&instance, "read"), Some(&scaled[..]));
        let shifted: Vec<f32> = two.iter().chain(&scaled).map(|v| v + 10.).collect();
        assert_eq!(engine.read::<f32>(&instance, "shifted"), Some(&shifted[..]));
        // The slice does not wait for a batch of its own.
        assert_eq!(engine.executor().batches, batches + 1);
    }
}
