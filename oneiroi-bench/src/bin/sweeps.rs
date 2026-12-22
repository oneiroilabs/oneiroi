//! What tubes cost the device: to draw, and to sweep many in one call.
//!
//! `cargo run -p oneiroi-bench --release --bin sweeps -- draw <tubes>`
//! draws tubes along curved spines, swept once.
//! `... -- sweep <tubes> <none|one|each>` sweeps them again every frame,
//! without a scale, with one for all or with one for each.
//!
//! Drives with `oneiroi-perf run`, see `oneiroi_perf::times`.

use std::time::{Duration, Instant};

use glam::{Affine3A, Vec3};
use oneiroi_core::{
    engine::{Engine, Instance},
    node::NodeRegistry,
    program::ProgramBuilder,
    types::DataType,
};
use oneiroi_nodes::{
    curve::{ControlPoint, NURBS_BATCH, SWEEP_BATCH, TubePatch, nurbs::CurveSegment, polyline},
    primitive::CIRCLE,
};
use oneiroi_perf::times::{HOLD, TIMES, Times};
use oneiroi_render::{Renderer, orbit::OrbitCamera};
use oneiroi_wgpu::{AutoDetail, DrawSource, DrawView, GpuExecutor, shader::LodColors};

const SIZE: (u32, u32) = (1920, 1080);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Control points of every spine.
const POINTS: usize = 6;
/// The radius of a tube.
const RADIUS: f32 = 0.1;
const WARM: usize = 30;
const FRAMES: usize = 200;

#[derive(Clone, Copy, PartialEq)]
enum Scale {
    None,
    One,
    Each,
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Draw,
    Sweep(Scale),
}

const USAGE: &str = "usage: sweeps draw <tubes> | sweep <tubes> <none|one|each>";

fn case() -> Option<(Case, usize)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (case, tubes) = match args[..] {
        ["draw", tubes] => (Case::Draw, tubes),
        ["sweep", tubes, "none"] => (Case::Sweep(Scale::None), tubes),
        ["sweep", tubes, "one"] => (Case::Sweep(Scale::One), tubes),
        ["sweep", tubes, "each"] => (Case::Sweep(Scale::Each), tubes),
        _ => return None,
    };
    Some((case, tubes.parse().ok().filter(|&tubes| tubes > 0)?))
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
    let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
        | wgpu::Features::TIMESTAMP_QUERY
        | oneiroi_wgpu::images::IMAGE_FEATURES
        | oneiroi_wgpu::FEATURES;
    let info = adapter.get_info();
    println!("{} ({:?}, {})", info.name, info.backend, info.driver_info);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: adapter.limits(),
        // SAFETY: tubes are drawn as the editor does, with mesh shaders.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("a device");
    (device, queue, format!("{} {:?}", info.name, info.backend))
}

/// The control points of `tubes` spines, side by side on a square, and
/// where each starts.
fn spines(tubes: usize) -> (Vec<ControlPoint>, Vec<u32>) {
    let side = (tubes as f32).sqrt().ceil();
    let points = (0..tubes).flat_map(|tube| {
        let at = Vec3::new(tube as f32 % side, 0.0, (tube as f32 / side).floor());
        let corner = at - Vec3::new(0.5, 0.0, 0.5) * side;
        (0..POINTS).map(move |i| {
            let t = i as f32 + tube as f32 * 0.37;
            let sway = Vec3::new((t * 1.1).sin(), 0.0, (t * 1.7).cos()) * 0.35;
            ControlPoint::at(corner + sway + Vec3::Y * i as f32 * 0.5)
        })
    });
    let starts = (0..=tubes).map(|tube| (tube * POINTS) as u32);
    (points.collect(), starts.collect())
}

/// `count` scales of three segments, and where each starts.
fn scales(count: usize) -> (Vec<CurveSegment>, Vec<u32>) {
    let taper = polyline(
        &[
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.3, 0.6, 0.0),
            Vec3::new(0.7, 1.0, 0.0),
            Vec3::new(1.0, 0.5, 0.0),
        ],
        false,
    );
    let starts = (0..=count).map(|scale| (scale * taper.len()) as u32);
    let starts = starts.collect();
    (taper.repeat(count), starts)
}

struct Bench {
    device: wgpu::Device,
    queue: wgpu::Queue,
    device_name: String,
    registry: NodeRegistry,
    engine: Engine<GpuExecutor>,
    instance: Instance,
    renderer: Renderer,
    target: wgpu::TextureView,
    view: DrawView,
    /// Edits made, each with a radius of its own so that nothing is reused.
    edits: u32,
}

