//! What it costs the device to find what is seen of copies of copies of copies: bricks in
//! walls in districts. To measure only, see the design of drawing in the book.
//!
//! `cargo run -p oneiroi-bench --release --bin levels -- <flat|open> <street|roofs|city>`
//!
//! `flat` has a place for each wall, as everything is kept in two levels today. `open` has
//! a third one and opens it for the view first: the districts which are seen are looked
//! for, and then their walls, each of which becomes a place like any other.
//!
//! Drives with `oneiroi-perf run`, see `oneiroi_perf::times`.

use std::fmt::Write;

use glam::{Mat4, Quat, Vec3};
use oneiroi_core::{
    types::{CopyRow, Similarity},
    wgsl::SIMILARITY_WGSL,
};
use oneiroi_perf::times::{Hold, TIMES, Times};
use oneiroi_shaders::{
    BLOCK_CLEARED, BlockArgs, BlockChunks, Sight, block_list_words, cull_blocks,
};

const SIZE: (f32, f32) = (2560.0, 1440.0);
const BRICKS: u32 = 1000;
const WALLS: u32 = 1000;
const DISTRICTS: u32 = 1000;
/// A brick of 25 by 6 by 12 cm, and a wall of 50 by 20 of them.
const BRICK: Vec3 = Vec3::new(0.25, 0.06, 0.12);
const WALL_APART: f32 = 14.0;
const DISTRICT_APART: f32 = 460.0;
/// How many walls a view has room for once they are opened.
const OPENED: u32 = 1 << 18;
const ROOM: u32 = (1 << 19) - 1;
const WARM: usize = 30;
const FRAMES: usize = 200;

/// Behind the shader of blocks, which `cs_open` makes places for.
const OPEN: &str = "
struct Found {
    count: atomic<u32>,
    list: array<u32>,
}

@group(1) @binding(1) var<storage, read_write> parents: Found;
@group(1) @binding(2) var<storage, read_write> opened: array<u32>;

// The districts which can be seen.
@compute @workgroup_size(64)
fn cs_outer(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= DISTRICTS) {
        return;
    }
    let district = row_at(id.x * ROW_WORDS).transform;
    let seen = cluster_seen(cluster_at(clusters[ALL_WALLS], district));
    if (!seen.any) {
        return;
    }
    let at = atomicAdd(&parents.count, 1u);
    parents.list[at] = id.x;
    ask_for((at + 1u) * WALL_CLUSTERS);
}

// 64 walls of a district, and a place for each which can be seen.
@compute @workgroup_size(64)
fn cs_open(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let group = id.x + id.y * WORKGROUPS_PER_ROW;
    let entry = group / WALL_CLUSTERS;
    if (entry >= atomicLoad(&parents.count)) {
        return;
    }
    let number = parents.list[entry];
    let part = group % WALL_CLUSTERS;
    let district = row_at(number * ROW_WORDS).transform;
    if (!cluster_seen(cluster_at(clusters[FIRST_WALLS + part], district)).any) {
        return;
    }
    let wall = part * 64u + lane;
    if (wall >= WALLS) {
        return;
    }
    let t = similarity_then(district, row_at((DISTRICTS + wall) * ROW_WORDS).transform);
    let seen = cluster_seen(cluster_at(clusters[args.clusters], t));
    if (!seen.any) {
        return;
    }
    // What `cs_units` does of places which are there already.
    let at = atomicAdd(&work.units, 1u);
    atomicAdd(&work.bins[bin_of(seen.pixels)], 1u);
    if (at >= OPENED) {
        return;
    }
    work.list[at * 2u] = at;
    work.list[at * 2u + 1u] = bitcast<u32>(seen.pixels);
    let base = at * ROW_WORDS;
    let rotation = bitcast<vec4<u32>>(t.rotation);
    let offset = bitcast<vec3<u32>>(t.offset);
    opened[base] = rotation.x;
    opened[base + 1u] = rotation.y;
    opened[base + 2u] = rotation.z;
    opened[base + 3u] = rotation.w;
    opened[base + 4u] = offset.x;
    opened[base + 5u] = offset.y;
    opened[base + 6u] = offset.z;
    opened[base + 7u] = bitcast<u32>(t.scale);
    opened[base + 8u] = 0u;
    // Its number, which is the same in every frame.
    opened[base + 9u] = number * WALLS + wall;
}
";

