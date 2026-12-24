//! How long the preview of the editor takes to draw a frame of an example
//! graph, pass by pass, on a device like the one of the editor.
//!
//! `cargo run --release -p oneiroi-editor --example frames -- <graph>
//! <overview|across|close> [<width>x<height>]`
//!
//! Besides the graphs of the example there is `forest`: the meadow with 400
//! trees of each kind, more copies than any of them has.
//!
//! With `PICTURE` it saves the frame as a png file of that name instead of
//! measuring it.
//!
//! Every frame is the same, and waited for. Drives with `oneiroi-perf run`
//! and is one of the cases of `oneiroi-perf check`.

use std::time::{Duration, Instant};

use glam::Vec3;
use iced::{
    Rectangle, Size, mouse, wgpu,
    widget::shader::{self, Pipeline, Primitive, Viewport},
};
use oneiroi_core::engine::Metrics;
use oneiroi_editor::{
    document::Document,
    preview::{CameraState, Detail, Preview, PreviewPipeline},
};
use oneiroi_graph::NodeKind;
use oneiroi_perf::times::{Hold, TIMES, Times};
use oneiroi_render::orbit::OrbitCamera;
use oneiroi_shaders::LodColors;

const USAGE: &str = "usage: frames <graph> <overview|across|close> [<width>x<height>]";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The size of the preview on a 1440p screen.
const SIZE: (u32, u32) = (2560, 1440);
/// Frames before any is measured: the detail and what is counted a few
/// frames late have settled by then.
const WARM: usize = 30;
const FRAMES: usize = 100;
/// The meadow with [`TREES`] by as many trees of each kind.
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
        _ => return None,
    };
    let aside = if graph == "fence" { 2.0 } else { 0.0 };
    Some((Vec3::new(aside, height, back), radius))
}

struct Case {
    graph: String,
    view: View,
    size: (u32, u32),
}

fn case() -> Option<Case> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (graph, view, size) = match args[..] {
        [graph, view] => (graph, view, SIZE),
        [graph, view, size] => {
            let (width, height) = size.split_once('x')?;
            (graph, view, (width.parse().ok()?, height.parse().ok()?))
        }
        _ => return None,
    };
    let view = match view {
        "overview" => View::Overview,
        "across" => View::Across,
        "close" => View::Close,
        _ => return None,
    };
    Some(Case {
        graph: graph.into(),
        view,
        size,
    })
}

/// The example with `graph` open. `None` if there is no such graph.
fn open(graph: &str) -> Option<Document> {
    let mut document = Document::example();
    let name = match graph {
        FOREST => "meadow",
        graph => graph,
    };
    if document.current() != name && !document.open(name) {
        return None;
    }
    if graph == FOREST {
        let nodes = document.graph().nodes();
        let grids = nodes.filter(|(_, node)| node.kind == NodeKind::Node("points.grid".into()));
        let grids: Vec<_> = grids.map(|(id, _)| id).collect();
        assert_eq!(grids.len(), 2, "a grid for each kind of tree");
        for grid in grids {
            for input in ["count_x", "count_z"] {
                assert!(document.set_input(grid, input, TREES));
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
}

impl Bench {
    /// Draws a frame as the editor does, and waits for the device.
    fn frame(&mut self) {
        let size = Size::new(self.size.0, self.size.1);
        let bounds = Rectangle::with_size(Size::new(size.width as f32, size.height as f32));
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
            &Viewport::with_physical_size(size, Default::default()),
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
}

fn main() {
    let Some(case) = case() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let (graph, size) = (&case.graph, case.size);
    let edits = std::env::var_os("EDITS").is_some();
    let hold = Hold::asked();
    let Some(mut document) = open(graph) else {
        let graphs = Document::example().graphs();
        eprintln!("there is no graph `{graph}`: {FOREST:?}, {graphs:?}");
        std::process::exit(2);
    };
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
            detail: Detail::Error(0.5),
            colors: LodColors::Shaded,
            orbit: None,
            metrics: Metrics::Off,
        },
        target: target.create_view(&Default::default()),
        texture: target,
        size,
        device,
        queue,
    };
    bench.settle(&case);
    if edits {
        edit(&mut bench, &mut document);
        return;
    }
    if let Some(hold) = hold {
        hold.draw(|| bench.frame());
        return;
    }
    if let Some(path) = std::env::var_os("PICTURE") {
        bench.save(&path);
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

/// Drags a number, and waits after each step until the picture is of it and its shadow
/// map and camera fit.
fn edit(bench: &mut Bench, document: &mut Document) {
    let nodes: Vec<_> = document.graph().nodes().map(|(id, _)| id).collect();
    let ports = ["spacing", "radius", "height", "width"];
    let mut all = ports.iter().flat_map(|port| nodes.iter().map(move |node| (*node, *port)));
    let (node, port) = all
        .find(|(node, port)| document.set_input(*node, port, "1.01"))
        .expect("there is a number");
    let (mut firsts, mut wholes, mut frames, mut read) = (vec![], vec![], vec![], vec![]);
    for step in 0..80 {
        let start = Instant::now();
        assert!(document.set_input(node, port, &format!("{}", 1.0 + 0.001 * step as f32)));
        bench.frame();
        firsts.push(start.elapsed().as_secs_f64() * 1e3);
        let mut count = 1;
        {
            let mut session = bench.preview.session.lock().unwrap();
            session.bounds();
            let oneiroi_editor::session::PreviewContent::Items(drawn) = session.scene().shown.clone()
            else {
                panic!("it can be drawn");
            };
            let store = session.engine_mut().store();
            let away = drawn.iter().filter(|drawn| !store.is_resident(drawn.key));
            let words = away.filter_map(|drawn| store.get(drawn.key)).map(|at| at.len as u64);
            read.push(words.sum::<u64>() as f64 * 4.0 / 1e6);
        }
        loop {
            let mut session = bench.preview.session.lock().unwrap();
            if session.bounds().is_some() && !session.awaiting() {
                break;
            }
            drop(session);
            bench.frame();
            count += 1;
        }
        wholes.push(start.elapsed().as_secs_f64() * 1e3);
        frames.push(count as f64);
    }
    let port = format!("{port} of {:?}", document.graph().node(node).unwrap().kind);
    println!("dragging {port}");
    for (what, mut values) in [
        ("first frame ms", firsts),
        ("until all fits ms", wholes),
        ("frames until all fits", frames),
        ("MB only the GPU has", read),
    ] {
        values.sort_by(f64::total_cmp);
        println!("  {what}: {:.3} (p95 {:.3})", values[40], values[76]);
    }
}
