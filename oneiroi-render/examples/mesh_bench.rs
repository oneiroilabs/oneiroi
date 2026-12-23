//! How long a million copies of a leaf take to draw as they are now, out of
//! their patches, and as a mesh which was made of the leaf once.
//!
//! `cargo run --release -p oneiroi-render --example mesh_bench [thousands]`
//!
//! The mesh has everything a baked one would have: a few levels of detail,
//! culling and picking the level per copy in a compute pass, and an indexed
//! indirect draw per level with its points read from a vertex buffer. Both
//! draw the same rows with the same colours, two-sided as leaves are. The ways
//! take turns from frame to frame, so the clock is the same for all.

use glam::{Affine3A, Mat4, Quat, Vec3, Vec4};
use oneiroi_core::{
    material::{Faces, Lighting, MaterialSettings},
    node::NodeRegistry,
    store::Handle,
    types::{CopyRow, Similarity},
};
use oneiroi_nodes::{instance::Shape, nurbs_surface::NurbsPatch};
use oneiroi_render::Renderer;
use oneiroi_wgpu::{
    AutoDetail, CopiedShape, Copies, DrawSource, DrawView, ViewMaterial, shader::LodColors,
};
use wgpu::util::DeviceExt;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const WIDTH: u32 = 2560;
const HEIGHT: u32 = 1440;
const ERROR: f32 = 0.5;
const LEVELS: usize = 5;

const MATERIAL: &str = "
fn material(input: MaterialInput) -> MaterialSurface {
    let color = abs(input.normal);
    return MaterialSurface(color, 1.0, 0.5, 0.0, 1.0, 0.0, vec3<f32>(0.0), 1.0);
}
";

const MESH: &str = "
struct Row { rotation: vec4<f32>, offset: vec3<f32>, scale: f32, group: u32, first: u32, }
struct Args {
    view_projection: mat4x4<f32>,
    planes: array<vec4<f32>, 5>,
    eye: vec4<f32>,
    sphere: vec4<f32>,
    // The error of a single step, pixels of a unit at a distance of one, how
    // many rows.
    error: f32, pixels: f32, count: u32, allowed: f32,
}
struct Draw { indices: u32, instances: atomic<u32>, first_index: u32, base: i32, first_instance: u32, }
@group(0) @binding(0) var<uniform> args: Args;
@group(0) @binding(1) var<storage, read> rows: array<f32>;
@group(0) @binding(2) var<storage, read_write> draws: array<Draw, 5>;
@group(0) @binding(3) var<storage, read_write> visible: array<u32>;

fn rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}
@compute @workgroup_size(64)
fn cull(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let index = (group.y * 32768u + group.x) * 64u + local;
    if (index >= args.count) { return; }
    let at = index * 10u;
    let rotation = vec4<f32>(rows[at], rows[at + 1u], rows[at + 2u], rows[at + 3u]);
    let offset = vec3<f32>(rows[at + 4u], rows[at + 5u], rows[at + 6u]);
    let scale = rows[at + 7u];
    let center = offset + scale * rotate(rotation, args.sphere.xyz);
    let radius = scale * args.sphere.w;
    for (var i = 0u; i < 5u; i++) {
        if (dot(args.planes[i], vec4<f32>(center, 1.0)) < -radius) { return; }
    }
    let away = max(distance(center, args.eye.xyz) - radius, 0.01);
    let off = args.error * scale * args.pixels / away;
    let steps = sqrt(off / args.allowed);
    // A single step would leave nothing of a leaf, whose sides meet at its ends.
    let level = u32(clamp(ceil(log2(max(steps, 1.0))), 1.0, 4.0));
    let slot = atomicAdd(&draws[level].instances, 1u);
    visible[level * args.count + slot] = index;
}

struct Out { @builtin(position) position: vec4<f32>, @location(0) normal: vec3<f32>, }
@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) normal: vec4<f32>, @location(2) index: u32) -> Out {
    return placed(position, normal, index);
}
fn placed(position: vec3<f32>, normal: vec4<f32>, index: u32) -> Out {
    let at = index * 10u;
    let rotation = vec4<f32>(rows[at], rows[at + 1u], rows[at + 2u], rows[at + 3u]);
    let offset = vec3<f32>(rows[at + 4u], rows[at + 5u], rows[at + 6u]);
    let scale = rows[at + 7u];
    var out: Out;
    out.position = args.view_projection * vec4<f32>(offset + scale * rotate(rotation, position), 1.0);
    out.normal = rotate(rotation, normal.xyz);
    return out;
}

