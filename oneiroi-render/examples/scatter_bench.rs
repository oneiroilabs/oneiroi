//! How long a view takes to make and draw the copies of a meadow: spheres
//! on points spread over a ground plane, from 10 thousand to a million,
//! seen from close by and from above it all.
//!
//! `cargo run --release -p oneiroi-render --example scatter_bench`
//!
//! Every frame is submitted and waited for, so a frame is the time the GPU
//! takes plus a little for submitting. The view out of sight shows that
//! little: there is nothing for it to make.
//!
//! `-- --hold <thousands> <view> <seconds>`, such as `--hold 1000 0 60`,
//! keeps drawing that one case, for a profiler to capture a frame of it.
//! `-- --case <thousands> <view>` measures only that one, which is what
//! `oneiroi-perf run` takes.

use std::time::{Duration, Instant};

use glam::{Affine3A, Vec3};
use oneiroi_core::{
    node::{Drawable, NodeRegistry},
    store::Handle,
    types::DataType,
};
use oneiroi_nodes::{
    distribute::{
        Distributed, Domain, Scattered as ScatteredElement, Settings, Spacing, Strategy, plan_all,
        scattered_type,
    },
    instance::Align,
    primitive::dim3::{Plane, Sphere},
};
use oneiroi_perf::times::{HOLD, TIMES, Times};
use oneiroi_render::{Renderer, orbit::OrbitCamera};
use oneiroi_wgpu::{
    AutoDetail, CopiedShape, DrawSource, DrawView, Scattered,
    shader::{LodColors, SCATTER_WANTED},
};
use wgpu::util::DeviceExt;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// How wide and deep the ground is.
const GROUND: f32 = 64.0;
/// The radius of a copy.
const FLOWER: f32 = 0.05;
/// The rows a view may make, as the editor allows.
const BUDGET: u32 = 1 << 18;
/// The pixels between points where a level is all there, as in the editor.
const FADE: f32 = 6.0;
const WARM: usize = 30;
const FRAMES: usize = 100;

