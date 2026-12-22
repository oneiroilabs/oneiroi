//! The LOD prepass looks at every piece with an invocation for each of its
//! points, side by side. What it finds has to be what looking at the
//! piece one point after the other finds, `lod_look`, which is what
//! decides how patches are cut: how fine each piece is drawn, whether it is
//! seen at all and whether it faces away.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use glam::{Mat4, Vec3};
use oneiroi_core::{
    node::NodeRegistry,
    shader::{
        LOD_LOOK_ARGS, LOD_RECORD_WORDS, LOD_SCATTER_ARGS, LOD_SPLIT_ARGS, LOD_STATE_WORDS,
        LOD_VIEWS_WORDS, LodArgs, LodMethod, LodShader, MAX_LOD_LEVEL, draw_lod, eye_of,
    },
};
use oneiroi_nodes::{
    curve::TubePatch,
    instance::Placeable,
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Plane, Sphere, Torus},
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

/// Appended to the prepass: `lod_look` of every record, one invocation
/// each, in words of `REFERENCE_WORDS`: how fine, then whether it is
/// hidden (1) and whether it faces away (2).
const REFERENCE: &str = "
@group(0) @binding(11) var<storage, read_write> reference: array<u32>;

@compute @workgroup_size(64)
fn cs_reference(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = (group.x + group.y * FOLD) * 64u + local.x;
    if (index >= lod_records_used()) {
        return;
    }
    let record = lod_record_of(index);
    let out = record * 7u;
    if (lod_records[record * LOD_RECORD_WORDS] == LOD_EMPTY) {
        reference[out + 6u] = LOD_EMPTY;
        return;
    }
    let look = lod_look(lod_record_sub(record));
    reference[out] = bitcast<u32>(look.lod.along.x);
    reference[out + 1u] = bitcast<u32>(look.lod.along.y);
    reference[out + 2u] = bitcast<u32>(look.lod.across.x);
    reference[out + 3u] = bitcast<u32>(look.lod.across.y);
    reference[out + 4u] = bitcast<u32>(look.lod.inside.x);
    reference[out + 5u] = bitcast<u32>(look.lod.inside.y);
    reference[out + 6u] = u32(look.hidden) | (u32(look.turned_away) << 1u);
}
";

const REFERENCE_WORDS: usize = 7;

/// What a record was never written: `cs_reference` did not get to it.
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
    turned_away: usize,
    drawn: usize,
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

/// The steps of the prepass, then `cs_reference`, in the order they run.
const STEPS: [&str; 5] = [
    "cs_split_args",
    "cs_split",
    "cs_split_done",
    "cs_look",
    "cs_reference",
];

/// The prepass of a surface type with `cs_reference` appended, built once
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
        let wgsl = format!("{prepass_alone}\n{REFERENCE}");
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
    let extra = count * (max_split * max_split - 1);
    let records = (count + extra) as usize;
    let projection = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH / HEIGHT, 0.01);
    let view_projection = projection * Mat4::look_at_rh(eye, target, Vec3::Y);
    let args = LodArgs {
        view_projection: view_projection.to_cols_array_2d(),
        light: [0.0, 1.0, 0.0, 0.0],
        color: [1.0; 4],
        eye: eye_of(view_projection),
        viewport: [WIDTH, HEIGHT],
        error: 0.25,
        offset: 0,
        max_level: MAX_LOD_LEVEL,
        debug: 0,
        patches: count,
        capacity: count,
        extra,
        max_split,
        runs: 0,
        groups: 1,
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
    let reference = storage(
        device,
        "reference",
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
            (11, &reference),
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
    step(&mut encoder, "cs_reference", Some(LOD_SCATTER_ARGS));
    queue.submit([encoder.finish()]);

    let found = read(device, queue, &record_buffer);
    let wanted = read(device, queue, &reference);
    for record in 0..records {
        let want = &wanted[record * REFERENCE_WORDS..][..REFERENCE_WORDS];
        let flags = want[6];
        if flags == UNTOUCHED || flags == EMPTY {
            continue;
        }
        let got = &found[record * LOD_RECORD_WORDS as usize..][..LOD_RECORD_WORDS as usize];
        let what = format!("`{}` from {eye}, record {record}", S::NAME);
        for (k, (&got, &want)) in got[2..8].iter().zip(&want[..6]).enumerate() {
            let (got, want) = (f32::from_bits(got), f32::from_bits(want));
            assert!(
                (got - want).abs() <= 1e-4 * want.abs().max(1.0),
                "{what}: steps {k} are {got}, looked at one point after the other {want}"
            );
        }
        let (hidden, turned_away) = (flags & 1 != 0, flags & 2 != 0);
        let bucket = got[8];
        if hidden || turned_away {
            assert_eq!(
                bucket, NO_BUCKET,
                "{what}: hidden {hidden}, turned away {turned_away}"
            );
        } else {
            let level = |inside: u32| {
                let inside = f32::from_bits(inside).max(1.0);
                (inside.log2().ceil() as u32).min(MAX_LOD_LEVEL)
            };
            let levels = (level(want[4]), level(want[5]));
            assert_eq!(
                bucket,
                levels.0 * (MAX_LOD_LEVEL + 1) + levels.1,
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
    assert!(seen.hidden > 0, "nothing was hidden: {seen:?}");
    assert!(seen.turned_away > 0, "nothing faced away: {seen:?}");
    assert!(seen.drawn > seen.pieces / 4, "little was drawn: {seen:?}");
}