@group(0) @binding(4) var<storage, read> patches: array<f32>;
fn bernstein(t: f32) -> vec4<f32> {
    let s = 1.0 - t;
    return vec4<f32>(s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t);
}
fn slopes(t: f32) -> vec4<f32> {
    let s = 1.0 - t;
    return vec4<f32>(-3.0 * s * s, 3.0 * s * (s - 2.0 * t), 3.0 * t * (2.0 * s - t), 3.0 * t * t);
}
fn control(patch_at: u32, i: u32) -> mat4x4<f32> {
    let at = patch_at + i * 16u;
    return mat4x4<f32>(
        patches[at], patches[at + 1u], patches[at + 2u], patches[at + 3u],
        patches[at + 4u], patches[at + 5u], patches[at + 6u], patches[at + 7u],
        patches[at + 8u], patches[at + 9u], patches[at + 10u], patches[at + 11u],
        patches[at + 12u], patches[at + 13u], patches[at + 14u], patches[at + 15u]);
}
// The same, but nothing of the leaf is stored: `at` is which patch, u and v.
@vertex
fn vs_evaluated(@location(0) at: vec3<f32>, @location(1) unused: vec4<f32>, @location(2) index: u32) -> Out {
    let start = u32(at.x) * 68u;
    let bu = bernstein(at.y);
    let du = slopes(clamp(at.y, 0.001, 0.999));
    let bv = bernstein(at.z);
    let dv = slopes(at.z);
    var point = vec4<f32>(0.0);
    var along = vec4<f32>(0.0);
    var across = vec4<f32>(0.0);
    let inner = bernstein(clamp(at.y, 0.001, 0.999));
    for (var i = 0u; i < 4u; i++) {
        let row = control(start, i);
        point += bu[i] * (row * bv);
        along += du[i] * (row * bv);
        across += inner[i] * (row * dv);
    }
    let position = point.xyz / point.w;
    let normal = normalize(cross(across.xyz - position * across.w, along.xyz - position * along.w));
    return placed(position, vec4<f32>(normal, 0.0), index);
}
@fragment
fn fs(in: Out) -> @location(0) vec4<f32> { return vec4<f32>(abs(normalize(in.normal)), 1.0); }
";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [i8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Args {
    view_projection: [[f32; 4]; 4],
    planes: [[f32; 4]; 5],
    eye: [f32; 4],
    sphere: [f32; 4],
    error: f32,
    pixels: f32,
    count: u32,
    allowed: f32,
}

/// The leaf of the meadow: straight from one side over the rib to the other.
fn leaf() -> [NurbsPatch; 2] {
    let side = |x: f32| {
        [
            Vec3::ZERO,
            Vec3::new(x, 0.02, 0.04),
            Vec3::new(x * 1.15, 0.02, 0.12),
            Vec3::new(0.0, -0.02, 0.2),
        ]
    };
    let rib = [
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, 0.07),
        Vec3::new(0.0, 0.0, 0.14),
        Vec3::new(0.0, -0.02, 0.2),
    ];
    let between = |a: [Vec3; 4], b: [Vec3; 4]| -> [[Vec4; 4]; 4] {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| a[i].lerp(b[i], j as f32 / 3.0).extend(1.0))
        })
    };
    [
        NurbsPatch::new(between(side(0.065), rib), [0.0, 1.0], [0.0, 0.5]),
        NurbsPatch::new(between(rib, side(-0.065)), [0.0, 1.0], [0.5, 1.0]),
    ]
}

