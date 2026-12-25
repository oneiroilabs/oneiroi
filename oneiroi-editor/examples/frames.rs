//! How long the preview of the editor takes to draw a frame of an example
//! graph, pass by pass, on a device like the one of the editor.
//!
//! `cargo run --release -p oneiroi-editor --example frames -- <graph>
//! <overview|across|close|inside> [<width>x<height>] [<parameter>=<value>]...`
//!
//! Besides the graphs of the example there is `forest`: the meadow with 400
//! trees of each kind, more copies than any of them has. `forest50` has 50 by 50 of
//! each, and so on.
//!
//! `SCALE` is the scale of the window it would be in, 1 without.
//!
//! Parameters of the graph can be set, so `frames city inside districts=32` draws a
//! billion bricks. `inside` is as close to the middle of a graph however large it is.
//!
//! With `PICTURE` it saves the frame as a png file of that name instead of
//! measuring it.
//!
//! Every frame is the same, and waited for. Drives with `oneiroi-perf run`
//! and is one of the cases of `oneiroi-perf check`.

use std::time::{Duration, Instant};

use glam::Vec3;
use iced::{
    Rectangle, Size,
    advanced::renderer::Scale,
    mouse, wgpu,
    widget::shader::{self, Pipeline, Primitive, Viewport},
};
use oneiroi_core::engine::Metrics;
use oneiroi_editor::{
    document::Document,
    preview::{CameraState, Preview, PreviewPipeline},
};
use oneiroi_graph::NodeKind;
use oneiroi_perf::times::{Hold, TIMES, Times};
use oneiroi_render::orbit::OrbitCamera;
use oneiroi_shaders::LodColors;

const USAGE: &str = "usage: frames <graph> <overview|across|close|inside> \
                     [<width>x<height>] [<parameter>=<value>]...";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The size of the preview on a 1440p screen.
const SIZE: (u32, u32) = (2560, 1440);
/// Frames before any is measured: the detail and what is counted a few
/// frames late have settled by then.
const WARM: usize = 30;
const FRAMES: usize = 100;
/// The meadow with [`TREES`] by as many trees of each kind, or the number behind it.
const FOREST: &str = "forest";
const TREES: &str = "20";
/// How long shaders may take to compile. One which never gets done would
/// hold up everything after it.
const PATIENCE: Duration = Duration::from_secs(300);

#[repr(u32)]
#[derive(Clone, Copy)]
enum View {
    Overview = 0,
    Across = 1,
    Close = 2,
    Inside = 3,
}

impl View {
    /// Looks at what is inside of the sphere `center`, `radius`.
    fn camera(self, center: Vec3, radius: f32) -> OrbitCamera {
        // How high above the center it looks and from how far away, in
        // radii, and from how far above.
        let (up, distance, pitch) = match self {
            View::Overview => (0.0, 2.2, 0.45),
            View::Across => (-0.1, 1.2, 0.06),
            View::Close => (-0.2, 0.5, 0.2),
            // So many meters, whatever the radius.
            View::Inside => (0.0, 40.0 / radius, 0.3),
        };
        let mut camera = OrbitCamera::new(center + Vec3::Y * radius * up, radius * distance);
        camera.yaw_pitch_delta(0.6, -pitch);
        camera
    }
}

/// What the camera looks at in `graph`: a sphere around it, as large as it was once
/// measured from the copies. A tighter one would look from closer by, and no
/// time would compare with those from before.
fn around(graph: &str) -> Option<(Vec3, f32)> {
    let (height, back, radius) = match graph {
        "fence" => (0.785, 0.0, 6.732),
        "palace" => (7.814, -4.289, 60.05),
        "meadow" => (0.0, 0.0, 32.59),
        FOREST => (1.356, 0.0, 195.0),
        "forest50" => (1.378, 0.0, 489.5),
        "forest100" => (1.376, 0.0, 979.5),
        _ => return None,
    };
    let aside = if graph == "fence" { 2.0 } else { 0.0 };
    Some((Vec3::new(aside, height, back), radius))
}

struct Case {
    graph: String,
    view: View,
    size: (u32, u32),
    /// Parameters of the graph and what they are set to.
    params: Vec<(String, String)>,
}

