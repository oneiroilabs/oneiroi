//! The GPU spreads the same points over every surface as the CPU, which is
//! the reference: the same cells of the same trees hold points, and those
//! are in the same places. Distribute Points makes the same recipes there
//! as well, which say what trees there are.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use std::collections::HashMap;

use glam::{Mat3, Quat, Vec3};
use oneiroi_core::{
    engine::{Engine, Executor},
    node::{Cardinality, NodeRegistry},
    program::{ProgramBuilder, groups_param},
};
use oneiroi_nodes::{
    curve::{SweptPatch, TubePatch},
    distribute::{
        Distributable, Distributed, Domain, PointId, Recipe, Settings, Spacing, Strategy,
        distribute,
    },
    instance::{Placeable, Placement},
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    surface::Surface,
};
use oneiroi_shaders::{DISTRIBUTE_PROBE_WORDS, probe_distribute};
use oneiroi_wgpu::GpuExecutor;
use wgpu::util::DeviceExt;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        common::unchecked("no graphics adapter, nothing was checked");
        return None;
    };
    let device = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()));
    if device.is_err() {
        common::unchecked("no device of the adapter, nothing was checked");
    }
    device.ok()
}

/// An engine which runs every kernel it can on the GPU, also small ones.
fn gpu_engine() -> Option<Engine<GpuExecutor>> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & oneiroi_wgpu::FEATURES,
        required_limits: adapter.limits(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).ok()?;
    if !GpuExecutor::supports(&device) {
        common::unchecked_without(
            common::Feature::BindingArrays,
            "no binding arrays, the recipes were not checked",
        );
        return None;
    }
    let mut executor = GpuExecutor::new(device, queue);
    executor.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
    Some(Engine::new(executor))
}

/// The recipes Distribute Points makes of `patches` in `groups`, as `engine`
/// runs it.
fn recipes<S: Distributable, E: Executor>(
    engine: &mut Engine<E>,
    registry: &NodeRegistry,
    patches: &[S],
    groups: &[u32],
    settings: &Settings,
) -> Vec<Recipe> {
    let id = format!("distribute.points<{}>", S::NAME);
    let node = registry
        .get(&id)
        .unwrap_or_else(|| panic!("`{id}` is registered"));
    let mut b = ProgramBuilder::new(node.id);
    let inputs: Vec<_> = node
        .inputs
        .iter()
        .map(|port| match port.cardinality {
            Cardinality::One => b.param_one(port.name, port.ty, port.default.words()),
            Cardinality::Many => b.param_words(port.name, port.ty, port.default.words()),
            Cardinality::Grouped => b.param_grouped(port.name, port.ty, port.default.words()),
        })
        .collect();
    let outputs = b.node(node, &inputs).unwrap();
    b.output("points", outputs[0]);
    let program = engine.add_program(b.finish());
    let mut instance = engine.instantiate(program);
    let words = |value: &[u32]| value.to_vec();
    for (name, value) in [
        ("shape", bytemuck::cast_slice::<S, u32>(patches).to_vec()),
        (groups_param("shape").as_str(), words(groups)),
        ("density", words(&[settings.density.to_bits()])),
        ("seed", words(&[settings.seed])),
        ("strategy", words(&[settings.strategy as u32])),
        ("spacing", words(&[settings.spacing as u32])),
        ("jitter", words(&[settings.jitter.to_bits()])),
        ("domain", words(&[settings.domain as u32])),
    ] {
        engine.set_param_words(&mut instance, name, &value).unwrap();
    }
    engine.evaluate([&mut instance]);
    engine
        .fetch::<Distributed<S>>(&instance, "points")
        .expect("the points were made")
        .iter()
        .map(|points| points.recipe)
        .collect()
}