/// The point and the normal of `patch`, which has no weights.
fn point(patch: &NurbsPatch, u: f32, v: f32) -> Vertex {
    let at = |u: f32, v: f32| {
        let b = |t: f32| {
            let s = 1.0 - t;
            [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t]
        };
        let (bu, bv) = (b(u), b(v));
        let mut sum = Vec3::ZERO;
        for i in 0..4 {
            for j in 0..4 {
                sum += patch.control_point(i, j).truncate() * bu[i] * bv[j];
            }
        }
        sum
    };
    let inside = u.clamp(0.01, 0.99);
    let along = at(inside + 0.005, v) - at(inside - 0.005, v);
    let middle = v.clamp(0.01, 0.99);
    let across = at(inside, middle + 0.005) - at(inside, middle - 0.005);
    let normal = across.cross(along).normalize_or_zero() * 127.0;
    Vertex {
        position: at(u, v).into(),
        normal: [normal.x as i8, normal.y as i8, normal.z as i8, 0],
    }
}

/// Leaves in the crowns of trees on a square, the same each time.
fn leaves(count: usize) -> Vec<CopyRow> {
    let mut state = 1u32;
    let mut random = || {
        state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    let each = 2500;
    let side = ((count / each) as f32).sqrt().ceil() as usize;
    (0..count)
        .map(|index| {
            let tree = index / each;
            let ground = Vec3::new((tree % side) as f32, 0.0, (tree / side) as f32) * 6.0;
            let middle = Vec3::new(side as f32, 0.0, side as f32) * 3.0;
            let mut place = || Vec3::new(random(), random(), random()) * 2.0 - 1.0;
            let way = place().normalize_or(Vec3::Y);
            let turn = place();
            let mut row: CopyRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity {
                rotation: Quat::from_scaled_axis(turn * 3.0).into(),
                offset: ground - middle
                    + Vec3::Y * 4.0
                    + way * Vec3::new(2.0, 2.5, 2.0) * random().sqrt(),
                scale: 0.8 + 0.6 * random(),
            };
            row.first = index as u32 * 2;
            row
        })
        .collect()
}

struct Mesh {
    args: wgpu::Buffer,
    draws: wgpu::Buffer,
    fresh: Vec<u32>,
    visible: wgpu::Buffer,
    vertices: wgpu::Buffer,
    /// The patch, u and v of each of `vertices`.
    places: wgpu::Buffer,
    evaluated: wgpu::RenderPipeline,
    evaluated_group: wgpu::BindGroup,
    indices: wgpu::Buffer,
    cull: wgpu::ComputePipeline,
    cull_group: wgpu::BindGroup,
    draw: wgpu::RenderPipeline,
    draw_group: wgpu::BindGroup,
    depth: wgpu::TextureView,
    count: u32,
}

impl Mesh {
    fn new(device: &wgpu::Device, rows: &wgpu::Buffer, count: u32) -> Self {
        let mut places = Vec::new();
        let (mut vertices, mut indices, mut fresh) = (Vec::new(), Vec::<u16>::new(), Vec::new());
        for level in 0..LEVELS {
            let steps = 1usize << level;
            let (first, base) = (indices.len() as u32, vertices.len());
            for (which, patch) in leaf().iter().enumerate() {
                let start = (vertices.len() - base) as u16;
                for i in 0..=steps {
                    for v in [0.0, 1.0] {
                        let u = i as f32 / steps as f32;
                        vertices.push(point(patch, u, v));
                        places.push(Vertex {
                            position: [which as f32, u, v],
                            normal: [0; 4],
                        });
                    }
                }
                for i in 0..steps as u16 {
                    let at = start + 2 * i;
                    indices.extend([at, at + 1, at + 2, at + 1, at + 3, at + 2]);
                }
            }
            let len = indices.len() as u32 - first;
            fresh.extend([len, 0, first, base as u32, level as u32 * count]);
        }
        use wgpu::BufferUsages as U;
        let filled = |bytes: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytes,
                usage,
            })
        };
        let empty = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let args = empty(size_of::<Args>() as u64, U::UNIFORM | U::COPY_DST);
        let draws = filled(
            bytemuck::cast_slice(&fresh),
            U::STORAGE | U::INDIRECT | U::COPY_DST | U::COPY_SRC,
        );
        let visible = empty(u64::from(count) * LEVELS as u64 * 4, U::STORAGE | U::VERTEX);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Mesh"),
            source: wgpu::ShaderSource::Wgsl(MESH.into()),
        });
        let cull = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Mesh Cull"),
            layout: None,
            module: &module,
            entry_point: Some("cull"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Mesh Draw"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: 16,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4],
                        }),
                        Some(wgpu::VertexBufferLayout {
                            array_stride: 4,
                            step_mode: wgpu::VertexStepMode::Instance,
                            attributes: &wgpu::vertex_attr_array![2 => Uint32],
                        }),
                    ],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (draw, evaluated) = (pipeline("vs"), pipeline("vs_evaluated"));
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        let cull_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &cull.get_bind_group_layout(0),
            entries: &[
                entry(0, &args),
                entry(1, rows),
                entry(2, &draws),
                entry(3, &visible),
            ],
        });
        let draw_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &draw.get_bind_group_layout(0),
            entries: &[entry(0, &args), entry(1, rows)],
        });
        let patches = filled(bytemuck::cast_slice(&leaf()), U::STORAGE);
        let evaluated_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &evaluated.get_bind_group_layout(0),
            entries: &[entry(0, &args), entry(1, rows), entry(4, &patches)],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            args,
            draws,
            fresh,
            visible,
            vertices: filled(bytemuck::cast_slice(&vertices), U::VERTEX),
            indices: filled(bytemuck::cast_slice(&indices), U::INDEX),
            places: filled(bytemuck::cast_slice(&places), U::VERTEX),
            evaluated,
            evaluated_group,
            cull,
            cull_group,
            draw,
            draw_group,
            depth: depth.create_view(&Default::default()),
            count,
        }
    }

    fn render(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        camera: (Mat4, Vec3),
        sphere: Vec4,
        error: f32,
        allowed: f32,
        evaluate: bool,
    ) {
        let m = camera.0.transpose();
        let planes = [
            m.w_axis + m.x_axis,
            m.w_axis - m.x_axis,
            m.w_axis + m.y_axis,
            m.w_axis - m.y_axis,
            m.w_axis,
        ]
        .map(|plane| (plane / plane.truncate().length()).to_array());
        let args = Args {
            view_projection: camera.0.to_cols_array_2d(),
            planes,
            eye: camera.1.extend(1.0).to_array(),
            sphere: sphere.to_array(),
            error,
            pixels: HEIGHT as f32 / 2.0 / (FOV / 2.0).tan(),
            count: self.count,
            allowed,
        };
        queue.write_buffer(&self.args, 0, bytemuck::bytes_of(&args));
        queue.write_buffer(&self.draws, 0, bytemuck::cast_slice(&self.fresh));
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.cull);
            pass.set_bind_group(0, &self.cull_group, &[]);
            let groups = self.count.div_ceil(64);
            pass.dispatch_workgroups(groups.min(32768), groups.div_ceil(32768), 1);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Mesh"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let (pipeline, group, vertices) = match evaluate {
            true => (&self.evaluated, &self.evaluated_group, &self.places),
            false => (&self.draw, &self.draw_group, &self.vertices),
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_vertex_buffer(1, self.visible.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        pass.multi_draw_indexed_indirect(&self.draws, 0, LEVELS as u32);
    }
}

