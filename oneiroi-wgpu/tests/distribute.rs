//! The GPU spreads the same points over every surface as the CPU, which is
//! the reference: the same cells of the same trees hold points, and those
//! are in the same places.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use std::collections::HashMap;

use glam::{Mat3, Quat, Vec3};
use oneiroi_core::{
    node::NodeRegistry,
    shader::{DISTRIBUTE_PROBE_WORDS, probe_distribute},
};
use oneiroi_nodes::{
    curve::{SweptPatch, TubePatch},
    distribute::{Distributable, Domain, PointId, Settings, Spacing, Strategy, distribute},
    instance::{Placeable, Placement},
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    surface::Surface,
};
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

/// A point the GPU spread: where it is in its tree, its position and its
/// normal.
struct Probed {
    id: PointId,
    position: Vec3,
    normal: Vec3,
}

const CAPACITY: u32 = 1 << 16;

fn probed<S: Surface + Distributable>(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    registry: &NodeRegistry,
    patches: &[S],
    groups: &[u32],
    settings: &Settings,
) -> Vec<Probed> {
    let drawable = registry
        .drawable(&<S as oneiroi_core::types::DataType>::INFO)
        .expect("every surface can be drawn");
    let wgsl = probe_distribute(drawable).unwrap_or_else(|error| panic!("{error}"));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(S::NAME),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(S::NAME),
        layout: None,
        module: &module,
        entry_point: Some("cs_probe"),
        compilation_options: Default::default(),
        cache: None,
    });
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
        pass.set_pipeline(&pipeline);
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
            let cpu: HashMap<PointId, _> = distribute(patches, &ranges, &settings)
                .into_iter()
                .map(|point| (point.id, point))
                .collect();
            let gpu = probed(gpu, registry, patches, &groups, &settings);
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

    alike(&gpu, &registry, &placed_examples::<Sphere>());
    alike(&gpu, &registry, &placed_examples::<Torus>());
    alike(&gpu, &registry, &placed_examples::<Cylinder>());
    alike(&gpu, &registry, &placed_examples::<Cone>());
    alike(&gpu, &registry, &placed_examples::<Disk>());
    alike(&gpu, &registry, &placed_examples::<Plane>());
    alike(&gpu, &registry, &placed_examples::<NurbsPatch>());
    alike(&gpu, &registry, &placed_examples::<TubePatch>());
    alike(&gpu, &registry, &placed_examples::<SweptPatch>());
}
