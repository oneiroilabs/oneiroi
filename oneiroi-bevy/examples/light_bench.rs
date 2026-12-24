//! What Bevy's light costs on our surfaces, and what throwing shadows does:
//! draws scenes without a window and prints the medians of what they took.
//!
//! `cargo run --release -p oneiroi-bevy --example light_bench [-- filter]`,
//! with FRAMES, WIDTH and HEIGHT from the environment. ONEIROI_OWN_LIGHT=1
//! lights with the light of oneiroi instead.

use std::{collections::BTreeMap, sync::atomic::Ordering, time::Instant};

use bevy::{
    asset::{RenderAssetUsages, io::embedded::EmbeddedAssetRegistry},
    camera::{Hdr, RenderTarget},
    core_pipeline::tonemapping::Tonemapping,
    diagnostic::DiagnosticsStore,
    prelude::*,
    render::{
        RenderPlugin, diagnostic::RenderDiagnosticsPlugin,
        pipelined_rendering::PipelinedRenderingPlugin, render_resource::TextureFormat,
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use oneiroi::{
    glam as math,
    graph::{Context, Graph, Value},
    node::NodeRegistry,
    nodes::{
        instance,
        primitive::dim3::{self, SPHERE},
        surface,
    },
    program::{Program, ProgramBuilder, ProgramId},
};
use oneiroi_bevy::{CAMERA_NS, Oneiroi, OneiroiPlugin, SHADOW_NS};

#[derive(Clone, Copy, PartialEq)]
enum Of {
    Ours,
    /// Each entity with a shape of its own.
    Differ,
    /// Each entity in a colour of its own.
    Colours,
    /// Stretched, each another way.
    Stretched,
    /// A trunk with 64 leaves, which are copies on points.
    Trees,
    /// With eight layers of noise (or LAYERS, of DETAIL and TILE), each in one of 8 colours.
    Layers,
    /// Each with one of 16 images.
    Images,
    Bevys,
    /// Each on a layer of its own, so that none share a view, like entities
    /// whose materials are built differently.
    Alone,
}

#[derive(Clone, Copy, Default)]
struct Lights {
    sun: bool,
    sun_shadows: bool,
    points: usize,
    point_shadows: bool,
}

static PLACE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn main() {
    let number = |name: &str, or: u32| {
        let given = std::env::var(name).ok();
        given.map_or(or, |value| value.parse().expect("a number"))
    };
    let frames = number("FRAMES", 300) as usize;
    let size = UVec2::new(number("WIDTH", 2560), number("HEIGHT", 1440));
    let only = std::env::args().nth(1).unwrap_or_default();
    let sun = Lights {
        sun: true,
        ..default()
    };
    let shadows = Lights {
        sun_shadows: true,
        ..sun
    };
    let points = Lights { points: 8, ..sun };
    let all = Lights {
        points: 1,
        point_shadows: true,
        ..shadows
    };
    let lights = [
        ("pixels, sun", 1, sun),
        ("pixels, sun with shadows", 1, shadows),
        ("pixels, sun and 8 lamps", 1, points),
        ("500 objects, sun", 500, sun),
        ("500 objects, sun with shadows", 500, shadows),
        ("500 objects, sun and lamp with shadows", 500, all),
        ("2000 objects, sun with shadows", 2000, shadows),
    ];
    // Where the camera is: over all of them, among them, or in front with all behind.
    for (from, place) in [("above", 0), ("among", 1), ("away", 2)] {
        let scenes = [
            ("sun with shadows", 500, shadows),
            ("sun", 500, sun),
        ];
        for (light, count, lights) in scenes {
            for (who, of) in [("alone", Of::Alone), ("ours", Of::Ours), ("trees", Of::Trees)] {
                let name = format!("{from}, {count} {who}, {light}");
                if name.contains(&only) {
                    PLACE.store(place, Ordering::Relaxed);
                    run(&name, of, count, lights, frames, size);
                }
            }
        }
    }
    if std::env::var_os("OLD").is_none() {
        return;
    }
    for (name, count, lights) in lights {
        for of in [
            Of::Ours,
            Of::Differ,
            Of::Colours,
            Of::Stretched,
            Of::Trees,
            Of::Layers,
            Of::Images,
            Of::Bevys,
        ] {
            let who = match of {
                Of::Ours => "ours",
                Of::Differ if count > 1 => "all differ",
                Of::Differ => continue,
                Of::Colours => "other colours",
                Of::Stretched if count > 1 => "stretched",
                Of::Stretched => continue,
                Of::Trees => "trees",
                Of::Layers => "layers",
                Of::Images => "other images",
                Of::Bevys => "bevy",
                Of::Alone => continue,
            };
            let name = format!("{name}, {who}");
            if name.contains(&only) {
                run(&name, of, count, lights, frames, size);
            }
        }
    }
}

fn sphere(oneiroi: &mut Oneiroi) -> ProgramId {
    let mut b = ProgramBuilder::new("sphere");
    let radius = b.param_one_of::<f32>("radius", 1.0);
    let scale = b.constant(&[math::Vec3::ONE]);
    let sphere = b.node(&SPHERE, &[radius, scale]).unwrap()[0];
    b.output("surface", sphere);
    oneiroi.add_program(b.finish())
}

/// A sphere whose material is all of values: the first is its colour.
fn coloured(registry: &NodeRegistry, oneiroi: &Oneiroi, index: usize) -> Program {
    let mut graph = Graph::new("sphere in a colour");
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", 1.0f32).unwrap();
    let look = graph.add("material.output");
    let red = 0.2 + index as f32 * 1e-4;
    let color = Value::F32(vec![red, 0.8, 0.8]);
    graph.set(look, "base_color", color).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    let context = Context {
        registry,
        programs: oneiroi.programs(),
        graphs: &default(),
    };
    graph.lower(context).unwrap()
}

/// A sphere in layers of noise on its surface UV.
fn layers(registry: &NodeRegistry, oneiroi: &Oneiroi, index: usize) -> Program {
    let mut graph = Graph::new("sphere in layers");
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", 1.0f32).unwrap();
    let uv = graph.add("material.surface_uv");
    let look = graph.add("material.output");
    let mut last = None;
    let layers = std::env::var("LAYERS").map_or(8, |given| given.parse().expect("a number"));
    for layer in 0..layers {
        let noise = graph.add("value.noise");
        graph.connect(uv, "uv", noise, "vectors").unwrap();
        graph.set(noise, "scale", 2.0f32 + layer as f32).unwrap();
        for (name, port, or) in [("DETAIL", "detail", 2.0f32), ("TILE", "tile", 0.0)] {
            let given = std::env::var(name).map_or(or, |given| given.parse().expect("a number"));
            graph.set(noise, port, given).unwrap();
        }
        let mix = graph.add("value.mix");
        graph.connect(noise, "values", mix, "factor").unwrap();
        if let Some(last) = last {
            graph.connect(last, "vectors", mix, "a").unwrap();
        }
        let color = [0.2 + (index % 8) as f32 * 0.05, layer as f32 * 0.1, 0.5];
        graph.set(mix, "b", Value::F32(color.to_vec())).unwrap();
        last = Some(mix);
    }
    let last = last.unwrap();
    graph.connect(last, "vectors", look, "base_color").unwrap();
    // 0 as it decides itself, 1 live, 2 baked.
    let baking = std::env::var("BAKING").map_or(0u32, |given| given.parse().expect("a number"));
    graph.set(look, "baking", baking).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    let context = Context {
        registry,
        programs: oneiroi.programs(),
        graphs: &default(),
    };
    graph.lower(context).unwrap()
}

/// A sphere with an image on it.
fn imaged(registry: &NodeRegistry, oneiroi: &Oneiroi, index: usize) -> Program {
    let mut graph = Graph::new("sphere with an image");
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", 1.0f32).unwrap();
    let texture = graph.add("material.texture");
    let path = Value::Text(format!("embedded://bench{}.png", index % 16));
    graph.set(texture, "image", path).unwrap();
    let look = graph.add("material.output");
    graph.connect(texture, "color", look, "base_color").unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    let context = Context {
        registry,
        programs: oneiroi.programs(),
        graphs: &default(),
    };
    graph.lower(context).unwrap()
}

/// Makes the images there are: squares of 1024 pixels a side.
fn save_images(world: &World) {
    let files = world.resource::<EmbeddedAssetRegistry>();
    for index in 0..16u8 {
        let pixels = (0..1024u32 * 1024).flat_map(|at| {
            let (x, y) = (at % 1024 / 64, at / 1024 / 64);
            [index * 15, 200 * ((x + y) % 2) as u8, 128, 255]
        });
        let size = bevy::render::render_resource::Extent3d {
            width: 1024,
            height: 1024,
            ..default()
        };
        let image = Image::new(
            size,
            bevy::render::render_resource::TextureDimension::D2,
            pixels.collect(),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        let name = format!("bench{index}.png");
        let file = std::env::temp_dir().join(format!("oneiroi-{}-{name}", std::process::id()));
        image.try_into_dynamic().unwrap().save(&file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        files.insert_asset(file, name.as_ref(), bytes);
    }
}

/// A sphere with smaller ones around it as copies.
fn tree(registry: &NodeRegistry, oneiroi: &Oneiroi) -> Program {
    let mut graph = Graph::new("tree");
    let trunk = graph.add(SPHERE.id);
    graph.set(trunk, "radius", 0.6f32).unwrap();
    graph.add_output("trunk", trunk, "surface").unwrap();
    let points = graph.add("points.grid");
    graph.set(points, "count_x", 8u32).unwrap();
    graph.set(points, "count_z", 8u32).unwrap();
    graph.set(points, "spacing", 0.3f32).unwrap();
    let leaf = graph.add(SPHERE.id);
    graph.set(leaf, "radius", 0.13f32).unwrap();
    let leaves = graph.add(instance::INSTANCE.id);
    graph.connect(points, "points", leaves, "points").unwrap();
    graph.connect(leaf, "surface", leaves, "shape").unwrap();
    graph.add_output("leaves", leaves, "instances").unwrap();
    let context = Context {
        registry,
        programs: oneiroi.programs(),
        graphs: &default(),
    };
    graph.lower(context).unwrap()
}

fn run(name: &str, of: Of, count: usize, lights: Lights, frames: usize, size: UVec2) {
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
    let target = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
    let target = world.resource_mut::<Assets<Image>>().add(target);
    // One fills the picture, so every pixel is lit once.
    let side = (count as f32).sqrt().ceil();
    let eye = if count == 1 {
        Transform::from_xyz(0.0, 0.0, 1.2)
    } else {
        Transform::from_xyz(0.0, side * 2.0, side * 2.2).looking_at(Vec3::ZERO, Vec3::Y)
    };
    let eye = match PLACE.load(Ordering::Relaxed) {
        1 => Transform::from_xyz(0.0, 3.0, 0.0).looking_to(Vec3::new(1.0, -0.2, 0.3), Vec3::Y),
        2 => Transform::from_xyz(0.0, 3.0, side * 1.5).looking_to(Vec3::Z, Vec3::Y),
        _ => eye,
    };
    world.spawn((
        Camera3d::default(),
        Hdr,
        Tonemapping::None,
        Msaa::Off,
        RenderTarget::from(target),
        eye,
    ));
    if lights.sun {
        world.spawn((
            DirectionalLight {
                illuminance: 1500.0,
                shadow_maps_enabled: lights.sun_shadows,
                ..default()
            },
            Transform::from_xyz(2.0, 3.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
    for lamp in 0..lights.points {
        let around = lamp as f32 / lights.points as f32 * std::f32::consts::TAU;
        let at = Vec3::new(around.cos(), 0.0, around.sin()) * 0.6;
        let at = if count == 1 {
            at + Vec3::Z * 2.0
        } else {
            Vec3::Y * 8.0
        };
        world.spawn((
            PointLight {
                intensity: 200_000.0,
                range: 100.0,
                shadow_maps_enabled: lights.point_shadows,
                ..default()
            },
            Transform::from_translation(at),
        ));
    }
    let program = {
        let mut oneiroi = world.resource_mut::<Oneiroi>();
        let mut registry = NodeRegistry::new();
        registry.register(&SPHERE);
        surface::register_surface::<dim3::Sphere>(&mut registry);
        instance::register_shape::<dim3::Sphere>(&mut registry);
        *oneiroi.registry_mut() = registry;
        sphere(&mut oneiroi)
    };
    let mesh = world
        .resource_mut::<Assets<Mesh>>()
        .add(Sphere::new(1.0).mesh().uv(64, 32));
    let look = StandardMaterial {
        base_color: Color::linear_rgb(0.8, 0.8, 0.8),
        perceptual_roughness: 0.5,
        ..default()
    };
    let look = world.resource_mut::<Assets<StandardMaterial>>().add(look);
    let mut every = NodeRegistry::new();
    oneiroi::nodes::register(&mut every);
    if of == Of::Images {
        save_images(world);
    }
    let tree = (of == Of::Trees).then(|| {
        let mut oneiroi = world.resource_mut::<Oneiroi>();
        let program = tree(&every, &oneiroi);
        oneiroi.add_program(program)
    });
    // Another colour besides the one which fills the picture, hidden behind it.
    let hidden = (of == Of::Colours && count == 1) as usize;
    for index in 0..count + hidden {
        let (x, z) = (index as f32 % side, (index as f32 / side).floor());
        let half = (side - 1.0) / 2.0;
        let at = Transform::from_xyz((x - half) * 2.5, 0.0, (z - half) * 2.5);
        let at = match index < count {
            true => at,
            false => Transform::from_xyz(0.0, 0.0, -2.0).with_scale(Vec3::splat(0.01)),
        };
        match of {
            Of::Colours | Of::Layers | Of::Images => {
                let mut oneiroi = world.resource_mut::<Oneiroi>();
                let program = match of {
                    Of::Layers => layers(&every, &oneiroi, index),
                    Of::Images => imaged(&every, &oneiroi, index),
                    _ => coloured(&every, &oneiroi, index),
                };
                let program = oneiroi.add_program(program);
                let instance = oneiroi.instantiate(program);
                world.spawn((instance, at));
            }
            Of::Trees => {
                let mut oneiroi = world.resource_mut::<Oneiroi>();
                let instance = oneiroi.instantiate(tree.expect("it was made"));
                let turn = Quat::from_rotation_y(index as f32);
                world.spawn((instance, at.with_rotation(turn)));
            }
            Of::Stretched => {
                let mut oneiroi = world.resource_mut::<Oneiroi>();
                let instance = oneiroi.instantiate(program);
                let by = 0.5 + 0.5 * (index as f32 * 0.7).sin().abs();
                let at = at.with_scale(Vec3::new(by, 1.0, 1.0));
                world.spawn((instance, at));
            }
            Of::Alone => {
                let mut oneiroi = world.resource_mut::<Oneiroi>();
                let instance = oneiroi.instantiate(program);
                let layers = bevy::camera::visibility::RenderLayers::from_layers(&[0, index + 1]);
                world.spawn((instance, at, layers));
            }
            Of::Ours | Of::Differ => {
                let mut oneiroi = world.resource_mut::<Oneiroi>();
                let mut instance = oneiroi.instantiate(program);
                if of == Of::Differ {
                    let radius = 1.0 + index as f32 * 1e-4;
                    oneiroi.set(&mut instance, "radius", &[radius]).unwrap();
                }
                world.spawn((instance, at));
            }
            Of::Bevys => {
                world.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(look.clone()), at));
            }
        }
    }

    // Until every shader is there: pixels are shaded for some time.
    let start = Instant::now();
    let warm = std::env::var("WARM")
        .ok()
        .and_then(|warm| warm.parse().ok());
    let mut warmed = 0;
    let mut longest = 0.0f64;
    while start.elapsed().as_secs_f32() < warm.unwrap_or(6.0) {
        let frame = Instant::now();
        app.update();
        warmed += 1;
        // The first ones make everything there is.
        if warmed > 5 {
            longest = longest.max(frame.elapsed().as_secs_f64() * 1e3);
        }
    }
    let mut found: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    // What is not measured anymore keeps its last value, like a map nothing is drawn into.
    let mut last: BTreeMap<String, Instant> = BTreeMap::new();
    let mut measured = 0;
    for _ in 0..frames {
        let start = Instant::now();
        app.update();
        let mut add = |name: &str, value: f64| {
            found.entry(name.to_owned()).or_default().push(value);
        };
        add("cpu frame ms", start.elapsed().as_secs_f64() * 1e3);
        let ns = |of: &std::sync::atomic::AtomicU64| of.load(Ordering::Relaxed) as f64;
        add("cpu prepare camera ms", ns(&CAMERA_NS) / 1e6);
        add("cpu prepare shadows ms", ns(&SHADOW_NS) / 1e6);
        let mut sums: BTreeMap<String, f64> = BTreeMap::new();
        for diagnostic in app.world().resource::<DiagnosticsStore>().iter() {
            let path = diagnostic.path().as_str();
            let gpu = path.ends_with("elapsed_gpu");
            if !gpu && !path.ends_with("fragment_shader_invocations") {
                continue;
            }
            let Some(now) = diagnostic.measurement() else {
                continue;
            };
            let before = last.insert(path.to_owned(), now.time);
            if before.is_none_or(|before| before == now.time) {
                continue;
            }
            let value = now.value;
            // All maps of all lights are one line.
            let key = match path.find("oneiroi_shadow_map_") {
                Some(_) => "gpu oneiroi_shadow_maps".to_owned(),
                None => path.replace("render/", if gpu { "gpu " } else { "" }),
            };
            *sums.entry(key).or_default() += value;
        }
        measured += usize::from(!sums.is_empty());
        for (name, value) in sums {
            add(&name, value);
        }
    }
    println!("\n{name}");
    for (name, values) in &mut found {
        if name.starts_with("gpu ") {
            // In a frame without it, it took no time.
            values.resize(measured, 0.0);
        }
    }
    println!("  longest frame while warming ms: {longest:.3}");
    println!("  {:?}", app.world().resource::<Oneiroi>().stats());
    for (what, mut values) in found {
        values.sort_by(f64::total_cmp);
        let at = |share: f64| values[((values.len() - 1) as f64 * share) as usize];
        if at(0.5) > 0.0005 {
            println!("  {what}: {:.3} (p95 {:.3})", at(0.5), at(0.95));
        }
    }
}