const FOV: f32 = 0.9;

fn extent() -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    }
}

fn main() {
    let frames = std::env::var("FRAMES").map_or(200, |frames| frames.parse().unwrap());
    let warm = frames / 4 + 1;
    let thousands: usize = std::env::args()
        .nth(1)
        .map_or(1000, |arg| arg.parse().expect("how many thousand leaves"));
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = oneiroi_wgpu::instance_backends();
    descriptor.flags = oneiroi_wgpu::instance_flags();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("a graphics adapter");
    let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
        | wgpu::Features::INDIRECT_FIRST_INSTANCE
        | wgpu::Features::CLEAR_TEXTURE
        | oneiroi_wgpu::FEATURES;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: adapter.limits(),
        // SAFETY: the editor draws with mesh shaders, so they are measured.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("a device");
    println!("{:?}", adapter.get_info());

    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&NurbsPatch::COPIES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&leaf());
    let single_step = (drawable.single_step)(&shape);
    // How far the edge of the leaf is off the straight line between its ends.
    let error = (point(&leaf()[0], 0.5, 0.0).position[0]).abs();
    let (center, radius) = (drawable.bounds)(&shape).unwrap();
    let sphere = center.extend(radius);
    let rows = leaves(thousands * 1000);
    let count = rows.len() as u32;
    let storage = |bytes: &[u8]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes,
            usage: wgpu::BufferUsages::STORAGE,
        })
    };
    let rows_len = (rows.len() * size_of::<CopyRow>() / 4) as u32;
    let rows = storage(bytemuck::cast_slice(&rows));
    let shape_page = storage(bytemuck::cast_slice(&shape));
    let mesh = Mesh::new(&device, &rows, count);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let target = texture.create_view(&Default::default());

    let wgsl = MATERIAL.into();
    let mut renderers = [Renderer::new(&device, FORMAT), {
        let mut renderer = Renderer::new(&device, FORMAT);
        renderer.stage = renderer.stage.without_mesh_shaders();
        renderer
    }];
    println!("known to be small: {single_step:?}");
    println!("mesh shaders: {}", renderers[0].stage.uses_mesh_shaders());
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: 2,
    });
    let resolved = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let period = f64::from(queue.get_timestamp_period());

    let prepare = |renderer: &mut Renderer, camera: Mat4, count: bool| {
        let view = DrawView {
            view_projection: camera,
            world: Affine3A::IDENTITY,
            light: Vec3::Y,
            color: Vec3::ONE,
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                error: ERROR,
                max_level: 6,
                viewport: (WIDTH as f32, HEIGHT as f32),
                colors: LodColors::Shaded,
                count,
            }),
        };
        let handle = |len| Handle {
            page: 0,
            offset: 0,
            len,
        };
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &wgsl,
                structure: 1,
                settings: MaterialSettings {
                    faces: Faces::Both,
                    lighting: Lighting::Unlit,
                    ..Default::default()
                },
                constants: &[],
                images: &[],
            }),
        );
        renderer.look_from(&device, &queue, (WIDTH, HEIGHT), camera, None);
        renderer.stage.prepare_view(
            0,
            &device,
            &queue,
            (WIDTH, HEIGHT),
            drawable,
            DrawSource::Copies(Copies {
                rows: (&rows, handle(rows_len)),
                shape: CopiedShape {
                    elements: (&shape_page, handle(shape.len() as u32)),
                    groups: (&rows, handle(0)),
                    spheres: &[sphere.to_array()],
                    single_step,
                    slots: 2,
                },
                min_pixels: 0.0,
            }),
            &view,
        );
        renderer.stage.wait_for_pipelines();
    };
    let views = [
        (
            "under a tree",
            Vec3::new(1.0, 1.6, 2.0),
            Vec3::new(6.0, 4.0, 6.0),
        ),
        (
            "from the edge",
            Vec3::new(-75.0, 6.0, -70.0),
            Vec3::new(0.0, 2.0, 0.0),
        ),
        ("above it all", Vec3::new(-90.0, 90.0, -90.0), Vec3::ZERO),
    ];
    println!("{WIDTH}×{HEIGHT}, {count} leaves, error {error}, medians of {frames} frames");
    println!("| view | way | GPU ms (p10 - p90) | triangles |");
    println!("|---|---|---|---:|");
    for (name, eye, look) in views {
        let camera = Mat4::perspective_infinite_reverse_rh(FOV, WIDTH as f32 / HEIGHT as f32, 0.05)
            * Mat4::look_at_rh(eye, look, Vec3::Y);
        let mut times = [const { Vec::new() }; 6];
        let mut triangles = [0u32; 6];
        for frame in 0..warm + frames {
            for way in 0..6 {
                let last = frame == warm + frames - 1;
                if let Some(renderer) = renderers.get_mut(way) {
                    prepare(renderer, camera, last);
                }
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
                encoder.write_timestamp(&queries, 0);
                match renderers.get(way) {
                    Some(renderer) => renderer.render_all(&mut encoder, &target, None),
                    None => {
                        // Four times as exact takes twice the steps, to see
                        // what triangles cost.
                        let allowed = if way % 2 == 0 { ERROR } else { ERROR / 4.0 };
                        let camera = (camera, eye);
                        mesh.render(
                            &queue,
                            &mut encoder,
                            &target,
                            camera,
                            sphere,
                            error,
                            allowed,
                            way >= 4,
                        );
                    }
                }
                encoder.write_timestamp(&queries, 1);
                encoder.resolve_query_set(&queries, 0..2, &resolved, 0);
                queue.submit([encoder.finish()]);
                let stamps: Vec<u64> = read(
                    &device,
                    &queue,
                    |encoder, to| {
                        encoder.copy_buffer_to_buffer(&resolved, 0, to, 0, 16);
                    },
                    16,
                );
                if frame >= warm {
                    times[way].push(stamps[1].saturating_sub(stamps[0]) as f64 * period / 1e6);
                }
                if last {
                    triangles[way] = match renderers.get_mut(way) {
                        Some(renderer) => {
                            while renderer.stage.counting() {
                                renderer.stage.receive_counts();
                                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                            }
                            assert!(renderer.stage.errors().is_empty());
                            if !renderer.stage.is_complete(0) {
                                println!("{name}, {way}: not all is drawn, there is no room");
                            }
                            renderer.stage.triangles(0).unwrap_or(0)
                        }
                        None => {
                            let size = mesh.draws.size();
                            let draws: Vec<u32> = read(
                                &device,
                                &queue,
                                |encoder, to| {
                                    encoder.copy_buffer_to_buffer(&mesh.draws, 0, to, 0, size);
                                },
                                size,
                            );
                            draws.chunks(5).map(|draw| draw[0] / 3 * draw[1]).sum()
                        }
                    };
                    if let Ok(folder) = std::env::var("PICTURES") {
                        let size = u64::from(WIDTH * HEIGHT * 4);
                        let pixels: Vec<u8> = read(
                            &device,
                            &queue,
                            |encoder, to| {
                                encoder.copy_texture_to_buffer(
                                    texture.as_image_copy(),
                                    wgpu::TexelCopyBufferInfo {
                                        buffer: to,
                                        layout: wgpu::TexelCopyBufferLayout {
                                            offset: 0,
                                            bytes_per_row: Some(WIDTH * 4),
                                            rows_per_image: None,
                                        },
                                    },
                                    extent(),
                                );
                            },
                            size,
                        );
                        let mut file = format!("P6 {WIDTH} {HEIGHT} 255\n").into_bytes();
                        file.extend(pixels.chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
                        let name = name.replace(' ', "-");
                        std::fs::write(format!("{folder}/{name}-{way}.ppm"), file).unwrap();
                    }
                }
            }
        }
        // What today's ways spend it on, in frames of their own.
        for (way, renderer) in renderers.iter_mut().enumerate() {
            if !renderer.stage.time_passes(&device, &queue) {
                continue;
            }
            let mut passes: Vec<(&'static str, Vec<f64>)> = Vec::new();
            for _ in 0..50 {
                prepare(renderer, camera, false);
                let mut encoder = device.create_command_encoder(&Default::default());
                encoder.clear_texture(&texture, &Default::default());
                renderer.render_all(&mut encoder, &target, None);
                renderer.stage.resolve_pass_times(&mut encoder);
                queue.submit([encoder.finish()]);
                for (at, pass) in renderer.stage.take_pass_times(&device).iter().enumerate() {
                    if passes.len() <= at {
                        passes.push((pass.label, Vec::new()));
                    }
                    passes[at].1.push(pass.length().as_secs_f64() * 1e3);
                }
            }
            renderer.stage.stop_timing_passes();
            let passes: Vec<String> = passes
                .iter_mut()
                .map(|(label, times)| {
                    times.sort_by(f64::total_cmp);
                    format!("{label} {:.3}", times[times.len() / 2])
                })
                .collect();
            println!("{name}, passes of way {way}: {}", passes.join(", "));
        }
        for (way, times) in times.iter_mut().enumerate() {
            times.sort_by(f64::total_cmp);
            println!(
                "| {name} | {} | {:.3} ({:.3} - {:.3}) | {} |",
                [
                    "now",
                    "now, without mesh shaders",
                    "mesh",
                    "mesh, finer",
                    "evaluated",
                    "evaluated, finer"
                ][way],
                times[frames / 2],
                times[frames / 10],
                times[frames * 9 / 10],
                triangles[way]
            );
        }
    }
}

fn read<T: bytemuck::Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    copy: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer),
    size: u64,
) -> Vec<T> {
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    copy(&mut encoder, &staging);
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap())
}
