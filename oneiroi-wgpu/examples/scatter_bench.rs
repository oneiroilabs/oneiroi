//! How long a view takes to make and draw the copies of a meadow: spheres
//! on points spread over a ground plane, from 10 thousand to a million,
//! seen from close by and from above it all.
//!
//! `cargo run --release -p oneiroi-wgpu --example scatter_bench`
//!
//! Every frame is submitted and waited for, so a frame is the time the GPU
//! takes plus a little for submitting. The view out of sight shows that
//! little: there is nothing for it to make.
//!
//! `-- --hold <thousands> <view> <seconds>`, such as `--hold 1000 0 60`,
//! keeps drawing that one case, for a profiler to capture a frame of it.

use std::time::{Duration, Instant};

use glam::Vec3;
use oneiroi_core::{
    node::{Drawable, NodeRegistry},
    shader::{LodColors, SCATTER_WANTED},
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
use oneiroi_wgpu::{AutoDetail, DrawStage, DrawView, Scattered, orbit::OrbitCamera};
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
    descriptor.backends = wgpu::Backends::from_env().unwrap_or(descriptor.backends);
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
    let stage = DrawStage::new(&device, FORMAT);
    println!(
        "{} ({:?}, {}), {}",
        info.name,
        info.backend,
        info.driver_info,
        match stage.uses_mesh_shaders() {
            true => "mesh shaders",
            false => "vertex shaders",
        }
    );
    drop(stage);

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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_texture = target.clone();
    let target = target.create_view(&Default::default());

    let args: Vec<String> = std::env::args().collect();
    let hold = match args.iter().position(|arg| arg == "--hold") {
        Some(at) => {
            let number = |offset: usize| -> u64 {
                args.get(at + offset)
                    .and_then(|arg| arg.parse().ok())
                    .expect("--hold <thousands> <view> <seconds>")
            };
            Some((number(1) as u32, number(2) as usize, number(3)))
        }
        None => None,
    };

    println!();
    println!("{WIDTH}×{HEIGHT}, budget {BUDGET} rows, release build: medians of {FRAMES} frames");
    println!();
    println!("| points | view | frame | of which prepare (cpu) | rows made | points wanted |");
    println!("|---:|---|---:|---:|---:|---:|");
    // How long the device works on each pass, per case.
    let mut passes: Vec<(String, Vec<(&'static str, Duration)>)> = Vec::new();
    // EXPERIMENT: `--stable <frames>` reads that many frames of each case
    // back and counts the different images, which a still view should
    // never have.
    let stable: Option<usize> = args
        .iter()
        .position(|arg| arg == "--stable")
        .map(|at| args[at + 1].parse().expect("--stable <frames>"));
    let mut stabilities: Vec<String> = Vec::new();
    let sizes = match hold {
        Some((thousands, _, _)) => vec![thousands],
        None => vec![10u32, 100, 1000],
    };
    for thousands in sizes {
        let meadow = Meadow::new(&device, &registry, thousands as f32 * 1000.0);
        let mut stage = DrawStage::new(&device, FORMAT);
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
                Some((_, _, seconds)) => {
                    println!("holding {thousands}k, {name}, for {seconds} s");
                    let until = Instant::now() + Duration::from_secs(seconds);
                    while Instant::now() < until {
                        meadow.prepare(&mut stage, &device, &queue, &registry, &camera);
                        let mut encoder = device.create_command_encoder(&Default::default());
                        clear(&mut encoder, &target);
                        stage.render(&mut encoder, &target, None);
                        submit(&queue, &stage, encoder);
                        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    }
                    FRAMES
                }
                None => FRAMES,
            };
            let mut frames = Vec::with_capacity(frames_wanted);
            let mut prepares = Vec::with_capacity(FRAMES);
            for frame in 0..WARM + FRAMES {
                let start = Instant::now();
                meadow.prepare(&mut stage, &device, &queue, &registry, &camera);
                let prepared = start.elapsed();
                let mut encoder = device.create_command_encoder(&Default::default());
                clear(&mut encoder, &target);
                stage.render(&mut encoder, &target, None);
                submit(&queue, &stage, encoder);
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                if frame >= WARM {
                    frames.push(start.elapsed());
                    prepares.push(prepared);
                }
            }
            let [_, visible, work] = stage.scattered_buffers(0).expect("the view made copies");
            let rows = read(&device, &queue, &visible, 4)[0];
            let wanted =
                read(&device, &queue, &work, (SCATTER_WANTED + 1) * 4)[SCATTER_WANTED as usize];
            println!(
                "| {}k | {name} | {} | {} | {rows} | {wanted} |",
                thousands,
                ms(median(&mut frames)),
                ms(median(&mut prepares)),
            );

            if let Some(count) = stable {
                let mut images = std::collections::HashMap::new();
                for _ in 0..count {
                    meadow.prepare(&mut stage, &device, &queue, &registry, &camera);
                    let mut encoder = device.create_command_encoder(&Default::default());
                    clear(&mut encoder, &target);
                    stage.render(&mut encoder, &target, None);
                    submit(&queue, &stage, encoder);
                    *images
                        .entry(image_hash(&device, &queue, &target_texture))
                        .or_insert(0u32) += 1;
                }
                let mut seen: Vec<u32> = images.into_values().collect();
                seen.sort_unstable_by(|a, b| b.cmp(a));
                stabilities.push(format!("{thousands}k | {name} | {} | {seen:?}", seen.len()));
            }

            // Then each pass on its own, in frames of their own as reading
            // the timestamps waits for the device.
            if stage.time_passes(&device, &queue) {
                let mut times: Vec<(&'static str, Vec<Duration>)> = Vec::new();
                for _ in 0..FRAMES {
                    meadow.prepare(&mut stage, &device, &queue, &registry, &camera);
                    let mut encoder = device.create_command_encoder(&Default::default());
                    clear(&mut encoder, &target);
                    stage.render(&mut encoder, &target, None);
                    stage.resolve_pass_times(&mut encoder);
                    submit(&queue, &stage, encoder);
                    let taken = stage.take_pass_times(&device);
                    // The device given nothing to do between the passes,
                    // and from the start of the first to the end of the
                    // last.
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
                stage.stop_timing_passes();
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
    if !stabilities.is_empty() {
        println!();
        println!("Different images of a still view (counts of each):");
        println!();
        println!("| points | view | images | frames of each |");
        println!("|---:|---|---:|---|");
        for line in stabilities {
            println!("| {line} |");
        }
    }
}

/// Submits the frame recorded in `encoder`, with the work of the views
/// before it if the stage held that back.
fn submit(queue: &wgpu::Queue, stage: &DrawStage, encoder: wgpu::CommandEncoder) {
    queue.submit(stage.take_work().into_iter().chain([encoder.finish()]));
}

/// A hash of what `texture` shows, read back and waited for.
fn image_hash(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> u64 {
    use std::hash::{Hash, Hasher};
    let row = WIDTH * 4;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (row * HEIGHT) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    staging.get_mapped_range(..).unwrap().hash(&mut hasher);
    hasher.finish()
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
        stage: &mut DrawStage,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registry: &NodeRegistry,
        camera: &OrbitCamera,
    ) {
        let view = DrawView {
            view_projection: camera.view_projection(WIDTH as f32 / HEIGHT as f32),
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                pixels: 4.0,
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
            groups: (&self.offsets, handle(2)),
            spheres: &self.spheres,
            shape_elements: 1,
            slots: 1,
            budget: BUDGET,
            fade: FADE,
            min_pixels: 1.0,
        };
        stage.prepare_scattered_view(
            0,
            device,
            queue,
            (WIDTH, HEIGHT),
            instances,
            &self.shape,
            handle(self.shape_len),
            scattered,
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
