//! Every surface computes its points on the GPU, where it is drawn, as it
//! does on the CPU, where it is meshed: positions and normals, at the
//! edges, poles and seams of its patches as well.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use glam::{Mat3, Quat, Vec2, Vec3};
use oneiroi_core::node::NodeRegistry;
use oneiroi_nodes::{
    curve::{SweptPatch, TubePatch},
    instance::{Placeable, Placement},
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    surface::Surface,
};
use oneiroi_wgpu::shader::probe_surface;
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

const STEPS: u32 = 12;

/// The points of `patches` at a grid of `STEPS` both ways, computed by the
/// GPU: positions, normals and where they are in meters.
fn probed<S: Surface>(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    registry: &NodeRegistry,
    patches: &[S],
) -> Vec<(Vec3, Vec3, Vec2)> {
    let drawable = registry
        .drawable(&S::INFO)
        .expect("every surface can be drawn");
    let wgsl = probe_surface(drawable).unwrap_or_else(|error| panic!("{error}"));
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
    let points = patches.len() as u32 * (STEPS + 1) * (STEPS + 1);
    let page = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("patches"),
        contents: bytemuck::cast_slice(patches),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let args = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("args"),
        contents: bytemuck::cast_slice(&[0, patches.len() as u32, STEPS, 0]),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let size = points as u64 * 8 * 4;
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probed"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: page.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: args.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: out.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(points.div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let words: Vec<f32> =
        bytemuck::pod_collect_to_vec(&readback.slice(..).get_mapped_range().unwrap()[..]);
    words
        .chunks(8)
        .map(|point| {
            (
                Vec3::new(point[0], point[1], point[2]),
                Vec3::new(point[3], point[4], point[5]),
                Vec2::new(point[6], point[7]),
            )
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

/// Checks that the GPU computes the points of `patches` the CPU computes.
fn alike<S: Surface>(gpu: &(wgpu::Device, wgpu::Queue), registry: &NodeRegistry, patches: &[S]) {
    assert!(!patches.is_empty(), "{}", S::NAME);
    let probed = probed(gpu, registry, patches);
    let mut worst = (0.0f32, 0.0f32);
    for (index, patch) in patches.iter().enumerate() {
        let (min, max) = patch.extent();
        let size = (max - min).max_element().max(1e-3);
        for i in 0..=STEPS {
            for j in 0..=STEPS {
                let (u, v) = (i as f32 / STEPS as f32, j as f32 / STEPS as f32);
                let (point, normal) = patch.point(u, v);
                let at = (index as u32 * (STEPS + 1) + i) * (STEPS + 1) + j;
                let (gpu_point, gpu_normal, gpu_meters) = probed[at as usize];
                let what = format!("`{}`, patch {index} at {u} {v}", S::NAME);
                let off = point.distance(gpu_point) / size;
                assert!(
                    off < 1e-4,
                    "{what}: {gpu_point} on the GPU, {point} on the CPU"
                );
                let turned = normal.distance(gpu_normal);
                assert!(
                    turned < 1e-3,
                    "{what}: the normal is {gpu_normal} on the GPU, {normal} on the CPU"
                );
                let meters = patch.meters(u, v);
                let apart = meters.distance(gpu_meters) / meters.length().max(1.0);
                assert!(
                    apart < 1e-4,
                    "{what}: {gpu_meters} meters on the GPU, {meters} on the CPU"
                );
                worst = (worst.0.max(off), worst.1.max(turned));
            }
        }
    }
    eprintln!(
        "`{}`: {} patches, worst {:e} of their size apart, normals {:e}",
        S::NAME,
        patches.len(),
        worst.0,
        worst.1
    );
}

#[test]
fn the_gpu_computes_the_points_the_cpu_computes() {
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