#[derive(Clone, Copy, PartialEq)]
enum Kept {
    Flat,
    Open,
}

/// Where something of a square of `count` things `apart` from each other stands.
fn on_a_square(index: u32, count: u32, apart: f32) -> Vec3 {
    let side = (count as f32).sqrt().ceil() as u32;
    let at = Vec3::new((index % side) as f32, 0.0, (index / side) as f32);
    (at - Vec3::new(1.0, 0.0, 1.0) * (side - 1) as f32 * 0.5) * apart
}

/// Walls next to each other look different ways, as around houses.
fn wall(index: u32) -> CopyRow {
    row(
        Quat::from_rotation_y((index % 4) as f32 * std::f32::consts::FRAC_PI_2 + 0.1),
        on_a_square(index, WALLS, WALL_APART),
    )
}

fn district(index: u32) -> CopyRow {
    row(
        Quat::from_rotation_y((index * 7 % 5) as f32 * 0.02),
        on_a_square(index, DISTRICTS, DISTRICT_APART),
    )
}

fn row(rotation: Quat, offset: Vec3) -> CopyRow {
    CopyRow {
        transform: Similarity::new(rotation, 1.0, offset),
        group: 0,
        first: 0,
    }
}

/// The words of a cluster: a sphere around the walls `of`, and the radius of a brick.
fn cluster(of: std::ops::Range<u32>) -> [f32; 8] {
    let centers = || of.clone().map(|index| wall(index).transform.offset);
    let center = centers().sum::<Vec3>() / of.len() as f32;
    let radius = centers().map(|at| at.distance(center)).fold(0.0, f32::max);
    around(center, radius + wall_radius())
}

fn wall_radius() -> f32 {
    Vec3::new(BRICK.x * 50.0, BRICK.y * 20.0, BRICK.z).length() * 0.5
}

fn around(center: Vec3, radius: f32) -> [f32; 8] {
    let [x, y, z] = center.to_array();
    [x, y, z, radius, BRICK.length() * 0.5, 0.0, 0.0, 0.0]
}

fn view(name: &str) -> Option<Mat4> {
    let (eye, to) = match name {
        // Between walls, over many roofs, and all of them.
        "street" => (Vec3::new(7.0, 1.7, 5.0), Vec3::new(200.0, 1.7, 60.0)),
        "roofs" => (Vec3::new(0.0, 60.0, 0.0), Vec3::new(600.0, 0.0, 300.0)),
        "city" => (Vec3::new(9000.0, 6000.0, 9000.0), Vec3::ZERO),
        _ => return None,
    };
    let projection = Mat4::perspective_infinite_reverse_rh(0.8, SIZE.0 / SIZE.1, 0.1);
    Some(projection * Mat4::look_at_rh(eye, to, Vec3::Y))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let kept = match args.first().map(String::as_str) {
        Some("flat") => Some(Kept::Flat),
        Some("open") => Some(Kept::Open),
        _ => None,
    };
    let look = args.get(1).and_then(|name| view(name));
    let (Some(kept), Some(look)) = (kept, look) else {
        eprintln!("usage: levels <flat|open> <street|roofs|city>");
        std::process::exit(2);
    };
    let hold = Hold::asked();
    let bench = Bench::new(kept, look);
    for _ in 0..WARM {
        bench.frame();
    }
    if let Some(hold) = hold {
        hold.draw(|| _ = bench.frame());
        return;
    }
    let mut times = Times {
        device: bench.device_name.clone(),
        ..Times::default()
    };
    for _ in 0..FRAMES {
        let passes = bench.frame();
        times.push(passes.iter().map(|&(name, start, end)| (name, start, end)));
    }
    for label in &times.labels {
        println!("{label}: {:.1} µs", times.length(label).unwrap());
    }
    bench.report();
    if let Some(path) = std::env::var_os(TIMES) {
        times.save(path.as_ref()).expect("the times can be written");
    }
}

struct Step {
    name: &'static str,
    pipeline: wgpu::ComputePipeline,
    groups: Vec<wgpu::BindGroup>,
    /// Workgroups, or the ones the step before asked for.
    fixed: Option<[u32; 2]>,
    asks: usize,
}

