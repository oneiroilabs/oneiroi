//! Every node which has a kernel computes on the GPU what it computes on
//! the CPU, for every example the kernel brings along.
//!
//! This needs a graphics adapter. A software one is enough. Without any
//! it passes without having checked anything.

mod common;

use oneiroi_core::{
    engine::{Engine, Executor, Instance},
    node::{Cardinality, NodeDef, NodeRegistry},
    program::{ProgramBuilder, ProgramId, groups_param, prototype_param, total_param},
    store::{ContentKey, Store},
    types::{ReferenceRow, ReferenceTable, ReferenceTotal, Scalar},
};
use oneiroi_wgpu::GpuExecutor;

fn gpu() -> Option<Engine<GpuExecutor>> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        common::unchecked("no graphics adapter, nothing was checked");
        return None;
    };
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & oneiroi_wgpu::FEATURES,
        required_limits: adapter.limits(),
        ..Default::default()
    };
    let Ok((device, queue)) = pollster::block_on(adapter.request_device(&descriptor)) else {
        common::unchecked("no device of the adapter, nothing was checked");
        return None;
    };
    if !GpuExecutor::supports(&device) {
        common::unchecked_without(
            common::Feature::BindingArrays,
            "no binding arrays, nothing was checked",
        );
        return None;
    }
    let mut executor = GpuExecutor::new(device, queue);
    // Else the small examples would be compared with the CPU on the CPU.
    executor.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
    Some(Engine::new(executor))
}

/// The node alone, with a parameter for every input. Every output is an
/// output of the program under the name of its port.
fn program<E: Executor>(engine: &mut Engine<E>, node: &'static NodeDef) -> ProgramId {
    let mut b = ProgramBuilder::new(node.id);
    let inputs: Vec<_> = node
        .inputs
        .iter()
        .map(|port| {
            let default = port.default.words();
            match port.cardinality {
                Cardinality::One => b.param_one(port.name, port.ty, default),
                Cardinality::Many => b.param_words(port.name, port.ty, default),
                Cardinality::Grouped => b.param_grouped(port.name, port.ty, default),
            }
        })
        .collect();
    let outputs = b.node(node, &inputs).unwrap();
    for (port, slot) in node.outputs.iter().zip(outputs) {
        b.output(port.name, slot);
    }
    engine.add_program(b.finish())
}

/// Hands the words of an example to the parameters, see
/// [`GpuKernel::examples`](oneiroi_core::node::GpuKernel::examples).
fn set<E: Executor>(
    engine: &mut Engine<E>,
    instance: &mut Instance,
    node: &NodeDef,
    example: &[Vec<u32>],
) {
    let grouped = node
        .inputs
        .iter()
        .filter(|port| port.cardinality == Cardinality::Grouped);
    // The shapes of instances come behind all offsets, see `NodeDef::all_inputs`.
    let shapes = node
        .inputs
        .iter()
        .filter(|port| port.ty.prototype.is_some())
        .flat_map(|port| {
            let shape = prototype_param(port.name);
            [shape.clone(), groups_param(&shape), total_param(port.name)]
        });
    let names = node
        .inputs
        .iter()
        .map(|port| port.name.to_string())
        .chain(grouped.map(|port| groups_param(port.name)))
        .chain(shapes);
    let mut given = 0;
    for (name, words) in names.zip(example) {
        engine.set_param_words(instance, &name, words).unwrap();
        given += 1;
    }
    assert_eq!(
        given,
        example.len(),
        "`{}` has an example with too many inputs",
        node.id
    );
}

fn close(node: &NodeDef, example: usize, name: &str, scalar: Scalar, gpu: &[u32], cpu: &[u32]) {
    let at = format!("`{}`, example {example}, `{name}`", node.id);
    assert_eq!(gpu.len(), cpu.len(), "{at}: the lengths differ");
    // The worst word, by how far apart both are relative to the value.
    let mut worst = (0.0f32, 0);
    for (index, (a, b)) in gpu.iter().zip(cpu).enumerate() {
        let off = match scalar {
            Scalar::F32 => {
                let (a, b) = (f32::from_bits(*a), f32::from_bits(*b));
                match a.is_nan() && b.is_nan() {
                    true => 0.0,
                    false => (a - b).abs() / (1.0 + b.abs()),
                }
            }
            _ => f32::from(a != b) * f32::INFINITY,
        };
        if !(off <= worst.0) {
            worst = (off, index);
        }
    }
    eprintln!(
        "{at}: {} words, worst {:e} at word {}",
        gpu.len(),
        worst.0,
        worst.1
    );
    // An RX 7800 XT rounds `distribute.points` 1.4e-4 apart from the CPU.
    assert!(
        worst.0 <= 2e-4,
        "{at}: word {} is {:e} off",
        worst.1,
        worst.0
    );
}

#[test]
fn every_kernel_computes_what_the_cpu_computes() {
    let (mut with_places, mut without) = (NodeRegistry::with_places(), NodeRegistry::new());
    oneiroi_nodes::register(&mut with_places);
    oneiroi_nodes::register(&mut without);
    check(with_places.iter());
    // Those which work differently for hosts which can not draw places.
    let others: Vec<_> = without
        .iter()
        .filter(|node| !std::ptr::eq(*node, with_places.get(node.id).unwrap()))
        .collect();
    assert!(!others.is_empty());
    check(others.into_iter());
}