fn main() {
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
    let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
        | wgpu::Features::TIMESTAMP_QUERY
        | oneiroi_wgpu::FEATURES;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: adapter.limits(),
        // SAFETY: the mesh shaders of the draw stage are measured too, as
        // the editor draws with them.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("a device");
    let renderer = Renderer::new(&device, FORMAT);
    println!(
        "{} ({:?}, {}), {}",
        info.name,
        info.backend,
        info.driver_info,
        match renderer.stage.uses_mesh_shaders() {
            true => "mesh shaders",
            false => "vertex shaders",
        }
    );
    drop(renderer);

    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target = target.create_view(&Default::default());

    let args: Vec<String> = std::env::args().collect();
    let numbers = |name: &str| {
        let at = args.iter().position(|arg| arg == name)?;
        let numbers = args[at + 1..].iter();
        Some(
            numbers
                .map_while(|arg| arg.parse().ok())
                .collect::<Vec<u64>>(),
        )
    };
    // `oneiroi-perf` asks for one case, either to hold or to measure.
    let held = std::env::var(HOLD).ok();
    let times_file = std::env::var_os(TIMES);
    let hold = match (numbers("--hold").as_deref(), numbers("--case").as_deref()) {
        (Some(&[thousands, view, seconds]), None) => {
            Some((thousands as u32, view as usize, seconds))
        }
        (None, Some(&[thousands, view])) => {
            let seconds = held.as_ref().map_or(0, |held| {
                held.parse().expect("seconds to hold the case for")
            });
            Some((thousands as u32, view as usize, seconds))
        }
        (None, None) if held.is_none() && times_file.is_none() => None,
        _ => panic!("--hold <thousands> <view> <seconds> or --case <thousands> <view>"),
    };

    println!();
    println!("{WIDTH}×{HEIGHT}, budget {BUDGET} rows, release build: medians of {FRAMES} frames");
    println!();
    println!("| points | view | frame | of which prepare (cpu) | rows made | points wanted |");
    println!("|---:|---|---:|---:|---:|---:|");
    // How long the device works on each pass, per case.
    let mut passes: Vec<(String, Vec<(&'static str, Duration)>)> = Vec::new();
    let sizes = match hold {
        Some((thousands, _, _)) => vec![thousands],
        None => vec![10u32, 100, 1000],
    };
    for thousands in sizes {
        let meadow = Meadow::new(&device, &registry, thousands as f32 * 1000.0);
        let mut renderer = Renderer::new(&device, FORMAT);
        let center = Vec3::ZERO;
        let views: [(&str, OrbitCamera); 3] = [
            ("close, grazing", {
                let mut camera = OrbitCamera::new(center, 6.0);
                camera.yaw_pitch_delta(0.3, -0.25);
                camera
            }),
            ("above it all", {
                let mut camera = OrbitCamera::new(center, GROUND * 1.2);
                camera.yaw_pitch_delta(0.3, -0.9);
                camera
            }),
            ("out of sight", {
                let mut camera = OrbitCamera::new(center, 6.0);
                camera.frame(Vec3::new(0.0, 500.0, 0.0), 6.0);
                camera
            }),
        ];
        for (view, (name, camera)) in views.into_iter().enumerate() {
            let frames_wanted = match hold {
                Some((_, held, _)) if held != view => continue,
                Some((_, _, seconds)) if seconds > 0 => {
                    println!("holding {thousands}k, {name}, for {seconds} s");
                    let until = Instant::now() + Duration::from_secs(seconds);
                    while Instant::now() < until {
                        meadow.prepare(&mut renderer, &device, &queue, &registry, &camera);
                        let mut encoder = device.create_command_encoder(&Default::default());
                        clear(&mut encoder, &target);
                        renderer.render_all(&mut encoder, &target, None);
                        queue.submit([encoder.finish()]);
                        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    }
                    if held.is_some() {
                        return;
                    }
                    FRAMES
                }
                _ => FRAMES,
            };
            let mut frames = Vec::with_capacity(frames_wanted);
            let mut prepares = Vec::with_capacity(FRAMES);
            for frame in 0..WARM + FRAMES {
                let start = Instant::now();
                meadow.prepare(&mut renderer, &device, &queue, &registry, &camera);
                let prepared = start.elapsed();
                let mut encoder = device.create_command_encoder(&Default::default());
                clear(&mut encoder, &target);
                renderer.render_all(&mut encoder, &target, None);
                queue.submit([encoder.finish()]);
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                if frame >= WARM {
                    frames.push(start.elapsed());
                    prepares.push(prepared);
                }
            }
            let [_, visible, work] = renderer
                .stage
                .scattered_buffers(0)
                .expect("the view made copies");
            let rows = read(&device, &queue, &visible, 4)[0];
            let wanted =
                read(&device, &queue, &work, (SCATTER_WANTED + 1) * 4)[SCATTER_WANTED as usize];
            println!(
                "| {}k | {name} | {} | {} | {rows} | {wanted} |",
                thousands,
                ms(median(&mut frames)),
                ms(median(&mut prepares)),
            );

            // Then each pass on its own, in frames of their own as reading
            // the timestamps waits for the device.
            if renderer.stage.time_passes(&device, &queue) {
                let mut times: Vec<(&'static str, Vec<Duration>)> = Vec::new();
                let mut frames = Times {
                    device: format!("{} {:?}", info.name, info.backend),
                    ..Times::default()
                };
                for _ in 0..FRAMES {
                    meadow.prepare(&mut renderer, &device, &queue, &registry, &camera);
                    let mut encoder = device.create_command_encoder(&Default::default());
                    clear(&mut encoder, &target);
                    renderer.render_all(&mut encoder, &target, None);
                    renderer.stage.resolve_pass_times(&mut encoder);
                    queue.submit([encoder.finish()]);
                    let taken = renderer.stage.take_pass_times(&device);
                    let us = |time: Duration| time.as_secs_f64() * 1e6;
                    frames.push(taken.iter().map(|p| (p.label, us(p.start), us(p.end))));
                    // How long the device had nothing of the stage to do
                    // between its passes, and from the start of the first
                    // to the end of the last.
                    let idle = taken
                        .windows(2)
                        .map(|pair| pair[1].start.saturating_sub(pair[0].end))
                        .sum();
                    let span = taken.last().map_or(Duration::ZERO, |last| last.end);
                    let lengths = taken
                        .iter()
                        .map(|pass| (pass.label, pass.length()))
                        .chain([("idle", idle), ("span", span)]);
                    for (at, (label, time)) in lengths.enumerate() {
                        match times.get_mut(at) {
                            Some((known, all)) if *known == label => all.push(time),
                            _ => times.insert(at, (label, vec![time])),
                        }
                    }
                }
                renderer.stage.stop_timing_passes();
                if let Some(file) = &times_file {
                    frames
                        .save(file.as_ref())
                        .expect("the times can be written");
                }
                passes.push((
                    format!("{thousands}k | {name}"),
                    times
                        .into_iter()
                        .map(|(label, mut all)| (label, median(&mut all)))
                        .collect(),
                ));
            }
        }
    }
    print_passes(&passes);
}

/// The medians of how long the device worked on each pass, a column for
/// every pass any case had.
fn print_passes(passes: &[(String, Vec<(&'static str, Duration)>)]) {
    let mut labels: Vec<&'static str> = Vec::new();
    for (_, times) in passes {
        for (label, _) in times {
            if !labels.contains(label) {
                labels.push(label);
            }
        }
    }
    if labels.is_empty() {
        return;
    }
    println!();
    println!("Device time of each pass, medians of {FRAMES} frames, in µs:");
    println!();
    let names: Vec<&str> = labels
        .iter()
        .map(|label| label.trim_start_matches("Oneiroi "))
        .collect();
    println!("| points | view | {} |", names.join(" | "));
    println!("|---:|---|{}", "---:|".repeat(labels.len()));
    for (case, times) in passes {
        let cells: Vec<String> = labels
            .iter()
            .map(|label| {
                times
                    .iter()
                    .find(|(known, _)| known == label)
                    .map_or("".into(), |(_, time)| {
                        format!("{:.0}", time.as_secs_f64() * 1e6)
                    })
            })
            .collect();
        println!("| {case} | {} |", cells.join(" | "));
    }
}

/// A ground plane, its recipe, and spheres to put on its points.
struct Meadow {
    elements: wgpu::Buffer,
    elements_len: u32,
    shape: wgpu::Buffer,
    shape_len: u32,
    offsets: wgpu::Buffer,
    spheres: Vec<[f32; 4]>,
}

impl Meadow {
    fn new(device: &wgpu::Device, registry: &NodeRegistry, points: f32) -> Self {
        let ground = vec![Plane::new(GROUND, GROUND)];
        let settings = Settings {
            domain: Domain::Outline,
            strategy: Strategy::Random,
            spacing: Spacing::Even,
            density: points / (GROUND * GROUND),
            seed: 1,
            jitter: 1.0,
        };
        let elements: Vec<_> = plan_all(&ground, &[0..1], &settings)
            .into_iter()
            .zip(&ground)
            .map(|(recipe, plane)| ScatteredElement {
                points: Distributed {
                    source: *plane,
                    recipe,
                },
                scale: 1.0,
                align: Align::Frame as u32,
                random_scale: 0.0,
                random_turn: 0.0,
                seed: 0,
            })
            .collect();
        let flowers = [Sphere::new(Vec3::splat(FLOWER))];
        let words: Vec<u32> = bytemuck::cast_slice(&flowers).to_vec();
        let drawable = registry.drawable(&Sphere::INFO).unwrap();
        let (center, radius) = (drawable.bounds)(&words).unwrap();
        let storage = |contents: &[u32]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(contents),
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let element_words: Vec<u32> = bytemuck::cast_slice(&elements).to_vec();
        Self {
            elements: storage(&element_words),
            elements_len: element_words.len() as u32,
            shape: storage(&words),
            shape_len: words.len() as u32,
            offsets: storage(&[0, 1]),
            spheres: vec![center.extend(radius).to_array()],
        }
    }

    fn prepare(
        &self,
        renderer: &mut Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registry: &NodeRegistry,
        camera: &OrbitCamera,
    ) {
        let view = DrawView {
            view_projection: camera.view_projection(WIDTH as f32 / HEIGHT as f32),
            world: Affine3A::IDENTITY,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                error: 0.25,
                max_level: 6,
                viewport: (WIDTH as f32, HEIGHT as f32),
                colors: LodColors::Shaded,
                count: false,
            }),
        };
        let source: &Drawable = registry.drawable(&Plane::INFO).unwrap();
        let instances = registry
            .drawable(&scattered_type::<Plane, Sphere>())
            .unwrap();
        let handle = |len| Handle {
            page: 0,
            offset: 0,
            len,
        };
        let scattered = Scattered {
            source,
            elements: (&self.elements, handle(self.elements_len)),
            shape: CopiedShape {
                elements: (&self.shape, handle(self.shape_len)),
                groups: (&self.offsets, handle(2)),
                spheres: &self.spheres,
                // Spheres go from pole to pole, which takes two steps.
                single_step: None,
                slots: 1,
            },
            budget: BUDGET,
            fade: FADE,
            min_pixels: 1.0,
        };
        renderer.look_from(device, queue, (WIDTH, HEIGHT), view.view_projection, None);
        renderer.stage.prepare_view(
            0,
            device,
            queue,
            (WIDTH, HEIGHT),
            instances,
            DrawSource::Scattered(scattered),
            &view,
        );
    }
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer, bytes: u64) -> Vec<u32> {
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, bytes);
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::cast_slice(&staging.get_mapped_range(..).unwrap()).to_vec()
}

/// Clears `target` to black.
fn clear(encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}

fn median(values: &mut [Duration]) -> Duration {
    values.sort();
    values[values.len() / 2]
}

fn ms(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1e3)
}