fn case() -> Option<Case> {
    let mut args = std::env::args().skip(1);
    let (graph, view) = (args.next()?, args.next()?);
    let (mut size, mut params) = (SIZE, Vec::new());
    for arg in args {
        match arg.split_once('=') {
            Some((name, value)) => params.push((name.into(), value.into())),
            None => {
                let (width, height) = arg.split_once('x')?;
                size = (width.parse().ok()?, height.parse().ok()?);
            }
        }
    }
    let view = match &*view {
        "overview" => View::Overview,
        "across" => View::Across,
        "close" => View::Close,
        "inside" => View::Inside,
        _ => return None,
    };
    Some(Case {
        graph,
        view,
        size,
        params,
    })
}

/// The example with `graph` open. `None` if there is no such graph.
fn open(graph: &str) -> Option<Document> {
    let mut document = Document::example();
    let trees = graph.strip_prefix(FOREST).map(|trees| match trees {
        "" => TREES,
        trees => trees,
    });
    let name = match trees {
        Some(_) => "meadow",
        None => graph,
    };
    if document.current() != name && !document.open(name) {
        return None;
    }
    if let Some(trees) = trees {
        let nodes = document.graph().nodes();
        let grids = nodes.filter(|(_, node)| node.kind == NodeKind::Node("points.grid".into()));
        let grids: Vec<_> = grids.map(|(id, _)| id).collect();
        assert_eq!(grids.len(), 2, "a grid for each kind of tree");
        for grid in grids {
            for input in ["count_x", "count_z"] {
                assert!(document.set_input(grid, input, trees));
            }
        }
    }
    Some(document)
}

/// A device with what the one of the editor has, see the fork of iced.
fn device() -> (wgpu::Device, wgpu::Queue, wgpu::AdapterInfo) {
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
        | wgpu::Features::PIPELINE_CACHE
        | oneiroi_wgpu::images::IMAGE_FEATURES
        | oneiroi_wgpu::FEATURES;
    let default = wgpu::Limits::default();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        // iced asks for no larger buffers than any device has.
        required_limits: wgpu::Limits {
            max_storage_buffer_binding_size: default.max_storage_buffer_binding_size,
            max_buffer_size: default.max_buffer_size,
            ..adapter.limits()
        },
        // SAFETY: the editor draws with mesh shaders as well.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("a device");
    (device, queue, adapter.get_info())
}

struct Bench {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: PreviewPipeline,
    preview: Preview,
    texture: wgpu::Texture,
    target: wgpu::TextureView,
    size: (u32, u32),
    /// Of the window it would be in.
    scale: f32,
    /// Work which is always the same, to see the clock by.
    fixed: Option<Fixed>,
}

/// Always the same arithmetic on every thread, and how long it took.
struct Fixed {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    read: wgpu::Buffer,
    period: f32,
}

const FIXED: &str = "
@group(0) @binding(0) var<storage, read_write> out: array<u32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    var x = f32(id.x) * 0.001;
    for (var i = 0u; i < 1500u; i++) { x = fract(x * 1.37 + 0.11) + x * 0.5; }
    if x == 12345.0 { out[0] = id.x; }
}";

impl Fixed {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(FIXED.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = buffer(wgpu::BufferUsages::STORAGE);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: out.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            group,
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: None,
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            period: queue.get_timestamp_period(),
        }
    }

    fn record(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Fixed"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.queries,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            }),
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(2048, 1, 1);
        drop(pass);
        encoder.resolve_query_set(&self.queries, 0..2, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.read, 0, 16);
    }

    /// Microseconds. Waits.
    fn time(&self, device: &wgpu::Device) -> f64 {
        self.read
            .map_async(wgpu::MapMode::Read, .., |mapped| mapped.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let ticks: Vec<u64> =
            bytemuck::pod_collect_to_vec(&self.read.get_mapped_range(..).unwrap());
        self.read.unmap();
        ticks[1].saturating_sub(ticks[0]) as f64 * self.period as f64 / 1e3
    }
}

/// `a,b,c` of variable `name`.
fn numbers(name: &str, default: &str) -> Vec<f64> {
    let text = std::env::var(name).unwrap_or(default.into());
    let parts = text.split(',').filter(|part| !part.is_empty());
    parts.map(|part| part.parse().expect("a number")).collect()
}

fn at(sorted: &[f64], share: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * share) as usize]
}

