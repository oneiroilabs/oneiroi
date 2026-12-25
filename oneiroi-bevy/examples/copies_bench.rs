//! What very many copies cost in Bevy: draws an example graph without a window and
//! prints the medians of what its frames took.
//!
//! `cargo run --release -p oneiroi-bevy --example copies_bench -- <forest20|city3|meadow..>
//! <overview|across|close|inside> [shadows]`, with FRAMES, WIDTH, HEIGHT and WARM from the
//! environment. NO_QUADS, NO_PLACES, ALONE and NO_BAKES turn one part off each, to find
//! what a difference is from. With PICTURE it saves the last frame there as a png file.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Instant,
};

use bevy::{
    asset::RenderAssetUsages,
    camera::{Hdr, RenderTarget},
    core_pipeline::tonemapping::Tonemapping,
    diagnostic::DiagnosticsStore,
    prelude::*,
    render::{
        RenderPlugin,
        diagnostic::RenderDiagnosticsPlugin,
        gpu_readback::{Readback, ReadbackComplete},
        pipelined_rendering::PipelinedRenderingPlugin,
        render_resource::{PollType, TextureFormat, TextureUsages},
        renderer::RenderDevice,
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use oneiroi::graph::{NodeKind, examples};
use oneiroi_bevy::{CAMERA_NS, Oneiroi, OneiroiPlugin, SHADOW_NS};

/// Without a window nothing holds frames back which the GPU is not done with, and they
/// pile up until the device is lost.
fn frame(app: &mut App) {
    app.update();
    let device = app.world().resource::<RenderDevice>().wgpu_device();
    device.poll(PollType::wait_indefinitely()).unwrap();
}

/// What a frame took which is not measured yet: what the device says is a few frames late.
fn trace(app: &App, frame: u32, took: f64) {
    let (mut times, mut triangles) = ([0.0; 2], [0.0; 2]);
    for diagnostic in app.world().resource::<DiagnosticsStore>().iter() {
        let path = diagnostic.path().as_str();
        let Some(value) = diagnostic.value().filter(|_| path.contains("oneiroi_")) else {
            continue;
        };
        let shadows = path.contains("shadow") as usize;
        if path.ends_with("elapsed_gpu") {
            times[shadows] += value;
        } else if path.contains("clipper_inv") {
            triangles[shadows] += value;
        }
    }
    let [camera, maps] = times;
    println!(
        "frame {frame}: {took:.1} ms, gpu {camera:.1} and shadows {maps:.1}, triangles {triangles:?}"
    );
}

fn main() {
    let number = |name: &str, or: u32| {
        let given = std::env::var(name).ok();
        given.map_or(or, |value| value.parse().expect("a number"))
    };
    let size = UVec2::new(number("WIDTH", 2560), number("HEIGHT", 1440));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [graph, view, rest @ ..] = &*args else {
        panic!("a graph and a view");
    };
    let shadows = rest.iter().any(|arg| arg == "shadows");
    let digits = graph.trim_start_matches(|c: char| !c.is_ascii_digit());
    let name = graph.trim_end_matches(|c: char| c.is_ascii_digit());
    let count: Option<u32> = digits.parse().ok();

    let mut app = App::new();
    let plugins = DefaultPlugins
        .set(WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        })
        .set(RenderPlugin {
            synchronous_pipeline_compilation: true,
            ..default()
        })
        .disable::<PipelinedRenderingPlugin>()
        .disable::<WinitPlugin>();
    app.add_plugins((plugins, OneiroiPlugin, RenderDiagnosticsPlugin));
    app.finish();
    app.cleanup();
    let world = app.world_mut();

    // Nearly what `frames` of the editor looks at, but never from below the ground.
    let mut library = match name {
        "city" => examples::city(),
        _ => examples::meadow(),
    };
    let (shown, center, radius) = match name {
        "forest" => {
            let trees = count.unwrap_or(20);
            let meadow = library.get_mut("meadow").unwrap();
            let nodes = meadow.nodes();
            let grids = nodes.filter(|(_, node)| node.kind == NodeKind::Node("points.grid".into()));
            for grid in grids.map(|(id, _)| id).collect::<Vec<_>>() {
                for input in ["count_x", "count_z"] {
                    meadow.set(grid, input, trees).unwrap();
                }
            }
            ("meadow", 1.37, 9.8 * trees as f32)
        }
        "city" => ("city", 7.0, 136.0 * count.unwrap_or(3) as f32),
        _ => ("meadow", 0.0, 32.59),
    };
    let (up, distance, pitch) = match &**view {
        "overview" => (0.0, 2.2, 0.45),
        "across" => (0.0, 1.2, 0.06),
        "close" => (0.0, 0.5, 0.2),
        "inside" => (0.0, 40.0 / radius, 0.3f32),
        _ => panic!("no such view"),
    };
    let target = Vec3::Y * (center + radius * up);
    let away = Vec3::new(
        pitch.cos() * 0.6f32.sin(),
        pitch.sin(),
        pitch.cos() * 0.6f32.cos(),
    );
    let eye =
        Transform::from_translation(target + away * radius * distance).looking_at(target, Vec3::Y);

    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
    image.asset_usage = RenderAssetUsages::RENDER_WORLD;
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let image = world.resource_mut::<Assets<Image>>().add(image);
    world.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection {
            fov: 45f32.to_radians(),
            far: 100_000.0,
            ..default()
        }),
        Hdr,
        Tonemapping::None,
        Msaa::Off,
        RenderTarget::from(image.clone()),
        eye,
    ));
    world.spawn((
        DirectionalLight {
            illuminance: 3000.0,
            shadow_maps_enabled: shadows,
            ..default()
        },
        Transform::from_xyz(2.0, 3.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let mut oneiroi = world.resource_mut::<Oneiroi>();
    if std::env::var_os("NO_BAKES").is_some() {
        oneiroi.bake_bytes = 0;
    }
    let program = oneiroi.add_graph(&library, shown).unwrap();
    let mut instance = oneiroi.instantiate(program);
    if shown == "city" {
        let districts = [count.unwrap_or(3)];
        oneiroi.set(&mut instance, "districts", &districts).unwrap();
    }
    world.spawn((instance, Transform::default()));

    // Until every shader is there: pixels are shaded for some time.
    let start = Instant::now();
    let warm = number("WARM", 15) as f32;
    let mut frames = 0;
    while start.elapsed().as_secs_f32() < warm || frames < 30 {
        let began = Instant::now();
        frame(&mut app);
        if frames < number("TRACE", 0) {
            trace(&app, frames, began.elapsed().as_secs_f64() * 1e3);
        }
        frames += 1;
    }

    if let Some(path) = std::env::var_os("PICTURE") {
        let latest = Arc::new(Mutex::new(None));
        let read = latest.clone();
        app.world_mut().spawn(Readback::texture(image)).observe(
            move |done: On<ReadbackComplete>| *read.lock().unwrap() = Some(done.data.clone()),
        );
        while latest.lock().unwrap().is_none() {
            frame(&mut app);
        }
        let bytes = latest.lock().unwrap().take().unwrap();
        let picture = Image::new(
            bevy::render::render_resource::Extent3d {
                width: size.x,
                height: size.y,
                ..default()
            },
            bevy::render::render_resource::TextureDimension::D2,
            bytes,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        let picture = picture.try_into_dynamic().unwrap().to_rgb8();
        picture.save(path).unwrap();
        return;
    }

    let mut found: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for _ in 0..number("FRAMES", 300) {
        let start = Instant::now();
        app.update();
        let cpu = start.elapsed();
        let mut add = |name: &str, value: f64| {
            found.entry(name.to_owned()).or_default().push(value);
        };
        add("cpu frame ms", cpu.as_secs_f64() * 1e3);
        let ns = |of: &std::sync::atomic::AtomicU64| of.load(Ordering::Relaxed) as f64;
        add("cpu prepare camera ms", ns(&CAMERA_NS) / 1e6);
        add("cpu prepare shadows ms", ns(&SHADOW_NS) / 1e6);
        let mut sums: BTreeMap<String, f64> = BTreeMap::new();
        for diagnostic in app.world().resource::<DiagnosticsStore>().iter() {
            let path = diagnostic.path().as_str();
            if let (Some(value), true) = (
                diagnostic.value(),
                path.contains("oneiroi_main/clipper_inv"),
            ) {
                add("triangles", value);
            }
            if !path.ends_with("elapsed_gpu") {
                continue;
            }
            let Some(value) = diagnostic.value() else {
                continue;
            };
            // All maps of all lights are one line.
            let key = match path.find("oneiroi_shadow_map_") {
                Some(_) => "gpu oneiroi_shadow_maps".to_owned(),
                None => path.replace("render/", "gpu "),
            };
            *sums.entry(key).or_default() += value;
        }
        let ours = sums.iter().filter(|(name, _)| name.contains("oneiroi_"));
        let ours = ours.map(|(_, value)| value).sum();
        add("gpu all of ours", ours);
        for (name, value) in sums {
            add(&name, value);
        }
        let device = app.world().resource::<RenderDevice>().wgpu_device();
        device.poll(PollType::wait_indefinitely()).unwrap();
    }
    println!(
        "\n{graph}, {view}{}",
        if shadows { ", shadows" } else { "" }
    );
    println!("  {:?}", app.world().resource::<Oneiroi>().stats());
    let device = app.world().resource::<RenderDevice>();
    if let Some(report) = device.wgpu_device().generate_allocator_report() {
        let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        let used = mib(report.total_allocated_bytes);
        println!(
            "  gpu memory MiB: {used:.0} of {:.0} reserved",
            mib(report.total_reserved_bytes)
        );
        let mut largest: BTreeMap<String, u64> = BTreeMap::new();
        for allocation in &report.allocations {
            *largest.entry(allocation.name.clone()).or_default() += allocation.size;
        }
        let mut largest: Vec<_> = largest.into_iter().collect();
        largest.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        for (name, size) in largest.iter().take(8) {
            println!("    {name}: {:.0}", mib(*size));
        }
    }
    for (what, mut values) in found {
        values.sort_by(f64::total_cmp);
        let at = |share: f64| values[((values.len() - 1) as f64 * share) as usize];
        if at(0.5) > 0.001 {
            println!("  {what}: {:.3} (p95 {:.3})", at(0.5), at(0.95));
        }
    }
}
