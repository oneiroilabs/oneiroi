//! The LOD prepass looks at every piece with an invocation for each of its
//! points, side by side. What it finds has to be what looking at the
//! piece one point after the other finds, `lod_look`, which is what
//! decides how patches are cut: how fine each piece is drawn, whether it is
//! seen at all and whether it faces away. And what is drawn like that has
//! to be as close to the surface as was asked for.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use glam::{Mat4, Vec2, Vec3};
use oneiroi_core::node::NodeRegistry;
use oneiroi_nodes::{
    curve::TubePatch,
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Plane, PrimitivePose, Sphere, Torus},
    reference::Placeable,
    surface::Surface,
};
use oneiroi_shaders::{
    LOD_LOOK_ARGS, LOD_RECORD_WORDS, LOD_SORT_ARGS, LOD_SPLIT_ARGS, LOD_STATE_WORDS,
    LOD_VIEWS_WORDS, LodArgs, LodMethod, LodShader, MAX_DETAIL_LEVEL, draw_lod, eye_of,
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

/// Appended to the prepass: `lod_look` of every record, one invocation
/// each, in words of `REFERENCE_WORDS`: how fine, then whether it is
/// hidden (1) and whether it faces away (2).
const BASELINE: &str = "
@group(0) @binding(11) var<storage, read_write> baseline: array<u32>;

@compute @workgroup_size(64)
fn cs_baseline(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = (group.x + group.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    if (index >= lod_records_used()) {
        return;
    }
    let record = lod_record_of(index);
    let out = record * 7u;
    if (lod_records[record * LOD_RECORD_WORDS] == LOD_EMPTY) {
        baseline[out + 6u] = LOD_EMPTY;
        return;
    }
    let look = lod_look(lod_record_sub(record));
    baseline[out] = bitcast<u32>(look.lod.along.x);
    baseline[out + 1u] = bitcast<u32>(look.lod.along.y);
    baseline[out + 2u] = bitcast<u32>(look.lod.across.x);
    baseline[out + 3u] = bitcast<u32>(look.lod.across.y);
    baseline[out + 4u] = bitcast<u32>(look.lod.inside.x);
    baseline[out + 5u] = bitcast<u32>(look.lod.inside.y);
    baseline[out + 6u] = u32(look.hidden) | (u32(look.turned_away) << 1u);
}
";

const REFERENCE_WORDS: usize = 7;

/// What a record was never written: `cs_baseline` did not get to it.
const UNTOUCHED: u32 = 0xffff_fffe;
const EMPTY: u32 = u32::MAX;
const NO_BUCKET: u32 = u32::MAX;

const WIDTH: f32 = 1024.0;
const HEIGHT: f32 = 768.0;

/// How often each case came up, so that the comparisons cover them.
#[derive(Debug, Default)]
struct Seen {
    pieces: usize,
    cut: usize,
    hidden: usize,
    /// Whether it is hidden does not depend on rounding.
    sure: usize,
    turned_away: usize,
    drawn: usize,
    /// Drawn, and no finer than it has to be.
    close: usize,
    mirrored: usize,
    /// Drawn further off than asked for, too small for more triangles.
    tight: usize,
    /// The most steps any which is drawn has across.
    most_across: f32,
}

/// `LOD_MIRRORED` of the shaders.
const MIRRORED: u32 = 1 << 24;

/// How many times further off than asked for something may be drawn: how it
/// bends along and how it bends across are each held to that, and add up.
const MOST_OFF: f32 = 2.5;

/// What gets no finer the tighter it is: a circle with a radius of so many
/// pixels, see `lod_most_steps` of the shaders.
const TIGHTEST: f32 = 16.0;

/// How far a piece is off where it is drawn, in pixels, at most: the
/// triangles of its record against the surface at the same place of it,
/// measured the way `lod_scale` does. Like `lod_uv` and `lod_morph` place
/// them. They turn against the clock seen from where the surface
/// faces, once those of a mirrored piece are turned over. Triangles with a
/// side of up to `small` pixels may be off as far as they like and are not
/// taken in. Also gives how many there were of those.
fn drawn_off<S: Surface>(args: &LodArgs, patch: &S, record: &[u32], small: f32) -> (f32, usize) {
    let detail_level = |factor: f32| (factor.max(1.0).log2().ceil() as u32).min(MAX_DETAIL_LEVEL);
    let morph = |index: u32, grid: u32, factor: f32| {
        let detail_level = detail_level(factor).min(grid);
        let shift = grid - detail_level;
        let k = (index + ((1 << shift) >> 1)) >> shift;
        let steps = (1u32 << detail_level) as f32;
        let place = k as f32 / steps;
        if k.is_multiple_of(2) {
            return place;
        }
        let coarser = steps * 0.5;
        let slid = ((factor - coarser) / coarser).clamp(0.0, 1.0);
        place - (1.0 - slid) / steps
    };
    let lod: Vec<f32> = record[2..8]
        .iter()
        .map(|word| f32::from_bits(*word))
        .collect();
    let detail_levels = (detail_level(lod[4]), detail_level(lod[5]));
    let cells = (1u32 << detail_levels.0, 1u32 << detail_levels.1);
    let vertex = |x: u32, y: u32| {
        let along = match y {
            0 => lod[0],
            _ if y == cells.1 => lod[1],
            _ => lod[4],
        };
        let across = match x {
            0 => lod[2],
            _ if x == cells.0 => lod[3],
            _ => lod[5],
        };
        (
            morph(x, detail_levels.0, along),
            morph(y, detail_levels.1, across),
        )
    };
    let sub = record[1];
    let cut = |at: f32, place: u32, cuts: u32| (place as f32 + at) / (1u32 << cuts) as f32;
    let point = |(u, v): (f32, f32)| {
        let u = cut(u, sub & 0xff, (sub >> 16) & 0xf);
        let v = cut(v, (sub >> 8) & 0xff, (sub >> 20) & 0xf);
        patch.point(u, v)
    };
    let rows = Mat4::from_cols_array_2d(&args.view_projection).transpose();
    let scale = |at: Vec3| {
        let depth = rows.w_axis.dot(at.extend(1.0)).max(1e-4);
        rows.y_axis.truncate().length() * 0.5 * args.viewport[1] / depth
    };
    let mirrored = sub & MIRRORED != 0;
    let (mut largest, mut turn, mut left_out) = (0.0f32, 0.0f32, 0);
    // Some of the cells of fine ones, the first and the last among them.
    let some = |cells: u32| {
        (0..cells).filter(move |cell| cell % (cells / 8).max(1) == 0 || cell + 1 == cells)
    };
    for x in some(cells.0) {
        for y in some(cells.1) {
            // Next to an edge with fewer steps than the inside what is
            // drawn slides along the surface, but is not off it.
            let rim = x == 0 || y == 0 || x + 1 == cells.0 || y + 1 == cells.1;
            let corners =
                [(x, y), (x, y + 1), (x + 1, y), (x + 1, y + 1)].map(|(x, y)| vertex(x, y));
            // The sides and the middle of both triangles.
            for (a, b, c) in [
                (0.5, 0.5, 0.0),
                (0.5, 0.0, 0.5),
                (0.0, 0.5, 0.5),
                (1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0),
            ] {
                for [i, j, k] in [[0, 1, 2], [1, 3, 2]] {
                    let (i, j, k) = (corners[i], corners[j], corners[k]);
                    // At the pole of a sphere two corners are one point,
                    // whose place around it says nothing.
                    let corner_lengths =
                        [(i, j), (j, k), (k, i)].map(|(a, b)| point(a).0.distance(point(b).0));
                    if corner_lengths.iter().any(|side| *side < 1e-5) {
                        continue;
                    }
                    let uv = (i.0 * a + j.0 * b + k.0 * c, i.1 * a + j.1 * b + k.1 * c);
                    let drawn = point(i).0 * a + point(j).0 * b + point(k).0 * c;
                    let (there, normal) = point(uv);
                    let sides = (point(j).0 - point(i).0, point(k).0 - point(i).0);
                    turn += sides.0.cross(sides.1).dot(normal);
                    let off = drawn - there;
                    let off = match rim {
                        true => off.dot(normal).abs(),
                        false => off.length(),
                    };
                    let longest = (corner_lengths.into_iter()).fold(0.0, f32::max) * scale(there);
                    if longest <= small && off * scale(there) > MOST_OFF * args.error {
                        left_out += 1;
                    } else {
                        largest = largest.max(off * scale(there));
                    }
                }
            }
        }
    }
    // An edge which is a point takes the steps of the inside, so that every
    // cell has the normal and the texture of where it goes around it.
    let edges = [
        ([(0.0, 0.0), (0.5, 0.0), (1.0, 0.0)], lod[0], lod[4]),
        ([(0.0, 1.0), (0.5, 1.0), (1.0, 1.0)], lod[1], lod[4]),
        ([(0.0, 0.0), (0.0, 0.5), (0.0, 1.0)], lod[2], lod[5]),
        ([(1.0, 0.0), (1.0, 0.5), (1.0, 1.0)], lod[3], lod[5]),
    ];
    for (line, steps, inside) in edges {
        let [a, b, c] = line.map(|uv| point(uv).0);
        if a.distance(b).max(b.distance(c)) < 1e-6 {
            assert_eq!(steps, inside, "the steps of an edge which is a point");
        }
    }
    assert_eq!(turn < 0.0, mirrored, "triangles turn by {turn}");
    (largest, left_out)
}

/// How far apart two ways to add up `a - 2 b + c` of three points can be: a few times the
/// distance from a coordinate between 2 and 4 to the next number.
const ROUNDING: f32 = 1e-6;

/// The most pixels a unit is anywhere on a piece, as `lod_scale`.
fn closest<S: Surface>(args: &LodArgs, patch: &S, sub: u32) -> f32 {
    let rows = Mat4::from_cols_array_2d(&args.view_projection).transpose();
    let cut =
        |at: u32, place: u32, cuts: u32| (place as f32 + at as f32 * 0.25) / (1u32 << cuts) as f32;
    let depth = (0..25)
        .map(|k| {
            let u = cut(k % 5, sub & 0xff, (sub >> 16) & 0xf);
            let v = cut(k / 5, (sub >> 8) & 0xff, (sub >> 20) & 0xf);
            rows.w_axis.dot(patch.point(u, v).0.extend(1.0))
        })
        .fold(f32::INFINITY, f32::min);
    rows.y_axis.truncate().length() * 0.5 * args.viewport[1] / depth.max(1e-4)
}

/// Whether all points a piece is looked at are beyond the same side of what
/// the camera sees, as `lod_beyond` finds out, worked out here. `None`
/// where a point is so close to a side that rounding decides.
fn is_hidden<S: Surface>(args: &LodArgs, patch: &S, sub: u32) -> Option<bool> {
    let view_projection = Mat4::from_cols_array_2d(&args.view_projection);
    let cut = |at: f32, place: u32, cuts: u32| (place as f32 + at) / (1u32 << cuts) as f32;
    // How far the point which is least beyond each side is beyond it.
    let mut least = [f32::INFINITY; 5];
    for (row, step) in (0..3).flat_map(|row| (0..5).map(move |step| (row, step))) {
        for (u, v) in [
            (step as f32 / 4.0, row as f32 / 2.0),
            (row as f32 / 2.0, step as f32 / 4.0),
        ] {
            let u = cut(u, sub & 0xff, (sub >> 16) & 0xf);
            let v = cut(v, (sub >> 8) & 0xff, (sub >> 20) & 0xf);
            let clip = view_projection * patch.point(u, v).0.extend(1.0);
            let reach = clip.w * 1.5;
            let beyond = [
                -clip.x - reach,
                clip.x - reach,
                -clip.y - reach,
                clip.y - reach,
                -clip.w,
            ];
            for (least, beyond) in least.iter_mut().zip(beyond) {
                *least = least.min(beyond);
            }
        }
    }
    let largest = least.into_iter().fold(f32::NEG_INFINITY, f32::max);
    (largest.abs() > 1e-4).then_some(largest > 0.0)
}

fn storage(device: &wgpu::Device, label: &str, words: &[u32]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(words),
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
    })
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer) -> Vec<u32> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: buffer.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &readback, 0, buffer.size());
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::pod_collect_to_vec(&readback.slice(..).get_mapped_range().unwrap()[..])
}