impl Bench {
    fn new(case: Case, tubes: usize) -> Self {
        let (device, queue, device_name) = device();
        let mut registry = NodeRegistry::new();
        oneiroi_nodes::register(&mut registry);
        let mut executor = GpuExecutor::new(device.clone(), queue.clone());
        assert!(executor.is_supported(), "the device can not run graphs");
        executor.set_small_on_cpu(0);
        let mut engine = Engine::new(executor);

        let mut b = ProgramBuilder::new("sweeps");
        let points = b.param_grouped("points", ControlPoint::INFO, &[]);
        let knots = b.constant::<f32>(&[]);
        let spine = b.node(&NURBS_BATCH, &[points, knots]).unwrap()[0];
        let radius = b.param_one_of::<f32>("radius", RADIUS);
        let circle = b.node(&CIRCLE, &[radius]).unwrap()[0];
        let ends = b.constant::<u32>(&[0]);
        let scale = b.param_grouped("scale", CurveSegment::INFO, &[]);
        let surface = b
            .generic(&registry, &SWEEP_BATCH, &[spine, circle, ends, scale])
            .unwrap()[0];
        b.output("surface", surface);
        let program = engine.add_program(b.finish());

        let mut instance = engine.instantiate(program);
        let mut set = |name: &str, words: &[u32]| {
            engine
                .set_param_words(&mut instance, name, words)
                .expect("a parameter of the program");
        };
        let (points, starts) = spines(tubes);
        set("points", bytemuck::cast_slice(&points));
        set("points#groups", &starts);
        let count = match case {
            Case::Draw | Case::Sweep(Scale::None) => 0,
            Case::Sweep(Scale::One) => 1,
            Case::Sweep(Scale::Each) => tubes,
        };
        if count > 0 {
            let (scales, starts) = scales(count);
            set("scale", bytemuck::cast_slice(&scales));
            set("scale#groups", &starts);
        }
        engine.evaluate([&mut instance]);
        assert!(engine.executor().errors().is_empty());
        assert_eq!(engine.executor().stats().cpu, 0, "all runs on the device");

        let target = device.create_texture(&wgpu::TextureDescriptor {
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut camera = OrbitCamera::new(Vec3::Y, (tubes as f32).sqrt() * 0.9);
        camera.yaw_pitch_delta(0.3, -0.5);
        let view = DrawView {
            view_projection: camera.view_projection(SIZE.0 as f32 / SIZE.1 as f32),
            world: Affine3A::IDENTITY,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                error: 0.25,
                max_level: 6,
                viewport: (SIZE.0 as f32, SIZE.1 as f32),
                colors: LodColors::Shaded,
                count: false,
            }),
        };
        Self {
            renderer: Renderer::new(&device, FORMAT),
            target: target.create_view(&Default::default()),
            device,
            queue,
            device_name,
            registry,
            engine,
            instance,
            view,
            edits: 0,
        }
    }

    /// Draws the tubes as they are, and waits for the device.
    fn draw(&mut self) {
        let key = self.engine.output_key(&self.instance, "surface").unwrap();
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let handle = store.get(key).expect("the tubes were swept");
        self.renderer.look_from(
            &self.device,
            &self.queue,
            SIZE,
            self.view.view_projection,
            None,
        );
        self.renderer.stage.prepare_view(
            0,
            &self.device,
            &self.queue,
            SIZE,
            self.registry.drawable(&TubePatch::INFO).unwrap(),
            DrawSource::Elements(executor.page(handle.page).unwrap(), handle),
            &self.view,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        clear(&mut encoder, &self.target);
        self.renderer.render_all(&mut encoder, &self.target, None);
        self.renderer.stage.resolve_pass_times(&mut encoder);
        self.queue.submit([encoder.finish()]);
        self.wait();
    }

    /// Sweeps the tubes again, and waits for the device.
    fn sweep(&mut self) {
        self.edits += 1;
        let radius = RADIUS + self.edits as f32 * 1e-6;
        self.engine
            .set_param(&mut self.instance, "radius", &[radius])
            .unwrap();
        self.engine.evaluate([&mut self.instance]);
        self.wait();
        self.engine.end_frame(0);
    }

    fn wait(&self) {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }

    fn frame(&mut self, case: Case) {
        match case {
            Case::Draw => self.draw(),
            Case::Sweep(_) => self.sweep(),
        }
    }

    /// The passes of `FRAMES` frames.
    fn measure(&mut self, case: Case) -> Times {
        let timed = match case {
            Case::Draw => self.renderer.stage.time_passes(&self.device, &self.queue),
            Case::Sweep(_) => self.engine.executor_mut().enable_profiling(),
        };
        assert!(timed, "the device has no timestamps");
        let us = |time: Duration| time.as_secs_f64() * 1e6;
        let mut times = Times {
            device: self.device_name.clone(),
            ..Times::default()
        };
        for frame in 0..WARM + FRAMES {
            self.frame(case);
            let passes = match case {
                Case::Draw => {
                    let taken = self.renderer.stage.take_pass_times(&self.device);
                    let passes = taken.iter().map(|p| (p.label, us(p.start), us(p.end)));
                    passes.collect()
                }
                // The circle is one workgroup, the rest is the sweep.
                Case::Sweep(_) => {
                    let taken = self.engine.executor_mut().take_gpu_time();
                    vec![("Oneiroi Compute", 0.0, us(taken.unwrap()))]
                }
            };
            if frame >= WARM {
                times.push(passes);
            }
        }
        times
    }
}

/// Clears `target` to black.
fn clear(encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations::default(),
            depth_slice: None,
        })],
        ..Default::default()
    });
}

fn main() {
    let Some((case, tubes)) = case() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let mut bench = Bench::new(case, tubes);
    if let Ok(held) = std::env::var(HOLD) {
        let seconds = held.parse().expect("seconds to hold the case for");
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until {
            bench.frame(case);
        }
        return;
    }
    let times = bench.measure(case);
    for label in &times.labels {
        println!("{label}: {:.1} µs", times.length(label).unwrap());
    }
    if let Some(file) = std::env::var_os(TIMES) {
        times.save(file.as_ref()).expect("the times can be written");
    }
}