struct Bench {
    device: wgpu::Device,
    queue: wgpu::Queue,
    device_name: String,
    steps: Vec<Step>,
    next: [wgpu::Buffer; 3],
    work: wgpu::Buffer,
    parents: wgpu::Buffer,
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
}

impl Bench {
    fn new(kept: Kept, view: Mat4) -> Self {
        let (device, queue, device_name) = device();
        let chunks = BlockChunks::of(BRICKS);
        assert_eq!(chunks.count, 1);
        // Of the block, its chunk, all walls of a district and 64 of them each.
        let clusters_each = BRICKS.div_ceil(64);
        let mut clusters = vec![around(Vec3::ZERO, wall_radius()); clusters_each as usize + 1];
        clusters.push(cluster(0..WALLS));
        let parts = (0..WALLS).step_by(64);
        clusters.extend(parts.map(|first| cluster(first..(first + 64).min(WALLS))));

        let districts: Vec<CopyRow> = (0..DISTRICTS).map(district).collect();
        let walls: Vec<CopyRow> = (0..WALLS).map(wall).collect();
        let mut rows: Vec<CopyRow> = match kept {
            Kept::Flat => {
                let of = |district: &CopyRow| {
                    let district = *district;
                    walls.iter().map(move |wall| district.put(wall))
                };
                districts.iter().flat_map(of).collect()
            }
            Kept::Open => districts.iter().chain(&walls).copied().collect(),
        };
        let places = rows.len() as u32;
        // The bricks: none of the steps here reads them.
        rows.extend((0..BRICKS).map(|_| row(Quat::IDENTITY, Vec3::ZERO)));
        println!("{} rows, {} bytes", rows.len(), rows.len() * 40);
        let units = match kept {
            Kept::Flat => places,
            Kept::Open => OPENED,
        };
        let args = BlockArgs {
            view_projection: view.to_cols_array_2d(),
            sight: Sight::of(view),
            grid_scales: [-1.0; 3],
            most_looked_at: ROOM,
            viewport: SIZE.into(),
            min_pixels: 0.0,
            thin_pixels: 6.0,
            rows_offset: places * 10,
            rows: BRICKS,
            places_offset: 0,
            room: ROOM,
            slots: 1,
            vertices: 0,
            units,
            clusters: clusters_each,
            chunks,
            _padding: [0; 3],
        };
        let mut wgsl = cull_blocks().unwrap();
        let _ = write!(
            wgsl,
            "{}
const DISTRICTS: u32 = {DISTRICTS}u;
const WALLS: u32 = {WALLS}u;
const WALL_CLUSTERS: u32 = {}u;
const ALL_WALLS: u32 = {}u;
const FIRST_WALLS: u32 = {}u;
const OPENED: u32 = {OPENED}u;
{OPEN}",
            match wgsl.contains("fn similarity_then") {
                true => "",
                false => SIMILARITY_WGSL,
            },
            WALLS.div_ceil(64),
            clusters_each + 1,
            clusters_each + 2,
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("levels"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let filled = |bytes: &[u8], usage| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: bytes.len() as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buffer, 0, bytes);
            buffer
        };
        let empty = |words: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: words * 4,
                usage: usage
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let none = wgpu::BufferUsages::empty();
        let rows = filled(bytemuck::cast_slice(&rows), wgpu::BufferUsages::STORAGE);
        let args = filled(bytemuck::bytes_of(&args), wgpu::BufferUsages::UNIFORM);
        let clusters = filled(bytemuck::cast_slice(&clusters), wgpu::BufferUsages::STORAGE);
        let work = empty(BLOCK_CLEARED + block_list_words(units, ROOM), none);
        let parents = empty(1 + u64::from(DISTRICTS), none);
        let opened = empty(u64::from(OPENED) * 10, none);
        let next = std::array::from_fn(|_| empty(3, wgpu::BufferUsages::INDIRECT));

        let step = |name, entry, group0: &[u32], group1: &[u32], fixed, asks: usize| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let bound = [
                [&rows, &args, &rows, &rows, &rows, &work, &clusters],
                [&next[asks], &parents, &opened, &rows, &rows, &rows, &rows],
            ];
            let group = |index: usize, bindings: &[u32]| {
                let entries: Vec<_> = bindings
                    .iter()
                    .map(|&binding| wgpu::BindGroupEntry {
                        binding,
                        resource: bound[index][binding as usize].as_entire_binding(),
                    })
                    .collect();
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipeline.get_bind_group_layout(index as u32),
                    entries: &entries,
                })
            };
            let mut groups = vec![group(0, group0)];
            if !group1.is_empty() {
                groups.push(group(1, group1));
            }
            Step {
                name,
                groups,
                pipeline,
                fixed,
                asks,
            }
        };
        let wrapped = |count: u32| {
            let groups = count.div_ceil(64);
            let each = oneiroi_shaders::WORKGROUPS_PER_ROW;
            Some([groups.min(each), groups.div_ceil(each)])
        };
        let steps = match kept {
            Kept::Flat => vec![step(
                "Units",
                "cs_units",
                &[0, 1, 5, 6],
                &[],
                wrapped(units),
                0,
            )],
            Kept::Open => vec![
                step(
                    "Outer",
                    "cs_outer",
                    &[0, 1, 6],
                    &[0, 1],
                    wrapped(DISTRICTS),
                    0,
                ),
                step("Open", "cs_open", &[0, 1, 5, 6], &[1, 2], None, 1),
            ],
        };
        let count = steps.len() as u32 * 2;
        Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: None,
                ty: wgpu::QueryType::Timestamp,
                count,
            }),
            resolved: device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(count) * 8,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            device,
            queue,
            device_name,
            steps,
            next,
            work,
            parents,
        }
    }

    /// The passes of a frame, in µs.
    fn frame(&self) -> Vec<(&'static str, f64, f64)> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.work, 0, Some(BLOCK_CLEARED * 4));
        encoder.clear_buffer(&self.parents, 0, Some(4));
        for next in &self.next {
            encoder.clear_buffer(next, 0, None);
        }
        for (index, step) in self.steps.iter().enumerate() {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(step.name),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &self.queries,
                    beginning_of_pass_write_index: Some(index as u32 * 2),
                    end_of_pass_write_index: Some(index as u32 * 2 + 1),
                }),
            });
            pass.set_pipeline(&step.pipeline);
            for (group, bound) in step.groups.iter().enumerate() {
                pass.set_bind_group(group as u32, bound, &[]);
            }
            match step.fixed {
                Some([x, y]) => pass.dispatch_workgroups(x, y, 1),
                None => pass.dispatch_workgroups_indirect(&self.next[step.asks - 1], 0),
            }
        }
        let count = self.steps.len() as u32 * 2;
        encoder.resolve_query_set(&self.queries, 0..count, &self.resolved, 0);
        self.queue.submit([encoder.finish()]);
        let words = self.read(&self.resolved);
        let ticks: Vec<u64> = words
            .as_chunks::<2>()
            .0
            .iter()
            .map(|at| u64::from(at[0]) | u64::from(at[1]) << 32)
            .collect();
        let us =
            |at: u64| (at - ticks[0]) as f64 * f64::from(self.queue.get_timestamp_period()) / 1e3;
        let steps = self.steps.iter().zip(ticks.as_chunks::<2>().0);
        steps
            .map(|(step, at)| (step.name, us(at[0]), us(at[1])))
            .collect()
    }

    fn report(&self) {
        let units = self.read(&self.work)[2];
        println!("{units} units are seen");
        if self.steps.len() > 1 {
            let districts = self.read(&self.parents)[0];
            println!("{districts} districts are seen, room for {OPENED} walls");
        }
    }

    fn read(&self, buffer: &wgpu::Buffer) -> Vec<u32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: buffer.size().min(4096),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, staging.size());
        self.queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap())
    }
}

/// A device and its name.
fn device() -> (wgpu::Device, wgpu::Queue, String) {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = oneiroi_wgpu::instance_backends();
    descriptor.flags = oneiroi_wgpu::instance_flags();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("a graphics adapter");
    let info = adapter.get_info();
    println!("{} ({:?}, {})", info.name, info.backend, info.driver_info);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .expect("a device with timestamps");
    (device, queue, format!("{} {:?}", info.name, info.backend))
}