fn compute_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The steps of the prepass, then `cs_baseline`, in the order they run.
const STEPS: [&str; 5] = [
    "cs_split_args",
    "cs_split",
    "cs_split_done",
    "cs_look",
    "cs_baseline",
];

/// The prepass of a surface type with `cs_baseline` appended, built once
/// and run from every camera. WARP compiles every new pipeline again the
/// first time it runs, which took about 10 s a camera, so they share it.
struct Prepass {
    layout: wgpu::BindGroupLayout,
    /// Those of [`STEPS`], in that order.
    pipelines: Vec<wgpu::ComputePipeline>,
}

impl Prepass {
    fn new<S: Surface>(device: &wgpu::Device, registry: &NodeRegistry) -> Self {
        let drawable = registry
            .drawable(&S::INFO)
            .expect("every surface can be drawn");
        let LodShader { prepass_alone, .. } =
            draw_lod(drawable, LodMethod::VertexPulling).unwrap_or_else(|error| panic!("{error}"));
        let wgsl = format!("{prepass_alone}\n{BASELINE}");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(S::NAME),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let mut entries = vec![
            compute_entry(0, true),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ];
        entries.extend((7..=11).map(|binding| compute_entry(binding, false)));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = STEPS
            .iter()
            .map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        Self { layout, pipelines }
    }