/// Checks that the GPU makes the recipes the CPU makes: whatever says
/// which cells and points there are exactly, what was measured nearly.
fn recipes_alike<S: Distributable>(
    gpu: &mut Engine<GpuExecutor>,
    registry: &NodeRegistry,
    patches: &[S],
    groups: &[u32],
    settings: &Settings,
    what: &str,
) {
    let cpu = recipes(&mut Engine::default(), registry, patches, groups, settings);
    let gpu = recipes(gpu, registry, patches, groups, settings);
    assert_eq!(cpu.len(), patches.len(), "{what}");
    assert_eq!(gpu.len(), cpu.len(), "{what}");
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-4 * (1.0 + b.abs());
    for (index, (gpu, cpu)) in gpu.iter().zip(&cpu).enumerate() {
        let exact = |recipe: &Recipe| {
            (
                recipe.group,
                recipe.element,
                recipe.seed,
                recipe.strategy,
                recipe.domain,
                recipe.base,
                recipe.deepest,
            )
        };
        assert_eq!(exact(gpu), exact(cpu), "{what}: recipe {index}");
        assert_eq!(
            (gpu.density, gpu.jitter),
            (cpu.density, cpu.jitter),
            "{what}: recipe {index}"
        );
        for (name, a, b) in [
            ("size", gpu.size, cpu.size),
            ("stretch", gpu.stretch, cpu.stretch),
        ] {
            assert!(
                near(a, b),
                "{what}: the {name} of recipe {index} is {a}, not {b}"
            );
        }
        // The fraction is what is left over of the wanted candidates past
        // the levels above, so it moves several times as much as the
        // stretch. It only decides the few candidates whose rank falls in
        // between.
        let (a, b) = (gpu.fraction, cpu.fraction);
        assert!(
            (a - b).abs() <= 1e-3,
            "{what}: the fraction of recipe {index} is {a}, not {b}"
        );
    }
}

/// A point the GPU spread: where it is in its tree, its position and its
/// normal.
struct Probed {
    id: PointId,
    position: Vec3,
    normal: Vec3,
}

const CAPACITY: u32 = 1 << 16;

/// The kernel which probes the points spread over patches of `S`. The
/// strategy and spacing are arguments of it, so one serves every case.
/// WARP compiles every new pipeline again the first time it runs, which
/// took about 110 s for tubes and sweeps each, so the cases share it.
fn probe_pipeline<S: Surface + Distributable>(
    device: &wgpu::Device,
    registry: &NodeRegistry,
) -> wgpu::ComputePipeline {
    let drawable = registry
        .drawable(&<S as oneiroi_core::types::DataType>::INFO)
        .expect("every surface can be drawn");
    let wgsl = probe_distribute(drawable).unwrap_or_else(|error| panic!("{error}"));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(S::NAME),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(S::NAME),
        layout: None,
        module: &module,
        entry_point: Some("cs_probe"),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn probed<S: Surface + Distributable>(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    pipeline: &wgpu::ComputePipeline,
    patches: &[S],
    groups: &[u32],
    settings: &Settings,
) -> Vec<Probed> {
    let page = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("patches"),
        contents: bytemuck::cast_slice(patches),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let args: [u32; 12] = [
        0,
        patches.len() as u32,
        0,
        groups.len().saturating_sub(1) as u32,
        settings.seed,
        settings.strategy as u32,
        settings.spacing as u32,
        settings.density.to_bits(),
        settings.jitter.to_bits(),
        CAPACITY,
        0,
        0,
    ];
    let args = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("args"),
        contents: bytemuck::cast_slice(&args),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let mut offsets = groups.to_vec();
    offsets.push(0);
    let groups = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("groups"),
        contents: bytemuck::cast_slice(&offsets),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let size = (1 + CAPACITY as u64 * DISTRIBUTE_PROBE_WORDS as u64) * 4;
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probed"),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let entries = [&page, &args, &out, &groups]
        .into_iter()
        .enumerate()
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource: buffer.as_entire_binding(),
        })
        .collect::<Vec<_>>();
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.clear_buffer(&out, 0, Some(4));
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups((patches.len() as u32).div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let words: Vec<u32> =
        bytemuck::pod_collect_to_vec(&readback.slice(..).get_mapped_range().unwrap()[..]);
    let count = words[0];
    assert!(
        count <= CAPACITY,
        "{}: {count} points, too many to check",
        S::NAME
    );
    let vec3 = |w: &[u32]| {
        Vec3::new(
            f32::from_bits(w[0]),
            f32::from_bits(w[1]),
            f32::from_bits(w[2]),
        )
    };
    words[1..]
        .chunks(DISTRIBUTE_PROBE_WORDS as usize)
        .take(count as usize)
        .map(|w| Probed {
            id: PointId {
                group: w[0],
                element: w[1],
                base: [w[2], w[3], w[4]],
                level: w[5],
                cell: [w[6], w[7], w[8]],
            },
            position: vec3(&w[9..12]),
            normal: vec3(&w[15..18]),
        })
        .collect()
}