impl Bench {
    /// A frame every `1 / rate` seconds, or as many as it can at 0. Microseconds of
    /// its passes, of the fixed work, and from its start until it was waited for.
    fn paced(&mut self, next: &mut Instant, rate: f64) -> [f64; 3] {
        if rate > 0.0 {
            let step = Duration::from_secs_f64(1.0 / rate);
            *next = (*next + step).max(Instant::now());
            while let Some(left) = next.checked_duration_since(Instant::now()) {
                match left > Duration::from_millis(2) {
                    true => std::thread::sleep(left - Duration::from_millis(2)),
                    false => std::hint::spin_loop(),
                }
            }
        }
        let start = Instant::now();
        self.frame();
        let wall = start.elapsed().as_secs_f64() * 1e6;
        let fixed = self.fixed.as_ref().unwrap().time(&self.device);
        let session = self.preview.session.lock().unwrap();
        let end = session.draw_times.iter().map(|pass| pass.end).max();
        [end.map_or(0.0, |end| end.as_secs_f64() * 1e6), fixed, wall]
    }

    /// How the times change with the rate of the frames and the limits, and what a
    /// budget which trusts them makes of that.
    fn clocks(&mut self, name: &str) {
        self.preview.metrics = Metrics::Gpu;
        self.fixed = Some(Fixed::new(&self.device, &self.queue));
        let seconds = numbers("SECONDS", "4")[0];
        let rates = numbers("RATES", "0,240,165,60,30");
        let mut next = Instant::now();
        println!(
            "table,case,rate,strain,frames,passes_p10,passes_p50,passes_p90,fixed_p10,fixed_p50,fixed_p90,wall_p50"
        );
        for &rate in &rates {
            for strain in numbers("STRAINS", "1,1.25,1.5,2") {
                self.scale = strain as f32;
                let start = Instant::now();
                let mut kept: [Vec<f64>; 3] = Default::default();
                while start.elapsed().as_secs_f64() < seconds {
                    let times = self.paced(&mut next, rate);
                    // The clock and the detail have settled in the second half.
                    if start.elapsed().as_secs_f64() > seconds / 2.0 {
                        for (kept, time) in kept.iter_mut().zip(times) {
                            kept.push(time);
                        }
                    }
                }
                kept.iter_mut()
                    .for_each(|kept| kept.sort_by(f64::total_cmp));
                let [p, f, w] = &kept;
                let shares = |v: &[f64]| {
                    [0.1, 0.5, 0.9]
                        .map(|s| format!("{:.1}", at(v, s)))
                        .join(",")
                };
                println!(
                    "table,{name},{rate},{strain},{},{},{},{:.1}",
                    p.len(),
                    shares(p),
                    shares(f),
                    at(w, 0.5)
                );
            }
        }
        // A budget which believes the times as they are.
        println!("budget,case,rate,budget,second,strain,passes,fixed");
        for budget in numbers("BUDGETS", "") {
            for &rate in &rates {
                let (start, mut strain, mut said, mut last) =
                    (Instant::now(), 1.0f64, 0.0, Instant::now());
                while start.elapsed().as_secs_f64() < 8.0 {
                    self.scale = strain as f32;
                    let [passes, fixed, _] = self.paced(&mut next, rate);
                    let step = last.elapsed().as_secs_f64().min(0.1);
                    last = Instant::now();
                    let over = passes / budget;
                    if over > 1.0 {
                        strain *= 1.0 + (over - 1.0).min(1.0) * step * 8.0;
                    } else if over < 0.85 {
                        strain -= step;
                    }
                    strain = strain.clamp(1.0, 2.0);
                    let now = start.elapsed().as_secs_f64();
                    if now >= said {
                        println!(
                            "budget,{name},{rate},{budget},{now:.2},{strain:.3},{passes:.1},{fixed:.1}"
                        );
                        said += 0.5;
                    }
                }
            }
        }
    }
}