    fn step(&self, entry: &str) -> &wgpu::ComputePipeline {
        let index = STEPS
            .iter()
            .position(|step| *step == entry)
            .unwrap_or_else(|| panic!("`{entry}` is a step"));
        &self.pipelines[index]
    }
}

/// The prepass of `patches` through `cs_look`, from where `eye` looks at
/// `target`, against `lod_look` of each record.
fn compare<S: Surface>(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    prepass: &Prepass,
    patches: &[S],
    (eye, target): (Vec3, Vec3),
    seen: &mut Seen,
) {
    let count = patches.len() as u32;
    let max_split = LodShader::MAX_SPLIT;
    let split_capacity = count * (max_split * max_split - 1);
    let records = (count + split_capacity) as usize;
    let projection = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH / HEIGHT, 0.01);
    let view_projection = projection * Mat4::look_at_rh(eye, target, Vec3::Y);
    let args = LodArgs {
        view_projection: view_projection.to_cols_array_2d(),
        light: [0.0, 1.0, 0.0, 0.0],
        color: [1.0; 4],
        eye: eye_of(view_projection),
        world: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        viewport: [WIDTH, HEIGHT],
        error: 0.25,
        offset: 0,
        max_detail_level: MAX_DETAIL_LEVEL,
        debug: 0,
        patches: count,
        capacity: count,
        split_capacity,
        max_split,
        slices: 0,
        draw_batches: 1,
        mirrored: 0,
        _padding: [0; 3],
    };
    let page = storage(device, "page", bytemuck::cast_slice(patches));
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("args"),
        contents: bytemuck::bytes_of(&args),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let record_buffer = storage(
        device,
        "records",
        &vec![0; records * LOD_RECORD_WORDS as usize],
    );
    let order = storage(device, "order", &vec![0; records]);
    let state = storage(device, "state", &vec![0; LOD_STATE_WORDS as usize]);
    let views = storage(device, "views", &[0; LOD_VIEWS_WORDS as usize]);
    let baseline = storage(
        device,
        "baseline",
        &vec![UNTOUCHED; records * REFERENCE_WORDS],
    );
    let dispatch = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("dispatch"),
        size: LOD_VIEWS_WORDS * 4,
        usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &prepass.layout,
        entries: &[
            (0, &page),
            (1, &uniform),
            (7, &record_buffer),
            (8, &order),
            (9, &state),
            (10, &views),
            (11, &baseline),
        ]
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        }),
    });

    let mut encoder = device.create_command_encoder(&Default::default());
    let step = |encoder: &mut wgpu::CommandEncoder, entry: &str, indirect: Option<u64>| {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(prepass.step(entry));
        pass.set_bind_group(0, &bind_group, &[]);
        match indirect {
            Some(at) => pass.dispatch_workgroups_indirect(&dispatch, at * 4),
            None => pass.dispatch_workgroups(1, 1, 1),
        }
    };
    step(&mut encoder, "cs_split_args", None);
    encoder.copy_buffer_to_buffer(&views, 0, &dispatch, 0, LOD_VIEWS_WORDS * 4);
    step(&mut encoder, "cs_split", Some(LOD_SPLIT_ARGS));
    step(&mut encoder, "cs_split_done", None);
    encoder.copy_buffer_to_buffer(&views, 0, &dispatch, 0, LOD_VIEWS_WORDS * 4);
    step(&mut encoder, "cs_look", Some(LOD_LOOK_ARGS));
    step(&mut encoder, "cs_baseline", Some(LOD_SORT_ARGS));
    queue.submit([encoder.finish()]);

    let found = read(device, queue, &record_buffer);
    let wanted = read(device, queue, &baseline);
    for record in 0..records {
        let want = &wanted[record * REFERENCE_WORDS..][..REFERENCE_WORDS];
        let flags = want[6];
        if flags == UNTOUCHED || flags == EMPTY {
            continue;
        }
        let got = &found[record * LOD_RECORD_WORDS as usize..][..LOD_RECORD_WORDS as usize];
        let what = format!("`{}` from {eye}, record {record}", S::NAME);
        // Both round the points in their own way, and a straight line bends by that
        // much. Next to the camera and behind it that is many pixels, so the square of
        // the steps, which grows with the bend, may differ by what rounding is worth.
        let rounding =
            2.5 * ROUNDING * closest(&args, &patches[got[0] as usize], got[1]) / args.error;
        for (k, (&got, &want)) in got[2..8].iter().zip(&want[..6]).enumerate() {
            let (got, want) = (f32::from_bits(got), f32::from_bits(want));
            assert!(
                (got - want).abs() <= 1e-4 * want.abs().max(1.0)
                    || (got * got - want * want).abs() <= rounding,
                "{what}: steps {k} are {got}, looked at one point after the other {want}"
            );
        }
        let (hidden, turned_away) = (flags & 1 != 0, flags & 2 != 0);
        if let Some(is_hidden) = is_hidden(&args, &patches[got[0] as usize], got[1]) {
            assert_eq!(hidden, is_hidden, "{what}: beyond what is seen");
            seen.sure += 1;
        }
        let bucket = got[8];
        if hidden || turned_away {
            assert_eq!(
                bucket, NO_BUCKET,
                "{what}: hidden {hidden}, turned away {turned_away}"
            );
        } else {
            // How long a step is which is as short as they get, and across
            // the diagonal of a cell, with room for steps of uneven length.
            let shortest = (8.0 * TIGHTEST * args.error).sqrt();
            let (off, left_out) = drawn_off(&args, &patches[got[0] as usize], got, 2.5 * shortest);
            seen.tight += usize::from(left_out > 0);
            let limit = MOST_OFF * args.error;
            // What is as fine as it gets may be off as far as it likes.
            let finest = got[2..8]
                .iter()
                .any(|&steps| f32::from_bits(steps) >= (1 << MAX_DETAIL_LEVEL) as f32);
            assert!(finest || off <= limit, "{what}: drawn {off} pixels off");
            seen.mirrored += usize::from(got[1] & MIRRORED != 0);
            seen.most_across = seen.most_across.max(f32::from_bits(got[7]));
            seen.close += usize::from(off > 0.5 * args.error);
            let detail_level = |inside: u32| {
                let inside = f32::from_bits(inside).max(1.0);
                (inside.log2().ceil() as u32).min(MAX_DETAIL_LEVEL)
            };
            let detail_levels = (detail_level(want[4]), detail_level(want[5]));
            assert_eq!(
                bucket,
                detail_levels.0 * (MAX_DETAIL_LEVEL + 1) + detail_levels.1,
                "{what}: in the wrong bucket"
            );
        }
        seen.pieces += 1;
        seen.cut += usize::from(record >= count as usize);
        seen.hidden += usize::from(hidden);
        seen.turned_away += usize::from(turned_away && !hidden);
        seen.drawn += usize::from(!hidden && !turned_away);
    }
}

