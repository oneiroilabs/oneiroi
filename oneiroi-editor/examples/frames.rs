//! How long the preview of the editor takes to draw a frame of an example
//! graph, pass by pass, on a device like the one of the editor.
//!
//! `cargo run --release -p oneiroi-editor --example frames -- <graph>
//! <overview|across|close|inside> [<width>x<height>] [<parameter>=<value>]...`
//!
//! Besides the graphs of the example there is `forest`: the meadow with 400
//! trees of each kind, more references than any of them has. `forest50` has 50 by 50 of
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
//! With `RATE` it goes around the graph for ten seconds instead, with that many frames a
//! second, and tells how many took the device longer than that: in turns without and
//! with a budget, see `HeldBudget`. The clock of the device should be free for that, since
//! what it does to the budget is part of what is measured. With `PATH_TIMES` every frame
//! is saved as a line of a csv file of that name.
//!
//! Otherwise every frame is the same, and waited for. Drives with `oneiroi-perf run`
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
/// frames late have settled by then, and occlusion culling was tried once more.
const WARM: usize = 60;
const FRAMES: usize = 100;
/// How long it goes around a graph, and how many times without and with a budget.
const PATH: Duration = Duration::from_secs(10);
const TURNS: usize = 3;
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
/// measured from the references. A tighter one would look from closer by, and no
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

    /// Goes around the graph with `rate` frames a second, closer and further away.
    fn go_around(&mut self, rate: f64, budget: bool) -> Vec<PathFrame> {
        let interval = Duration::from_secs_f64(1.0 / rate);
        self.preview.metrics = Metrics::Gpu;
        self.preview.budget = budget.then_some(interval);
        let mut frames = Vec::new();
        let start = Instant::now();
        let mut next = start;
        while start.elapsed() < PATH {
            // Sleeping is not exact enough for the last bit.
            while let Some(left) = next.checked_duration_since(Instant::now()) {
                match left > Duration::from_millis(2) {
                    true => std::thread::sleep(left - Duration::from_millis(2)),
                    false => std::hint::spin_loop(),
                }
            }
            // One which is late does not make those after it hurry.
            next = (next + interval).max(Instant::now());
            // By time and not by frame, so that a slow run sees the same.
            let at = start.elapsed().as_secs_f32() / PATH.as_secs_f32();
            let closer = 0.25 - 0.25 * (at * 2.0 * std::f32::consts::TAU).cos();
            self.preview.orbit = Some((at * std::f32::consts::TAU, closer));
            self.frame();
            let session = self.preview.session.lock().unwrap();
            // Of the frame before, which was waited for.
            let ends = session.draw_times.iter().map(|pass| pass.end);
            frames.push(PathFrame {
                at,
                took: ends.max().unwrap_or_default(),
                strain: session.strain,
            });
        }
        self.preview.orbit = None;
        // The first ones are of before the path.
        frames.split_off(WARM.min(frames.len()))
    }

    /// Compares going around without and with a budget, see [`Bench::go_around`].
    fn hold(&mut self, rate: f64) {
        let interval = Duration::from_secs_f64(1.0 / rate);
        let mut runs: [Vec<PathFrame>; 2] = Default::default();
        let mut lines = String::from("budget,turn,at,ms,strain\n");
        for turn in 0..TURNS {
            // Taking turns also in who is first.
            for budget in [turn % 2 == 1, turn % 2 == 0] {
                let frames = self.go_around(rate, budget);
                for PathFrame { at, took, strain } in &frames {
                    let ms = took.as_secs_f64() * 1e3;
                    lines += &format!("{budget},{turn},{at:.4},{ms:.3},{strain:.3}\n");
                }
                runs[usize::from(budget)].extend(frames);
            }
        }
        println!("{rate} frames a second, {:.2} ms each", 1e3 / rate);
        for (name, mut frames) in ["without a budget", "with a budget"].into_iter().zip(runs) {
            let count = frames.len();
            let late = frames.iter().filter(|frame| frame.took > interval).count();
            let strain = frames.iter().map(|frame| frame.strain).sum::<f32>() / count as f32;
            frames.sort_by_key(|frame| frame.took);
            let share = |of: f32| {
                frames[((count - 1) as f32 * of) as usize]
                    .took
                    .as_secs_f64()
            };
            println!(
                "{name}: {:.1}% of {count} frames too long, median {:.2} ms, 99% in {:.2} ms, \
                 longest {:.2} ms, {strain:.2}x coarser",
                1e2 * late as f32 / count as f32,
                share(0.5) * 1e3,
                share(0.99) * 1e3,
                share(1.0) * 1e3,
            );
        }
        if let Some(path) = std::env::var_os("PATH_TIMES") {
            std::fs::write(path, lines).expect("the times can be written");
        }
    }
}

struct PathFrame {
    /// How much of the path is behind it.
    at: f32,
    /// What the device took from its first pass to its last.
    took: Duration,
    strain: f32,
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
            budget: None,
        },
        target: target.create_view(&Default::default()),
        texture: target,
        size,
        scale: std::env::var("SCALE").map_or(1.0, |scale| scale.parse().expect("a number")),
        device,
        queue,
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
    if let Ok(rate) = std::env::var("RATE") {
        bench.hold(rate.parse().expect("a number"));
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