impl Bench {
    /// Draws a frame as the editor does, and waits for the device.
    fn frame(&mut self) {
        let size = Size::new(self.size.0, self.size.1);
        let bounds = Rectangle::with_size(Size::new(
            size.width as f32 / self.scale,
            size.height as f32 / self.scale,
        ));
        let shot = shader::Program::<()>::draw(
            &self.preview,
            &CameraState::default(),
            mouse::Cursor::Unavailable,
            bounds,
        );
        shot.prepare(
            &mut self.pipeline,
            &self.device,
            &self.queue,
            &bounds,
            &Viewport::with_physical_size(
                size,
                Scale {
                    window: self.scale,
                    application: 1.0,
                },
            ),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        shot.render(
            &self.pipeline,
            &mut encoder,
            &self.target,
            &Rectangle::with_size(size),
        );
        if let Some(fixed) = &self.fixed {
            fixed.record(&mut encoder);
        }
        self.queue.submit([encoder.finish()]);
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }

    /// Draws until every shader is compiled and everything baked, and then
    /// from the view of `case`.
    fn settle(&mut self, case: &Case) {
        let start = Instant::now();
        // The first frame starts compiling the kernels. They are only picked
        // up while a graph runs, which a still picture does not.
        self.frame();
        let mut session = self.preview.session.lock().unwrap();
        if let Some(gpu) = session.engine_mut().executor_mut().gpu_mut() {
            gpu.wait_for_pipelines();
        }
        drop(session);
        let mut done = 0;
        while done < 5 {
            assert!(start.elapsed() < PATIENCE, "shaders are still compiling");
            self.frame();
            let session = self.preview.session.lock().unwrap();
            done = match self.pipeline.compiling() || session.baking || session.awaiting() {
                true => 0,
                false => done + 1,
            };
        }
        // Without what is not drawn, a frame would only seem to be fast.
        let errors = self.pipeline.shader_errors();
        assert!(errors.is_empty(), "shaders did not compile: {errors:?}");
        let mut session = self.preview.session.lock().unwrap();
        let found = session.bounds().expect("the graph shows something");
        let (center, radius) = around(&case.graph).unwrap_or(found);
        session.framed = Some((self.preview.frame, case.view.camera(center, radius)));
        drop(session);
        for _ in 0..WARM {
            self.frame();
        }
    }

    /// Saves the last frame as a png file.
    fn save(&self, path: &std::ffi::OsStr) {
        let (width, height) = self.size;
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |mapped| mapped.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes = buffer.get_mapped_range(..).unwrap();
        let rows = bytes.chunks(row as usize);
        let pixels: Vec<u8> = rows
            .flat_map(|row| &row[..width as usize * 4])
            .copied()
            .collect();
        let file = std::fs::File::create(path).expect("the picture can be written");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }

    /// The passes of [`FRAMES`] frames.
    fn measure(&mut self, device: String) -> Times {
        self.preview.metrics = Metrics::Gpu;
        let mut times = Times {
            device,
            ..Times::default()
        };
        let us = |time: Duration| time.as_secs_f64() * 1e6;
        for frame in 0..WARM + FRAMES {
            self.frame();
            // Of the frame before, which was waited for.
            let session = self.preview.session.lock().unwrap();
            assert!(session.measures_gpu, "the device has no timestamps");
            if frame >= WARM {
                let passes = session.draw_times.iter();
                times.push(passes.map(|pass| (pass.label, us(pass.start), us(pass.end))));
            }
        }
        times
    }
}

fn main() {
    let Some(case) = case() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let (graph, size) = (&case.graph, case.size);
    let hold = Hold::asked();
    let Some(mut document) = open(graph) else {
        let graphs = Document::example().graphs();
        eprintln!("there is no graph `{graph}`: {FOREST:?}, {graphs:?}");
        std::process::exit(2);
    };
    for (name, value) in &case.params {
        if !document.set_param(name, value) {
            eprintln!("`{graph}` has no parameter `{name}` which can be `{value}`");
            std::process::exit(2);
        }
    }
    assert!(document.error().is_none(), "{:?}", document.error());

    let (device, queue, info) = device();
    println!("{} ({:?}, {})", info.name, info.backend, info.driver_info);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut bench = Bench {
        pipeline: PreviewPipeline::new(&device, &queue, FORMAT),
        preview: Preview {
            session: document.session(),
            frame: 0,
            colors: LodColors::Shaded,
            orbit: None,
            metrics: Metrics::Off,
        },
        target: target.create_view(&Default::default()),
        texture: target,
        size,
        scale: std::env::var("SCALE").map_or(1.0, |scale| scale.parse().expect("a number")),
        device,
        queue,
        fixed: None,
    };
    bench.settle(&case);
    if let Some(hold) = hold {
        hold.draw(|| bench.frame());
        return;
    }
    if let Some(path) = std::env::var_os("PICTURE") {
        bench.save(&path);
        return;
    }
    if std::env::var_os("CLOCKS").is_some() {
        let name = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
        bench.clocks(&name);
        return;
    }
    let times = bench.measure(format!("{} {:?}", info.name, info.backend));
    for label in &times.labels {
        println!("{label}: {:.1} µs", times.length(label).unwrap());
    }
    println!("first to last pass: {:.1} µs", times.whole().unwrap());
    let session = bench.preview.session.lock().unwrap();
    println!("{:?} triangles", session.triangles);
    if let Some(file) = std::env::var_os(TIMES) {
        times.save(file.as_ref()).expect("the times can be written");
    }
}