/// The tip of a blade of grass is an edge which is a point, but for how its points are
/// rounded. It must not be taken for something it goes around: that took four steps instead
/// of one, for every blade, petal and leaf which comes to a tip.
#[test]
fn a_tip_is_not_gone_around() {
    let Some(gpu) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let blades: Vec<_> = (0..64u32)
        .map(|index| {
            // Each turned and placed differently, so that each is rounded differently.
            let (sin, cos) = (index as f32 * 0.7).sin_cos();
            let foot = Vec3::new((index % 8) as f32, 0.0, (index / 8) as f32) * 0.31 - 1.1;
            let at = |half: f32, out: f32, up: f32| {
                [-1.0f32, -1.0 / 3.0, 1.0 / 3.0, 1.0].map(|side| {
                    let across = half * side;
                    let point = Vec3::new(cos * out - sin * across, up, sin * out + cos * across);
                    (foot + point).extend(1.0)
                })
            };
            let rows = [
                at(0.008, 0.02, 0.0),
                at(0.01, 0.03, 0.1),
                at(0.007, 0.06, 0.2),
                at(0.0, 0.13, 0.25),
            ];
            NurbsPatch::new(rows, [0.0, 1.0], [0.0, 1.0])
        })
        .collect();
    let prepass = Prepass::new::<NurbsPatch>(&gpu.0, &registry);
    let mut seen = Seen::default();
    for eye in [Vec3::new(0.4, 0.5, 2.0), Vec3::new(-3.0, 1.0, 5.0)] {
        compare(&gpu, &prepass, &blades, (eye, Vec3::ZERO), &mut seen);
    }
    assert!(seen.drawn > 32, "little was drawn: {seen:?}");
    // Straight across, and hardly twisted.
    assert!(seen.most_across < 4.0, "{seen:?}");
}