fn check(nodes: impl Iterator<Item = &'static NodeDef>) {
    let Some(mut gpu) = gpu() else {
        return;
    };

    let mut checked = 0;
    for node in nodes {
        let Some(kernel) = node.gpu.first() else {
            continue;
        };
        assert!(
            !kernel.examples.is_empty(),
            "the kernel of `{}` has no examples",
            node.id
        );

        let mut cpu = Engine::default();
        let before = gpu.executor().stats().gpu;
        let (on_gpu, on_cpu) = (program(&mut gpu, node), program(&mut cpu, node));
        for (index, example) in kernel.examples.iter().enumerate() {
            let example = example();
            let (mut a, mut b) = (gpu.instantiate(on_gpu), cpu.instantiate(on_cpu));
            set(&mut gpu, &mut a, node, &example);
            set(&mut cpu, &mut b, node, &example);

            gpu.evaluate([&mut a]);
            cpu.evaluate([&mut b]);

            for (output, port) in node.outputs.iter().enumerate() {
                // How the rows are to be read, for references.
                let total = |key: Option<ContentKey>, store: &Store| {
                    key.map(|key| store.read::<u32>(key).map(<[u32]>::to_vec))
                };
                assert_eq!(
                    total(gpu.total_key_at(&a, output), gpu.store()),
                    total(cpu.total_key_at(&b, output), cpu.store()),
                    "`{}`, `{}`: the totals differ",
                    node.id,
                    port.name
                );
                let words = gpu.fetch::<u32>(&a, port.name).unwrap().to_vec();
                let expected = cpu.fetch::<u32>(&b, port.name).unwrap();
                close(node, index, port.name, port.ty.scalar, &words, expected);
                let groups = gpu.fetch_groups(&a, port.name).map(<[u32]>::to_vec);
                assert_eq!(
                    groups.as_deref(),
                    cpu.fetch_groups(&b, port.name),
                    "`{}`, `{}`: the groups differ",
                    node.id,
                    port.name
                );
            }
            checked += 1;
        }
        // Some examples may be left to the CPU, but not all of them.
        assert!(
            gpu.executor().stats().gpu > before,
            "`{}` never ran on the GPU",
            node.id
        );
    }
    assert!(checked > 0);
}

/// References kept as places of a block are the ones a row for each would be: put onto
/// points and moved, they are where they were, in the same order, with the same elements.
#[test]
fn references_in_places_are_the_same_references() {
    let (mut written_out, mut in_places) = (NodeRegistry::new(), NodeRegistry::with_places());
    oneiroi_nodes::register(&mut written_out);
    oneiroi_nodes::register(&mut in_places);
    let mut kept = 0;
    for id in ["instance.on_points", "instance.transform"] {
        let id = format!("{id}<instances<cubic_nurbs_segment>>");
        let node = in_places.get(&id).unwrap();
        for example in node.gpu[0].examples {
            let mut example = example();
            let run = |node: &'static NodeDef, inputs: &[Vec<u32>]| {
                let mut engine = Engine::default();
                let program = program(&mut engine, node);
                let mut instance = engine.instantiate(program);
                set(&mut engine, &mut instance, node, inputs);
                engine.evaluate([&mut instance]);
                let name = node.outputs[0].name;
                let key = engine.total_key_at(&instance, 0).unwrap();
                let total = ReferenceTotal::of_words(engine.store().read::<u32>(key).unwrap());
                let rows = engine.read::<ReferenceRow>(&instance, name).unwrap();
                let references: Vec<ReferenceRow> =
                    ReferenceTable::new(rows, total).iter().collect();
                assert_eq!(
                    references.len(),
                    total.references(rows.len() as u32) as usize
                );
                let groups = engine.groups(&instance, name).map(<[u32]>::to_vec);
                (rows.len(), references, total, groups)
            };
            let (rows, references, total, groups) = run(node, &example);
            // The same input with a row for each.
            let of_references = node
                .inputs
                .iter()
                .position(|port| port.ty.prototype.is_some());
            let (input, last) = (of_references.unwrap(), example.len() - 1);
            let given = ReferenceTotal::of_words(&example[last]);
            let table: Vec<ReferenceRow> = bytemuck::pod_collect_to_vec(&example[input]);
            let table: Vec<ReferenceRow> = ReferenceTable::new(&table, given).iter().collect();
            example[input] = bytemuck::cast_slice(&table).to_vec();
            example[last] = ReferenceTotal::single(table.len() as u32, given.elements).words();
            let (expected_rows, expected, plain, expected_groups) =
                run(written_out.get(&id).unwrap(), &example);

            assert_eq!(plain.places, 0);
            assert_eq!(references.len(), expected.len());
            assert_eq!(total.elements, plain.elements);
            assert_eq!(groups, expected_groups);
            assert_eq!(expected_rows, expected.len());
            for (at, (reference, expected)) in references.iter().zip(&expected).enumerate() {
                assert_eq!(
                    (reference.group, reference.first),
                    (expected.group, expected.first),
                    "{at}"
                );
                let (a, b) = (reference.transform, expected.transform);
                assert!(
                    a.offset.distance(b.offset) <= 1e-5 * b.offset.length().max(1.0),
                    "{at}"
                );
                assert!((a.scale - b.scale).abs() <= 1e-5 * b.scale.abs(), "{at}");
                // Either sign of a quaternion turns the same way.
                let along: f32 = a.rotation.iter().zip(b.rotation).map(|(a, b)| a * b).sum();
                assert!(along.abs() >= 1.0 - 1e-5, "{at}");
            }
            if total.places > 0 {
                kept += 1;
                assert!(
                    rows * 4 < references.len().max(64),
                    "{rows} rows for {}",
                    references.len()
                );
            }
        }
    }
    // Rows on many points, places on few, on many and on so many that they are in outer
    // ones, those on points, and moved ones of both kinds.
    assert_eq!(kept, 7);
}
