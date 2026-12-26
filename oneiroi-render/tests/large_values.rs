//! Values which are larger than what a device binds at once are drawn as well.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

#[path = "../../oneiroi-wgpu/tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use glam::{Affine3A, Mat4, Quat, Vec3};
use oneiroi_core::{
    key::ContentKey,
    node::NodeRegistry,
    store::Store,
    types::{ReferenceRow, ReferenceTotal, Similarity},
};
use oneiroi_nodes::{primitive::dim3::Plane, reference::Shape};
use oneiroi_render::Renderer;
use oneiroi_shaders::LodColors;
use oneiroi_wgpu::{
    AutoDetail, DrawView, GpuExecutor, References,
    items::{DrawItem, Placed, ShapeSummary},
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Rows of pixels are aligned as copying them needs it.
const SIZE: (u32, u32) = (256, 128);

/// One with the limits every device has.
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

fn row(offset: Vec3) -> ReferenceRow {
    let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
    row.transform = Similarity {
        rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).into(),
        offset,
        scale: 1.0,
    };
    row
}

/// Squares at `rows`: in how many views they are drawn, and the picture.
fn draw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rows: &[ReferenceRow],
    total: ReferenceTotal,
) -> (usize, Vec<[u8; 4]>) {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = *registry.drawable(&Plane::REFERENCES).unwrap();

    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(2.0, 2.0)]);
    let key = |name| ContentKey::derive(name, 0, &[]);
    let of_shape = (key("shape"), key("groups"));
    let mut store = Store::default();
    store.insert(of_shape.0, &shape);
    store.insert(of_shape.1, &[]);
    store.insert(key("rows"), bytemuck::cast_slice(rows));
    store.insert(key("total"), &total.words());
    let mut gpu = GpuExecutor::new(device.clone(), queue.clone());
    gpu.sync(&mut store);

    let summary = Arc::new(ShapeSummary::new(&drawable, of_shape, &shape, &[]).unwrap());
    let item = DrawItem {
        key: key("rows"),
        drawable,
        shape: Some(of_shape),
        total: Some(key("total")),
        source: None,
        material: None,
    };
    let placed = Placed::of(&store, &gpu, &[item], Some(&summary)).expect("all of it is there");
    let shards: Vec<Placed> = placed.shards().collect();

    let view = DrawView {
        view_projection: Mat4::perspective_infinite_reverse_rh(0.8, 2.0, 0.1)
            * Mat4::look_at_rh(Vec3::Z * 9.0, Vec3::ZERO, Vec3::Y),
        world: Affine3A::IDENTITY,
        light: Vec3::new(0.3, 1.0, 0.5),
        color: Vec3::new(0.8, 0.7, 0.6),
        rings: 1,
        sides: 1,
        auto: Some(AutoDetail {
            error: 1.0,
            max_detail_level: 6,
            viewport: (SIZE.0 as f32, SIZE.1 as f32),
            colors: LodColors::Shaded,
            count: false,
        }),
    };
    let mut renderer = Renderer::new(device, FORMAT);
    renderer.look_from(device, queue, SIZE, view.view_projection, None);
    // Until everything is compiled, and then until clusters are used as well.
    for _ in 0..3 {
        renderer.stage.clear();
        for (index, shard) in shards.iter().enumerate() {
            let source = shard.source();
            renderer
                .stage
                .prepare_view(index, device, queue, SIZE, &shard.drawable, source, &view);
        }
        renderer.stage.wait_for_pipelines();
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE.0 * SIZE.1 * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let target = texture.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &target,
            resolve_target: None,
            ops: Default::default(),
            depth_slice: None,
        })],
        ..Default::default()
    });
    renderer.render_all(&mut encoder, &target, None);
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE.0 * 4),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let errors = renderer.stage.errors();
    assert!(errors.is_empty(), "{errors:?}");
    let pixels = bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap());
    (shards.len(), pixels)
}

/// More references than one binding holds: the first and the last one, and those on both
/// sides of where they are split, are there once each, and nothing else is.
#[test]
fn references_which_do_not_fit_into_a_binding_are_all_drawn() {
    let Some((device, queue)) = device() else {
        return;
    };
    let most = References::MOST as usize;
    let bytes = (most + 100) * size_of::<ReferenceRow>();
    assert!(bytes as u64 > device.limits().max_storage_buffer_binding_size);
    let mut rows = vec![row(Vec3::Z * 100.0); most + 100];
    let seen = [0, most - 1, most, most + 99];
    for (at, index) in seen.into_iter().enumerate() {
        rows[index] = row(Vec3::X * (at as f32 * 3.0 - 4.5));
    }
    let (views, picture) = draw(&device, &queue, &rows, ReferenceTotal::default());
    assert_eq!(views, 2);
    let few = seen.map(|index| rows[index]);
    let (views, expected) = draw(&device, &queue, &few, ReferenceTotal::default());
    assert_eq!(views, 1);
    let covered = expected.iter().filter(|pixel| pixel[..3] != [0; 3]).count();
    assert!(covered > 1000, "{covered} pixels are covered");
    assert!(picture == expected);
}

/// As many references as places of a block are few rows: one view draws them, from the first
/// place to the last.
#[test]
fn many_places_are_drawn_in_one_view() {
    let Some((device, queue)) = device() else {
        return;
    };
    // More references than an `f32` counts, where a place is off by one if it is rounded.
    const BLOCK: usize = 3000;
    const PLACES: usize = 10_000;
    let mut rows = vec![row(Vec3::Z * 100.0); PLACES + BLOCK];
    let seen = [0, 5591, 5592, PLACES - 1];
    for (at, place) in seen.into_iter().enumerate() {
        // Moved only, or it would turn its block as well.
        rows[place] = row(Vec3::X * (at as f32 * 3.0 - 4.5));
        rows[place].transform.rotation = Quat::IDENTITY.into();
    }
    // One of each block can be seen, the last.
    for row in &mut rows[PLACES..] {
        *row = self::row(Vec3::ZERO);
        row.transform.scale = 0.0;
    }
    rows[PLACES + BLOCK - 1] = row(Vec3::ZERO);
    let total = ReferenceTotal {
        places: PLACES as u32,
        block_rows: BLOCK as u32,
        ..Default::default()
    };
    let (views, picture) = draw(&device, &queue, &rows, total);
    assert_eq!(views, 1);
    let few: Vec<ReferenceRow> = (0..seen.len())
        .map(|at| row(Vec3::X * (at as f32 * 3.0 - 4.5)))
        .collect();
    let (_, expected) = draw(&device, &queue, &few, ReferenceTotal::default());
    let covered = expected.iter().filter(|pixel| pixel[..3] != [0; 3]).count();
    assert!(covered > 1000, "{covered} pixels are covered");
    assert!(picture == expected);
}