fn examples<P: Placeable>() -> Vec<P> {
    P::examples()
        .into_iter()
        .flat_map(|(shapes, _)| shapes)
        .collect()
}

#[test]
fn looking_side_by_side_finds_what_looking_point_by_point_does() {
    let Some(gpu) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);

    let origin = Vec3::ZERO;
    let cameras = [
        // From a distance, the backs facing away.
        (Vec3::new(0.5, 1.0, 6.0), origin),
        // Close up, where patches are cut.
        (Vec3::new(0.3, 0.2, 1.4), origin),
        // Far away and coarse.
        (Vec3::new(40.0, 30.0, 50.0), origin),
        // Looking away from all of it.
        (Vec3::new(0.0, 0.0, 6.0), Vec3::new(0.0, 0.0, 12.0)),
        // Close from all sides, where many pieces are near the outline.
        (Vec3::new(2.2, 0.3, 0.1), origin),
        (Vec3::new(-0.4, 2.6, 0.7), origin),
        (Vec3::new(-1.3, -1.1, -1.6), origin),
        // From the middle, inside of what goes around it.
        (origin, Vec3::new(1.0, 0.2, 0.3)),
    ];
    let sphere = (
        examples::<Sphere>(),
        Prepass::new::<Sphere>(&gpu.0, &registry),
    );
    let torus = (
        examples::<Torus>(),
        Prepass::new::<Torus>(&gpu.0, &registry),
    );
    let plane = (
        examples::<Plane>(),
        Prepass::new::<Plane>(&gpu.0, &registry),
    );
    let nurbs = (
        examples::<NurbsPatch>(),
        Prepass::new::<NurbsPatch>(&gpu.0, &registry),
    );
    let tube = (
        examples::<TubePatch>(),
        Prepass::new::<TubePatch>(&gpu.0, &registry),
    );
    let mut seen = Seen::default();
    for camera in cameras {
        compare(&gpu, &sphere.1, &sphere.0, camera, &mut seen);
        compare(&gpu, &torus.1, &torus.0, camera, &mut seen);
        compare(&gpu, &plane.1, &plane.0, camera, &mut seen);
        compare(&gpu, &nurbs.1, &nurbs.0, camera, &mut seen);
        compare(&gpu, &tube.1, &tube.0, camera, &mut seen);
    }
    // Of a negative size, which mirrors it.
    let mirrored = [Plane::at(PrimitivePose::IDENTITY, Vec2::new(-2.0, 1.5))];
    let above = (Vec3::new(1.0, 3.0, 2.0), origin);
    assert_eq!(seen.mirrored, 0);
    compare(&gpu, &plane.1, &mirrored, above, &mut seen);
    assert_eq!(seen.mirrored, 1, "{seen:?}");
    // A flat square seen from below, from beyond one corner, lower and
    // lower: whether it faces away is decided by the corner furthest
    // away, which no line starts at, until it does not.
    let square = [Plane::new(2.0, 2.0)];
    let turned_away = seen.turned_away;
    for k in 1..=60 {
        let eye = Vec3::new(-3.0, -0.05 * k as f32, 3.0);
        compare(&gpu, &plane.1, &square, (eye, origin), &mut seen);
    }
    assert!(
        seen.turned_away > turned_away,
        "the square never faced away: {seen:?}"
    );
    eprintln!("{seen:?}");
    assert!(seen.cut > 0, "nothing was cut: {seen:?}");
    assert!(seen.sure > seen.pieces * 9 / 10, "too close: {seen:?}");
    assert!(seen.hidden > 0, "nothing was hidden: {seen:?}");
    assert!(seen.turned_away > 0, "nothing faced away: {seen:?}");
    assert!(seen.tight > 0, "nothing was too small: {seen:?}");
    assert!(seen.close > seen.drawn / 4, "finer than needed: {seen:?}");
    assert!(seen.drawn > seen.pieces / 4, "little was drawn: {seen:?}");
}