/// The examples of a shape, and the same turned, scaled and moved
/// somewhere awkward.
fn placed_examples<P: Placeable>() -> Vec<P> {
    let place = Placement {
        rotation: Mat3::from_quat(Quat::from_euler(glam::EulerRot::XYZ, 0.7, -0.4, 1.9)),
        scale: 1.5,
        offset: Vec3::new(2.0, -1.0, 3.0),
    };
    let shapes: Vec<P> = P::examples()
        .into_iter()
        .flat_map(|(shapes, _)| shapes)
        .collect();
    let placed: Vec<P> = shapes.iter().map(|shape| shape.placed(&place)).collect();
    shapes.into_iter().chain(placed).collect()
}

/// Checks that the GPU spreads the points over `patches` the CPU spreads,
/// in every strategy and spacing. Whether a candidate is kept compares
/// numbers which the GPU computes a little differently, so a few on the
/// edge may differ, but no more than a few in a thousand.
fn alike<S: Surface + Distributable>(
    gpu: &(wgpu::Device, wgpu::Queue),
    engine: &mut Option<Engine<GpuExecutor>>,
    registry: &NodeRegistry,
    patches: &[S],
) {
    assert!(!patches.is_empty(), "{}", S::NAME);
    // Two groups, so that elements are counted within their group.
    let half = patches.len() / 2;
    let groups = [0, half as u32, patches.len() as u32];
    let ranges = [0..half, half..patches.len()];
    let (min, max) = patches
        .iter()
        .map(Surface::extent)
        .fold((Vec3::MAX, Vec3::MIN), |(min, max), (low, high)| {
            (min.min(low), max.max(high))
        });
    let size = (max - min).max_element().max(1e-3);
    let area: f32 = patches
        .iter()
        .map(|patch| oneiroi_nodes::distribute::measure(patch, Domain::Outline, 2).size)
        .sum();

    let pipeline = probe_pipeline::<S>(&gpu.0, registry);
    for strategy in [Strategy::Random, Strategy::Grid, Strategy::GridRandom] {
        for spacing in [Spacing::Even, Spacing::FollowSurface] {
            let settings = Settings {
                domain: Domain::Outline,
                strategy,
                spacing,
                density: 3000.0 / area,
                seed: 11,
                jitter: 0.7,
            };
            let what = format!("`{}`, {strategy:?}, {spacing:?}", S::NAME);
            if let Some(engine) = engine {
                recipes_alike(engine, registry, patches, &groups, &settings, &what);
            }
            let cpu: HashMap<PointId, _> = distribute(patches, &ranges, &settings)
                .into_iter()
                .map(|point| (point.id, point))
                .collect();
            let gpu = probed(gpu, &pipeline, patches, &groups, &settings);
            let mut only_gpu = 0;
            for point in &gpu {
                let Some(reference) = cpu.get(&point.id) else {
                    only_gpu += 1;
                    continue;
                };
                let frame = oneiroi_nodes::curve::nurbs::MovingFrame::from(reference.frame);
                let off = frame.position.distance(point.position) / size;
                assert!(
                    off < 1e-4,
                    "{what}: {:?} is {off:e} of the size off",
                    point.id
                );
                let turned = frame.normal.distance(point.normal);
                assert!(
                    turned < 1e-3,
                    "{what}: the normal of {:?} turned {turned:e}",
                    point.id
                );
            }
            let only_cpu = cpu.len() + only_gpu - gpu.len();
            let differ = only_gpu + only_cpu;
            assert!(
                differ * 200 <= cpu.len().max(200),
                "{what}: {only_gpu} only on the GPU, {only_cpu} only on the CPU, of {}",
                cpu.len()
            );
            eprintln!("{what}: {} points, {differ} differ", cpu.len());
        }
    }
}

#[test]
fn the_gpu_spreads_the_points_the_cpu_spreads() {
    let Some(gpu) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let mut engine = gpu_engine();

    alike(&gpu, &mut engine, &registry, &placed_examples::<Sphere>());
    alike(&gpu, &mut engine, &registry, &placed_examples::<Torus>());
    alike(&gpu, &mut engine, &registry, &placed_examples::<Cylinder>());
    alike(&gpu, &mut engine, &registry, &placed_examples::<Cone>());
    alike(&gpu, &mut engine, &registry, &placed_examples::<Disk>());
    alike(&gpu, &mut engine, &registry, &placed_examples::<Plane>());
    alike(
        &gpu,
        &mut engine,
        &registry,
        &placed_examples::<NurbsPatch>(),
    );
    alike(
        &gpu,
        &mut engine,
        &registry,
        &placed_examples::<TubePatch>(),
    );
    alike(
        &gpu,
        &mut engine,
        &registry,
        &placed_examples::<SweptPatch>(),
    );
}
