//! Pictures of what oneiroi draws in Bevy's main pass, next to what Bevy
//! draws itself.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use bevy::{
    asset::{RenderAssetUsages, io::embedded::EmbeddedAssetRegistry},
    camera::{Hdr, RenderTarget, visibility::RenderLayers},
    core_pipeline::tonemapping::Tonemapping,
    diagnostic::{DiagnosticPath, DiagnosticsStore},
    image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    light::NotShadowCaster,
    prelude::*,
    render::{
        RenderApp, RenderPlugin,
        diagnostic::RenderDiagnosticsPlugin,
        gpu_readback::{Readback, ReadbackComplete},
        pipelined_rendering::PipelinedRenderingPlugin,
        render_resource::{
            Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
            TextureViewDimension,
        },
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use oneiroi::{
    glam as math,
    graph::{Context, Graph, Library, NodeId, Value},
    material::{ColorSpace, Lighting},
    node::NodeRegistry,
    nodes::{
        curve::Pose,
        primitive::dim3::{self, SPHERE},
        reference::{self, REFERENCE},
        surface, with_defaults,
    },
    program::{ProgramBuilder, ProgramId},
    types::Bounds,
};

use crate::{
    GraphLibrary, Oneiroi, OneiroiGraph, OneiroiInstance, OneiroiPlugin, ShowAsMesh, render,
    shadows::Shadows,
};

const SIZE: usize = 128;

/// In lux, so that nothing is brighter than a picture can show.
const ILLUMINANCE: f32 = 1500.0;

type Picture = Vec<[u8; 4]>;

/// A device in software takes every core there is, so one at a time.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An app with a camera whose pictures come back.
struct Studio {
    app: App,
    latest: Arc<Mutex<Option<Picture>>>,
}

impl Studio {
    /// With a sun from the right, a dim blue light from around and a camera
    /// at `z = 4` which looks at the origin.
    fn new(msaa: Msaa) -> Self {
        Self::rendering(msaa, false)
    }

    /// [`Studio::new`], with the render world a frame behind the main world
    /// on a thread of its own if it is `pipelined`, as in a game.
    fn rendering(msaa: Msaa, pipelined: bool) -> Self {
        Self::drawing(NodeRegistry::with_places(), msaa, pipelined)
    }

    /// [`Studio::rendering`] with nodes which keep references as `registry` says.
    fn drawing(mut registry: NodeRegistry, msaa: Msaa, pipelined: bool) -> Self {
        let mut app = App::new();
        let mut plugins = DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .disable::<WinitPlugin>();
        if !pipelined {
            plugins = plugins.disable::<PipelinedRenderingPlugin>();
        }
        app.add_plugins((plugins, OneiroiPlugin, RenderDiagnosticsPlugin))
            .insert_resource(ClearColor(Color::BLACK))
            .insert_resource(GlobalAmbientLight {
                color: Color::linear_rgb(0.5, 0.7, 1.0),
                brightness: 150.0,
                ..default()
            });
        app.finish();
        app.cleanup();

        let size = SIZE as u32;
        let mut target = Image::new_target_texture(size, size, TextureFormat::Rgba8UnormSrgb, None);
        target.asset_usage = RenderAssetUsages::RENDER_WORLD;
        target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        let world = app.world_mut();
        let target = world.resource_mut::<Assets<Image>>().add(target);
        world.spawn((
            Camera3d::default(),
            Hdr,
            Tonemapping::None,
            msaa,
            RenderTarget::from(target.clone()),
            Transform::from_xyz(0.0, 0.0, 4.0),
        ));
        world.spawn((
            DirectionalLight {
                color: Color::linear_rgb(1.0, 0.9, 0.8),
                illuminance: ILLUMINANCE,
                ..default()
            },
            Transform::from_xyz(3.0, 2.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
        let latest = Arc::new(Mutex::new(None));
        let picture = latest.clone();
        world
            .spawn(Readback::texture(target))
            .observe(move |read: On<ReadbackComplete>| {
                *picture.lock().unwrap() = Some(read.data.as_chunks().0.to_vec());
            });

        let mut studio = Self { app, latest };
        // Only what is drawn here, or every shader there is gets compiled.
        registry.register(&SPHERE);
        surface::register_surface::<dim3::Sphere>(&mut registry);
        reference::register_shape::<dim3::Sphere>(&mut registry);
        studio.oneiroi().registry = registry;
        // As round as the finest mesh.
        studio.oneiroi().coarseness = 0.1;
        // The engine has the device after the first frame. Everything with a
        // kernel runs on it from then on, however little it is.
        studio.app.update();
        let mut oneiroi = studio.oneiroi();
        let gpu = oneiroi.engine.executor_mut().gpu_mut();
        let gpu = gpu.expect("there is a device");
        gpu.wait_for_pipelines();
        gpu.set_processor_choice(oneiroi::gpu::ProcessorChoice::Device);
        studio
    }

    /// What the camera sees once every shader is there and nothing changes
    /// anymore.
    fn picture(&mut self) -> Picture {
        let mut before: Option<Picture> = None;
        let mut same = 0;
        let start = std::time::Instant::now();
        // A render world on its own thread doesn't tell what it waits for.
        let rests = match self.app.get_sub_app(RenderApp) {
            Some(_) => 6,
            None => 60,
        };
        while same < rests {
            assert!(start.elapsed().as_secs() < 300, "it never came to rest");
            self.app.update();
            let latest = self.latest.lock().unwrap().take();
            let Some(latest) = latest else {
                continue;
            };
            let compiling = render::compiling(&self.app);
            same = match before.as_ref() == Some(&latest) && !compiling && latest.iter().any(is_lit)
            {
                true => same + 1,
                false => 0,
            };
            before = Some(latest);
            if compiling || rests > 6 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        before.expect("it is the same as the one before")
    }

    /// How many triangles of ours were drawn in the last pictures, on a device which
    /// counts them.
    fn triangles(&self) -> Option<f64> {
        let path = DiagnosticPath::new("render/oneiroi_main/clipper_invocations");
        let counts = self.app.world().resource::<DiagnosticsStore>();
        counts.get(&path)?.value()
    }

    /// Leaves only the light from around.
    fn lights_out(&mut self) {
        let world = self.app.world_mut();
        let mut suns = world.query_filtered::<Entity, With<DirectionalLight>>();
        for sun in suns.iter(world).collect::<Vec<_>>() {
            world.despawn(sun);
        }
    }

    fn shadows_out(&mut self) {
        self.cast_shadows(false);
    }

    fn shadows_in(&mut self) {
        self.cast_shadows(true);
    }

    fn cast_shadows(&mut self, cast: bool) {
        let world = self.app.world_mut();
        for mut light in world.query::<&mut DirectionalLight>().iter_mut(world) {
            light.shadow_maps_enabled = cast;
        }
        for mut light in world.query::<&mut PointLight>().iter_mut(world) {
            light.shadow_maps_enabled = cast;
        }
        for mut light in world.query::<&mut SpotLight>().iter_mut(world) {
            light.shadow_maps_enabled = cast;
        }
    }

    fn on_camera(&mut self, bundle: impl Bundle) {
        let world = self.app.world_mut();
        let camera = world
            .query_filtered::<Entity, With<Camera3d>>()
            .single(world);
        world.entity_mut(camera.unwrap()).insert(bundle);
    }

    fn oneiroi(&mut self) -> Mut<'_, Oneiroi> {
        self.app.world_mut().resource_mut::<Oneiroi>()
    }

    fn spawn(&mut self, program: ProgramId, at: Transform) -> Entity {
        let instance = self.oneiroi().instantiate(program);
        self.app.world_mut().spawn((instance, at)).id()
    }

    fn spawn_mesh(&mut self, mesh: Mesh, look: StandardMaterial, at: Transform) -> Entity {
        let world = self.app.world_mut();
        let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
        let look = world.resource_mut::<Assets<StandardMaterial>>().add(look);
        world.spawn((Mesh3d(mesh), MeshMaterial3d(look), at)).id()
    }
}

/// The default material of oneiroi, as one of Bevy.
fn default_look() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::linear_rgb(0.8, 0.8, 0.8),
        perceptual_roughness: 0.5,
        ..default()
    }
}

/// A sphere with a radius of 1, and its mesh.
fn sphere(oneiroi: &mut Oneiroi) -> ProgramId {
    let mut b = ProgramBuilder::new("sphere");
    let radius = b.constant(&[1.0f32]);
    let scale = b.constant(&[math::Vec3::ONE]);
    let sphere = b.node(&SPHERE, &[radius, scale]).unwrap()[0];
    let tolerance = b.constant(&[0.0005f32]);
    let mesh = surface::mesh(&mut b, oneiroi.registry(), sphere, tolerance).unwrap();
    b.output("surface", sphere);
    for (name, slot) in mesh {
        b.output(name, slot);
    }
    oneiroi.add_program(b.finish())
}

fn is_lit(pixel: &[u8; 4]) -> bool {
    pixel[..3].iter().any(|&channel| channel > 8)
}

/// Asserts that `ours` shows what `bevys` does: covers the same pixels but
/// for a few along the edge, and is as bright.
fn assert_alike(ours: &Picture, bevys: &Picture, what: &str) {
    let covered = bevys.iter().filter(|pixel| is_lit(pixel)).count();
    assert!(covered > SIZE * SIZE / 20, "{what}: {covered} covered");
    let pairs = || ours.iter().zip(bevys);
    let edge = pairs().filter(|(a, b)| is_lit(a) != is_lit(b)).count();
    let (mut sum, mut off) = (0, 0);
    for (a, b) in pairs().filter(|(a, b)| is_lit(a) && is_lit(b)) {
        let by = (0..3).map(|channel| a[channel].abs_diff(b[channel])).max();
        let by = u32::from(by.expect("there are three channels"));
        sum += by;
        off += usize::from(by > 12);
    }
    let mean = sum as f32 / covered as f32;
    let found = format!("{what}: {mean} off, {off} far off, {edge} at the edge of {covered}");
    println!("{found}");
    assert!(edge * 50 < covered, "{found}");
    assert!(mean < 4.0 && off * 25 < covered, "{found}");
}

/// The same sphere under the same lights, once from oneiroi and once from
/// Bevy: as it is, stretched and turned, where a normal turned like a point
/// is lit wrong, and mirrored, where triangles go the other way around.
#[test]
fn a_surface_is_lit_like_the_same_mesh_of_bevy() {
    let _one = one_at_a_time();
    let places = [
        ("as it is", Transform::default()),
        (
            "stretched and turned",
            Transform {
                translation: Vec3::new(0.3, -0.2, -0.5),
                rotation: Quat::from_euler(EulerRot::XYZ, 0.4, 0.3, 0.8),
                scale: Vec3::new(0.4, 1.5, 0.7),
            },
        ),
        (
            "mirrored",
            Transform {
                translation: Vec3::new(-0.3, 0.1, 0.0),
                rotation: Quat::from_rotation_z(-0.6),
                scale: Vec3::new(-0.5, 1.2, 1.0),
            },
        ),
    ];
    for msaa in [Msaa::Off, Msaa::Sample4] {
        let mut studio = Studio::new(msaa);
        let sphere = sphere(&mut studio.oneiroi());
        for (name, at) in places {
            let entity = studio.spawn(sphere, at);
            let ours = studio.picture();
            let stats = studio.oneiroi().stats();
            assert_eq!((stats.drawn, stats.meshes), (1, 0));
            studio.app.world_mut().despawn(entity);

            let mesh = Sphere::new(1.0).mesh().uv(128, 64);
            // A sphere is its own mirror image, and Bevy culls the wrong side
            // of a mesh which is mirrored.
            let at = Transform {
                scale: at.scale.abs(),
                ..at
            };
            let entity = studio.spawn_mesh(mesh, default_look(), at);
            let bevys = studio.picture();
            studio.app.world_mut().despawn(entity);
            assert_alike(&ours, &bevys, &format!("{name}, {msaa:?}"));
        }
    }
}

/// Puts lights into a studio whose own are out.
type LightUp = fn(&mut Studio);

/// A box of Bevy between the origin and a light at `from`.
fn shade_from(studio: &mut Studio, from: Vec3) {
    let at = Transform::from_translation(from * 0.5);
    studio.spawn_mesh(Cuboid::from_length(0.5).into(), default_look(), at);
}

/// Where the light of [`point_light`] comes from.
const RIGHT: Vec3 = Vec3::new(2.4, 1.6, 2.4);

/// Where the light of [`spot_light`] comes from.
const LEFT: Vec3 = Vec3::new(-2.4, 1.6, 2.4);

fn point_light(studio: &mut Studio) {
    let light = PointLight {
        color: Color::linear_rgb(1.0, 0.8, 0.5),
        intensity: 400_000.0,
        shadow_maps_enabled: true,
        ..default()
    };
    let at = Transform::from_translation(RIGHT);
    studio.app.world_mut().spawn((light, at));
}

fn spot_light(studio: &mut Studio) {
    let light = SpotLight {
        intensity: 400_000.0,
        shadow_maps_enabled: true,
        ..default()
    };
    let at = Transform::from_translation(LEFT).looking_at(Vec3::ZERO, Vec3::Y);
    studio.app.world_mut().spawn((light, at));
}

fn sun(studio: &mut Studio, from: Vec3) {
    let light = DirectionalLight {
        illuminance: ILLUMINANCE,
        shadow_maps_enabled: true,
        ..default()
    };
    let at = Transform::from_translation(from).looking_at(Vec3::ZERO, Vec3::Y);
    studio.app.world_mut().spawn((light, at));
}

fn two_suns(studio: &mut Studio) {
    for from in [LEFT, RIGHT] {
        sun(studio, from);
        shade_from(studio, from);
    }
}

/// Light from around, another colour from each side.
fn environment(studio: &mut Studio) {
    let sides: [[u8; 4]; 6] = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
        [0, 255, 255, 255],
        [255, 0, 255, 255],
    ];
    let mut cube = Image::new(
        Extent3d {
            depth_or_array_layers: 6,
            ..default()
        },
        TextureDimension::D2,
        sides.concat(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    cube.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    let world = studio.app.world_mut();
    let cube = world.resource_mut::<Assets<Image>>().add(cube);
    studio.on_camera(EnvironmentMapLight {
        diffuse_map: cube.clone(),
        specular_map: cube,
        intensity: 400.0,
        ..default()
    });
}

fn sun_in_fog(studio: &mut Studio) {
    two_suns(studio);
    studio.on_camera(DistanceFog {
        color: Color::linear_rgb(0.1, 0.3, 0.1),
        falloff: FogFalloff::Linear {
            start: 2.5,
            end: 5.0,
        },
        ..default()
    });
}

/// Without a pass of its own for it, colours are tonemapped where they are
/// drawn.
fn sun_without_hdr(studio: &mut Studio) {
    two_suns(studio);
    studio.on_camera(Tonemapping::TonyMcMapface);
    let world = studio.app.world_mut();
    let camera = world
        .query_filtered::<Entity, With<Camera3d>>()
        .single(world);
    world.entity_mut(camera.unwrap()).remove::<Hdr>();
}

/// Asserts that a sphere from oneiroi looks like one from Bevy in the light of
/// `light`, with a box of Bevy which throws its shadow on it if it is
/// `shaded`.
fn assert_lit_alike(light: LightUp, shaded: bool) {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.lights_out();
    light(&mut studio);
    let sphere = sphere(&mut studio.oneiroi());
    let entity = studio.spawn(sphere, Transform::default());
    let ours = studio.picture();
    if shaded {
        studio.shadows_out();
        let bright = studio.picture();
        studio.shadows_in();
        let darker = ours
            .iter()
            .zip(&bright)
            .filter(|(a, b)| a[0].saturating_add(12) < b[0]);
        let darker = darker.count();
        assert!(darker > 100, "only {darker} pixels are in the shadow");
    }
    studio.app.world_mut().despawn(entity);

    let mesh = Sphere::new(1.0).mesh().uv(128, 64);
    studio.spawn_mesh(mesh, default_look(), Transform::default());
    let bevys = studio.picture();
    assert_alike(&ours, &bevys, "the sphere");
}

#[test]
fn a_point_light_and_its_shadows_look_like_on_a_mesh() {
    let light: LightUp = |studio| {
        point_light(studio);
        shade_from(studio, RIGHT);
    };
    assert_lit_alike(light, true);
}

#[test]
fn a_spot_light_and_its_shadows_look_like_on_a_mesh() {
    let light: LightUp = |studio| {
        spot_light(studio);
        shade_from(studio, LEFT);
    };
    assert_lit_alike(light, true);
}

#[test]
fn several_suns_and_their_shadows_look_like_on_a_mesh() {
    assert_lit_alike(two_suns, true);
}

#[test]
fn an_environment_map_looks_like_on_a_mesh() {
    assert_lit_alike(environment, false);
}

#[test]
fn fog_looks_like_on_a_mesh() {
    assert_lit_alike(sun_in_fog, true);
}

#[test]
fn a_camera_without_hdr_shows_the_colours_of_a_mesh() {
    assert_lit_alike(sun_without_hdr, true);
}

/// A graph of a library is drawn like a program, and a library which changes
/// is seen without anything done to the entity.
#[test]
fn a_changed_library_changes_the_picture() {
    let library = |radius: f32| {
        let mut graph = Graph::new("ball");
        let sphere = graph.add("surface.sphere");
        graph.set(sphere, "radius", radius).unwrap();
        graph.add_output("surface", sphere, "surface").unwrap();
        let mut library = Library::new();
        library.insert(graph);
        GraphLibrary(library)
    };
    let covered = |picture: &Picture| picture.iter().filter(|pixel| is_lit(pixel)).count();

    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let sphere = sphere(&mut studio.oneiroi());
    let entity = studio.spawn(sphere, Transform::default());
    let program = studio.picture();
    studio.app.world_mut().despawn(entity);

    let world = studio.app.world_mut();
    let handle = world
        .resource_mut::<Assets<GraphLibrary>>()
        .add(library(1.0));
    world.spawn(OneiroiGraph::new(handle.clone(), "ball"));
    let graph = studio.picture();
    assert!(graph == program, "the graph is drawn unlike the program");

    let world = studio.app.world_mut();
    let mut libraries = world.resource_mut::<Assets<GraphLibrary>>();
    *libraries.get_mut(&handle).unwrap() = library(0.5);
    let smaller = studio.picture();
    let (before, after) = (covered(&graph), covered(&smaller));
    // Half as wide, a bit less for how close the sphere is.
    assert!(after * 3 < before && after * 6 > before, "{before} {after}");
}

/// Of a sphere which is drawn coarsely, all that faces away from the sun
/// looks as it does without one. Along the outline triangles which face the
/// camera have normals which point a little away from it.
#[test]
fn the_sun_does_not_reach_the_outline_of_the_dark_side() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.oneiroi().coarseness = 4.0;
    let sphere = sphere(&mut studio.oneiroi());
    studio.spawn(sphere, Transform::default());
    let lit = studio.picture();
    let world = studio.app.world_mut();
    let mut suns = world.query::<&mut DirectionalLight>();
    suns.single_mut(world).unwrap().illuminance = 0.0;
    let unlit = studio.picture();

    // Seen from the front the sun is towards (3, 2), and the camera sees the
    // sphere a little larger than half of the picture.
    let sun = Vec2::new(3.0, 2.0).normalize();
    let (mut dark, mut reached) = (0, 0);
    for (index, (lit, unlit)) in lit.iter().zip(&unlit).enumerate() {
        let half = SIZE as f32 / 2.0;
        let (x, y) = ((index % SIZE) as f32, (index / SIZE) as f32);
        let from_middle = Vec2::new(x + 0.5 - half, half - y - 0.5);
        if is_lit(unlit) && from_middle.dot(sun) < -0.45 * half {
            dark += 1;
            reached += usize::from(lit != unlit);
        }
    }
    assert!(dark > 100, "only {dark} pixels face away");
    assert_eq!(reached, 0, "of {dark} pixels which face away");
}

/// What is too small to see is as much larger in pixels as the window is scaled, the
/// same as if everything is asked for coarser by that much.
#[test]
fn a_scaled_window_is_drawn_coarser() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let sphere = sphere(&mut studio.oneiroi());
    studio.spawn(sphere, Transform::default());
    studio.oneiroi().coarseness = 1.0;
    let usual = studio.picture();
    studio.oneiroi().coarseness = 8.0;
    let coarser = studio.picture();
    studio.oneiroi().coarseness = 1.0;
    let world = studio.app.world_mut();
    let mut cameras = world.query::<(&mut RenderTarget, &mut Projection)>();
    let (mut target, mut projection) = cameras.single_mut(world).unwrap();
    // Bevy looks at the target again when a window changes, but not for this.
    projection.set_changed();
    let RenderTarget::Image(image) = &mut *target else {
        panic!("the camera draws into an image");
    };
    image.scale_factor = 8.0;
    let scaled = studio.picture();
    assert!(coarser != usual);
    assert!(scaled == coarser);
}

/// A frame which takes longer than its budget is drawn coarser, down to half of what can
/// be seen, and finer again without one.
#[test]
fn a_frame_which_takes_too_long_is_drawn_coarser() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let sphere = sphere(&mut studio.oneiroi());
    studio.spawn(sphere, Transform::default());
    studio.oneiroi().coarseness = 4.0;
    let usual = studio.picture();
    studio.oneiroi().coarseness = 8.0;
    let coarser = studio.picture();
    assert!(coarser != usual);

    studio.oneiroi().coarseness = 4.0;
    let strain = |studio: &Studio| {
        let render = studio.app.sub_app(RenderApp);
        render.world().resource::<render::Budget>().strain
    };
    // No device is done with one in this time, and any with one in an hour.
    for (budget, settled, picture) in [
        (Duration::from_nanos(1), 2.0, &coarser),
        (Duration::from_secs(3600), 1.0, &usual),
    ] {
        studio.oneiroi().frame_budget = Some(budget);
        let start = Instant::now();
        while strain(&studio) != settled {
            assert!(start.elapsed().as_secs() < 60, "{budget:?}");
            studio.app.update();
        }
        assert!(studio.picture() == *picture, "{budget:?}");
    }
    studio.oneiroi().frame_budget = Some(Duration::from_nanos(1));
    while strain(&studio) == 1.0 {
        studio.app.update();
    }
    studio.oneiroi().frame_budget = None;
    assert!(studio.picture() == usual);
    assert_eq!(strain(&studio), 1.0);
}

/// A wall of Bevy in front of the left half of a sphere and one behind the
/// right half: each hides the other where it is nearer.
#[test]
fn surfaces_and_meshes_hide_each_other() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Sample4);
    let sphere = sphere(&mut studio.oneiroi());
    studio.spawn(sphere, Transform::default());
    let red = StandardMaterial {
        base_color: Color::linear_rgb(1.0, 0.0, 0.0),
        unlit: true,
        ..default()
    };
    let wall = Mesh::from(Rectangle::new(4.0, 8.0));
    let in_front = Transform::from_xyz(-2.0, 0.0, 1.5);
    studio.spawn_mesh(wall.clone(), red.clone(), in_front);
    studio.spawn_mesh(wall, red, Transform::from_xyz(2.0, 0.0, -1.5));

    let picture = studio.picture();
    let at = |x: usize| picture[SIZE / 2 * SIZE + x];
    let is_red = |[r, g, b, _]: [u8; 4]| r > 200 && g < 8 && b < 8;
    let middle = SIZE / 2;
    assert!(is_red(at(middle - 20)), "the wall in front is hidden");
    assert!(is_red(at(SIZE - 8)), "the wall behind is missing");
    let sphere = at(middle + 20);
    assert!(is_lit(&sphere) && !is_red(sphere), "the sphere is hidden");
}

/// To draw references the CPU has to know how large their shape is, which the GPU
/// computed. It comes back some frames later, and what was drawn before stays
/// until then, also when the shape changes in every frame.
#[test]
fn references_to_what_changes_in_every_frame_are_always_there() {
    let _one = one_at_a_time();
    for pipelined in [false, true] {
        follow_references(Studio::rendering(Msaa::Off, pipelined));
    }
}

fn follow_references(mut studio: Studio) {
    let program = {
        let mut oneiroi = studio.oneiroi();
        let mut b = ProgramBuilder::new("references");
        let radius = b.param_one_of::<f32>("radius", 0.4);
        let scale = b.constant(&[math::Vec3::ONE]);
        let sphere = b.node(&SPHERE, &[radius, scale]).unwrap()[0];
        let points = [-1.0, 1.0].map(|x| Pose {
            position: math::Vec3::new(x, 0.0, 0.0),
            tangent: math::Vec3::Z,
            normal: math::Vec3::X,
            binormal: math::Vec3::Y,
        });
        let points = b.constant(&points);
        let registry = oneiroi.registry();
        let references = with_defaults(&mut b, registry, &REFERENCE, &[points, sphere]).unwrap()[0];
        b.output("references", references);
        oneiroi.add_program(b.finish())
    };
    let entity = studio.spawn(program, Transform::default());
    let picture = studio.picture();
    let covered = |picture: &Picture, from: usize, to: usize| {
        let row = &picture[SIZE / 2 * SIZE..][from..to];
        row.iter().filter(|pixel| is_lit(pixel)).count()
    };
    let half = SIZE / 2;
    let (left, right) = (covered(&picture, 0, half), covered(&picture, half, SIZE));
    assert!(left > 15 && left.abs_diff(right) <= 1, "{left} and {right}");
    assert!(!is_lit(&picture[half * SIZE + half]), "both are one");

    let mut widths = Vec::new();
    for frame in 1..=40 {
        let world = studio.app.world_mut();
        let mut instance = world.entity_mut(entity).take::<OneiroiInstance>().unwrap();
        let radius = 0.4 + 0.008 * frame as f32;
        let mut oneiroi = world.resource_mut::<Oneiroi>();
        oneiroi.set(&mut instance, "radius", &[radius]).unwrap();
        world.entity_mut(entity).insert(instance);
        studio.app.update();
        if let Some(picture) = studio.latest.lock().unwrap().take() {
            widths.push(covered(&picture, 0, half));
        }
    }
    let first = widths.first().expect("some came back");
    assert!(first + 1 >= left, "{left}, then {widths:?}");
    let grows = widths.windows(2).all(|pair| pair[1] + 1 >= pair[0]);
    let last = *widths.last().expect("some came back");
    let oneiroi = studio.oneiroi();
    let gpu = oneiroi.engine.executor().gpu().expect("there is a device");
    assert!(gpu.stats().downloads > 4, "the CPU knew the shape already");
    assert!(grows && last > left + 8, "{left}, then {widths:?}");
}

/// The same instance as a mesh of Bevy and back again, drawn once either way.
#[test]
fn an_instance_is_a_mesh_where_it_is_asked_for() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let sphere = sphere(&mut studio.oneiroi());
    let entity = studio.spawn(sphere, Transform::default());
    let world = studio.app.world_mut();
    let look = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(default_look());
    world.entity_mut(entity).insert(MeshMaterial3d(look));

    let drawn = studio.picture();
    assert!(!studio.app.world().entity(entity).contains::<Mesh3d>());
    studio.app.world_mut().entity_mut(entity).insert(ShowAsMesh);
    let mesh = studio.picture();
    assert!(studio.app.world().entity(entity).contains::<Mesh3d>());
    let stats = studio.oneiroi().stats();
    assert_eq!((stats.drawn, stats.meshes), (0, 1));
    assert_alike(&drawn, &mesh, "as a mesh");

    studio
        .app
        .world_mut()
        .entity_mut(entity)
        .remove::<ShowAsMesh>();
    assert_eq!(studio.picture(), drawn);
    assert!(!studio.app.world().entity(entity).contains::<Mesh3d>());
}

/// Makes a file of `image` at `path` of the embedded assets.
fn save(studio: &Studio, path: &str, image: &Image) {
    let file = std::env::temp_dir().join(format!("oneiroi-{}-{path}", std::process::id()));
    let picture = image.clone().try_into_dynamic().unwrap();
    picture.save(&file).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let files = studio.app.world().resource::<EmbeddedAssetRegistry>();
    files.insert_asset(file, path.as_ref(), bytes);
}

/// An image of `side` by `side` pixels.
fn image(side: u32, format: TextureFormat, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Image {
    let pixels = (0..side * side).flat_map(|at| pixel(at % side, at / side));
    let size = Extent3d {
        width: side,
        height: side,
        ..default()
    };
    let mut image = Image::new(
        size,
        TextureDimension::D2,
        pixels.collect(),
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

/// A sphere with a radius of 1 whose colour is the file at `path`, once for
/// every unit of x and y.
fn sphere_graph(path: &str, color: ColorSpace, lit: Lighting) -> Graph {
    let mut graph = Graph::new("sphere with an image");
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", 1.0f32).unwrap();
    let position = graph.add("material.position");
    let texture = graph.add("material.texture");
    graph.connect(position, "position", texture, "uv").unwrap();
    let path = Value::Text(format!("embedded://{path}"));
    graph.set(texture, "image", path).unwrap();
    graph.set(texture, "color_space", color as u32).unwrap();
    let look = graph.add("material.output");
    graph.connect(texture, "color", look, "base_color").unwrap();
    graph.set(look, "lighting", lit as u32).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    graph
}

/// The program of [`sphere_graph`].
fn sphere_with(oneiroi: &mut Oneiroi, path: &str, color: ColorSpace, lit: Lighting) -> ProgramId {
    add_graph(oneiroi, &sphere_graph(path, color, lit))
}

fn add_graph(oneiroi: &mut Oneiroi, graph: &Graph) -> ProgramId {
    let mut registry = match oneiroi.registry.has_places() {
        true => NodeRegistry::with_places(),
        false => NodeRegistry::new(),
    };
    oneiroi::nodes::register(&mut registry);
    let context = Context {
        registry: &registry,
        programs: oneiroi.programs(),
        graphs: &default(),
    };
    let program = graph.lower(context).unwrap();
    oneiroi.add_program(program)
}

/// A colour from a file is what Bevy makes of the same image on its own mesh,
/// also once the file has changed.
#[test]
fn an_image_looks_like_on_a_mesh() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let blocks = |format, turn: u32| {
        image(4, format, move |x, y| {
            let (x, y) = if turn == 0 { (x, y) } else { (3 - y, x) };
            [60 * x as u8 + 40, 60 * y as u8 + 40, 120, 255]
        })
    };
    let formats = [
        (ColorSpace::Srgb, TextureFormat::Rgba8UnormSrgb, "color.png"),
        (ColorSpace::Linear, TextureFormat::Rgba8Unorm, "data.png"),
    ];
    for (color, format, path) in formats {
        save(&studio, path, &blocks(TextureFormat::Rgba8UnormSrgb, 0));
        let program = sphere_with(&mut studio.oneiroi(), path, color, Lighting::Lit);
        let entity = studio.spawn(program, Transform::default());
        let ours = studio.picture();
        // As a file which is saved again while it is seen.
        let world = studio.app.world_mut();
        let server = world.resource::<AssetServer>();
        let shown: Handle<Image> = server.get_handle(format!("embedded://{path}")).unwrap();
        let mut images = world.resource_mut::<Assets<Image>>();
        images.get_mut(&shown).unwrap().data = blocks(format, 1).data;
        drop(shown);
        let turned = studio.picture();
        studio.app.world_mut().despawn(entity);
        assert!(ours.iter().zip(&turned).filter(|(a, b)| a != b).count() > 1000);

        for (turn, ours) in [ours, turned].iter().enumerate() {
            let mut mesh = Sphere::new(1.0).mesh().uv(128, 64);
            let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
            let uvs = positions
                .as_float3()
                .unwrap()
                .iter()
                .map(|at| [at[0], at[1]]);
            let uvs: Vec<_> = uvs.collect();
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
            let image = blocks(format, turn as u32);
            let world = studio.app.world_mut();
            let image = world.resource_mut::<Assets<Image>>().add(image);
            let look = StandardMaterial {
                base_color: Color::WHITE,
                base_color_texture: Some(image),
                ..default_look()
            };
            let entity = studio.spawn_mesh(mesh, look, Transform::default());
            let bevys = studio.picture();
            studio.app.world_mut().despawn(entity);
            assert_alike(ours, &bevys, &format!("{path} turned {turn} times"));
        }
    }
}

/// A sphere of ours throws the shadow on a wall of Bevy which one of Bevy
/// throws, and none where it is not to. So does one the camera does not see,
/// which is far in front of what the shadow map of a sun covers.
#[test]
fn a_surface_throws_the_shadow_of_a_mesh() {
    let _one = one_at_a_time();
    let near = Transform::from_scale(Vec3::splat(0.5));
    let far = Transform::from_translation(RIGHT * 12.0).with_scale(Vec3::splat(0.8));
    let lights: [(&str, LightUp, Transform); 4] = [
        ("point light", point_light, near),
        ("spot light", spot_light, near),
        ("sun", |studio| sun(studio, RIGHT), near),
        ("sun, from afar", |studio| sun(studio, RIGHT), far),
    ];
    for (name, light, at) in lights {
        let mut studio = Studio::new(Msaa::Off);
        studio.lights_out();
        light(&mut studio);
        let wall = Transform::from_xyz(0.0, 0.0, -1.0);
        studio.spawn_mesh(Rectangle::new(4.0, 4.0).into(), default_look(), wall);
        let sphere = sphere(&mut studio.oneiroi());
        let entity = studio.spawn(sphere, at);
        let ours = studio.picture();
        let mut spared = studio.app.world_mut().entity_mut(entity);
        spared.insert(NotShadowCaster);
        let without = studio.picture();
        let both = ours.iter().zip(&without);
        let shadow = both.filter(|(a, b)| a[0].saturating_add(12) < b[0]);
        let shadow = shadow.count();
        assert!(shadow > 300, "{name}: only {shadow} pixels are darker");
        studio.app.world_mut().despawn(entity);

        let mesh = Sphere::new(1.0).mesh().uv(128, 64);
        studio.spawn_mesh(mesh, default_look(), at);
        let bevys = studio.picture();
        assert_alike(&ours, &bevys, name);
    }
}

/// A graph which is saved with nothing but another image is seen with it, though
/// none of its values changed.
#[test]
fn another_image_in_a_library_is_seen() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    for (path, pixel) in [
        ("red.png", [200, 0, 0, 255]),
        ("green.png", [0, 200, 0, 255]),
    ] {
        let format = TextureFormat::Rgba8UnormSrgb;
        save(&studio, path, &image(4, format, |_, _| pixel));
    }
    let library = |path| {
        let mut library = Library::new();
        library.insert(sphere_graph(path, ColorSpace::Srgb, Lighting::Unlit));
        GraphLibrary(library)
    };
    oneiroi::nodes::material::register(&mut studio.oneiroi().registry);

    let world = studio.app.world_mut();
    let mut libraries = world.resource_mut::<Assets<GraphLibrary>>();
    let handle = libraries.add(library("red.png"));
    world.spawn(OneiroiGraph::new(handle.clone(), "sphere with an image"));
    let middle = SIZE / 2 * SIZE + SIZE / 2;
    assert_eq!(studio.picture()[middle], [200, 0, 0, 255]);
    let mut libraries = studio
        .app
        .world_mut()
        .resource_mut::<Assets<GraphLibrary>>();
    *libraries.get_mut(&handle).unwrap() = library("green.png");
    assert_eq!(studio.picture()[middle], [0, 200, 0, 255]);
}

/// Black and white pixels far smaller than those of the camera are grey, and
/// do not sparkle: Bevy loads a file without the mips that takes.
#[test]
fn an_image_seen_from_afar_is_smooth() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let fine = image(512, TextureFormat::Rgba8UnormSrgb, |x, y| {
        let value = 255 * ((x + y) % 2) as u8;
        [value, value, value, 255]
    });
    save(&studio, "fine.png", &fine);
    let oneiroi = &mut studio.oneiroi();
    let program = sphere_with(oneiroi, "fine.png", ColorSpace::Srgb, Lighting::Unlit);
    studio.spawn(program, Transform::default());
    let picture = studio.picture();
    let seen = || picture.iter().filter(|pixel| is_lit(pixel));
    assert!(seen().count() > SIZE * SIZE / 20);
    // Half of the light.
    let off = seen().filter(|pixel| pixel[0].abs_diff(188) > 3).count();
    assert_eq!(off, 0);
}

/// Entities which look alike are drawn at once, whatever their shapes and the
/// values of their materials, and look exactly like each
/// drawn on its own: where they are, how they are turned, where the holes of
/// their material are and what it reads of the place, and in their shadows.
#[test]
fn entities_which_look_alike_are_drawn_at_once() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.shadows_in();
    let wall = Transform::from_xyz(0.0, 0.0, -1.0);
    studio.spawn_mesh(Rectangle::new(6.0, 6.0).into(), default_look(), wall);
    let holes = image(8, TextureFormat::Rgba8UnormSrgb, |x, y| {
        let alpha = if (x + 2 * y) % 5 == 0 { 0 } else { 255 };
        [30 * x as u8, 30 * y as u8, 90, alpha]
    });
    save(&studio, "holes.png", &holes);

    let mut graph = Graph::new("sphere with holes");
    let sphere = graph.add(SPHERE.id);
    let look = graph.add("material.output");
    let image = Value::Text("embedded://holes.png".to_owned());
    // Of the shape, and of where it is.
    let rest = graph.add("material.position");
    graph.set(rest, "space", 1u32).unwrap();
    let place = graph.add("material.instance_position");
    for (from, to) in [(rest, "base_color"), (place, "emissive")] {
        let texture = graph.add("material.texture");
        graph.set(texture, "image", image.clone()).unwrap();
        graph.connect(from, "position", texture, "uv").unwrap();
        graph.connect(texture, "color", look, to).unwrap();
        if from == rest {
            graph.connect(texture, "alpha", look, "alpha").unwrap();
        }
    }
    let random = graph.add("material.random");
    graph
        .connect(random, "value", look, "perceptual_roughness")
        .unwrap();
    let mask = oneiroi::material::AlphaMode::Mask as u32;
    graph.set(look, "alpha_mode", mask).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    // Shapes of different sizes and with other values in their material still look
    // alike: how much of a metal it is, and how large its holes are.
    let programs = [(1.0f32, 0.0f32, 0.5f32), (0.8, 1.0, 0.2), (1.2, 0.5, 0.8)];
    let programs = programs.map(|(radius, metallic, cutoff)| {
        graph.set(sphere, "radius", radius).unwrap();
        graph.set(look, "metallic", metallic).unwrap();
        graph.set(look, "alpha_cutoff", cutoff).unwrap();
        add_graph(&mut studio.oneiroi(), &graph)
    });

    let at = |x: f32, y: f32, size: f32, turn: f32| {
        let turn = Quat::from_euler(EulerRot::XYZ, turn, 2.0 * turn, 0.5);
        Transform::from_xyz(x, y, 0.1 * x)
            .with_rotation(turn)
            .with_scale(Vec3::splat(size))
    };
    let places = [
        at(-0.9, 0.8, 0.4, 0.0),
        at(0.1, 0.9, 0.3, 1.0),
        at(0.9, 0.7, 0.35, 2.0),
        at(-0.8, -0.3, 0.3, 3.0),
        at(0.1, -0.2, 0.3, 4.0),
        // Mirrored.
        at(0.9, -0.3, 0.3, 5.0).with_scale(Vec3::new(-0.3, 0.3, 0.3)),
        // These throw no shadow.
        at(-0.6, -1.0, 0.25, 6.0),
        at(0.6, -1.0, 0.25, 7.0),
    ];
    let mut next = programs.iter().cycle();
    let entities = places.map(|place| studio.spawn(*next.next().unwrap(), place));
    for &entity in &entities[6..] {
        let mut entity = studio.app.world_mut().entity_mut(entity);
        entity.insert(NotShadowCaster);
    }
    let views = |studio: &Studio| {
        let world = studio.app.sub_app(RenderApp).world();
        let maps = world.resource::<Shadows>().views();
        assert!(maps.len() > 1, "a sun has several maps");
        (render::views(&studio.app), maps)
    };
    let are = |studio: &Studio, seen: usize, cast: usize| {
        let (views, maps) = views(studio);
        views == seen && maps.iter().all(|&views| views == cast)
    };
    // On layers of their own too, so that no two are seen by the same.
    for (index, &entity) in entities.iter().enumerate() {
        let layers = RenderLayers::from_layers(&[0, index + 1]);
        studio.app.world_mut().entity_mut(entity).insert(layers);
    }
    let alone = studio.picture();
    assert!(are(&studio, 8, 6), "{:?}", views(&studio));

    // They stay as they are until the shader for references is there. It may come
    // between two maps of the same frame.
    for &entity in &entities {
        let mut entity = studio.app.world_mut().entity_mut(entity);
        entity.remove::<RenderLayers>();
    }
    let (mut waited, mut at_once) = (0, 0);
    while at_once < 6 {
        assert!(waited < 2000, "they are still drawn one by one");
        studio.app.update();
        // Those with a shadow and those without.
        match are(&studio, 2, 1) {
            true => at_once += 1,
            false => waited += 1,
        }
        if let Some(picture) = studio.latest.lock().unwrap().take() {
            let mut off = 0;
            for (now, before) in picture.iter().zip(&alone) {
                let by = now.iter().zip(before).map(|(a, b)| a.abs_diff(*b)).max();
                let by = by.expect("there are four channels");
                off += usize::from(by > 0);
                assert!(by < 16, "{now:?} was {before:?}");
            }
            // Where the edge of a piece is may differ in the last bit of a number.
            assert!(off <= 4, "{off} after {waited} and {at_once} frames");
        }
    }
    assert!(waited > 0, "the shader was there already");

    // One of a group which is seen by no camera leaves the others.
    for (index, &entity) in entities.iter().enumerate() {
        let layers = RenderLayers::layer(usize::from(index == 0));
        studio.app.world_mut().entity_mut(entity).insert(layers);
    }
    let without = studio.picture();
    assert!(are(&studio, 2, 1), "{:?}", views(&studio));
    let gone = |x: usize, y: usize| alone[y * SIZE + x] != without[y * SIZE + x];
    let changed = (0..SIZE * SIZE)
        .filter(|at| gone(at % SIZE, at / SIZE))
        .count();
    assert!(changed > 200, "only {changed} pixels changed");
}

/// What is out of the picture takes no view, and nothing is missing without it: not
/// where only a part of something is in the picture, nor the shadow of what is not.
#[test]
fn what_no_view_sees_is_left_out() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.shadows_in();
    let wall = Transform::from_xyz(0.0, 0.0, -1.0);
    studio.spawn_mesh(Rectangle::new(6.0, 6.0).into(), default_look(), wall);
    let sphere = sphere(&mut studio.oneiroi());
    let at = |[x, y, z]: [f32; 3]| Transform::from_xyz(x, y, z).with_scale(Vec3::splat(0.4));
    // Half of what the camera sees is 1.65 at z = 0 and 1.24 at z = 1.
    let half_seen = [1.7, 0.0, 0.0];
    // Between the sun and the middle of the wall.
    let only_its_shadow = [2.6, 1.7, 1.0];
    let behind_the_camera = [0.0, 0.0, 6.0];
    let far_aside = [-9.0, 0.0, 0.0];
    let places = [half_seen, only_its_shadow, behind_the_camera, far_aside];
    let spawn = |studio: &mut Studio| {
        // On layers of their own, so that none are drawn at once.
        let mut index = 0;
        places.map(|place| {
            index += 1;
            let entity = studio.spawn(sphere, at(place));
            let layers = RenderLayers::from_layers(&[0, index]);
            studio.app.world_mut().entity_mut(entity).insert(layers);
            entity
        })
    };
    let entities = spawn(&mut studio);
    let left_out = studio.picture();
    assert_eq!(render::views(&studio.app), 1);
    let cast = |studio: &Studio| {
        let world = studio.app.sub_app(RenderApp).world();
        let views = world.resource::<Shadows>().views();
        views.iter().sum::<usize>()
    };
    let cast_left_out = cast(&studio);

    // As if it could be anywhere.
    let world = studio.app.world();
    let shown = world.get::<OneiroiInstance>(entities[0]).unwrap();
    let engine = &world.resource::<Oneiroi>().engine;
    let key = engine.output_key_at(&shown.instance, 0).unwrap();
    let anywhere = Bounds::centered(math::Vec3::splat(1e6));
    let mut oneiroi = studio.oneiroi();
    oneiroi.engine.parts_mut().0.set_bounds(key, anywhere);
    for entity in entities {
        studio.app.world_mut().despawn(entity);
    }
    studio.app.update();
    let entities = spawn(&mut studio);
    let all = studio.picture();
    assert_eq!(render::views(&studio.app), 4);
    assert!(left_out == all, "something is missing");
    // One at least is outside of a map each.
    assert!(
        (2..cast(&studio)).contains(&cast_left_out),
        "{cast_left_out}"
    );

    // Both of those in the picture are seen there.
    let mut before = all;
    for &entity in &entities[..2] {
        studio.app.world_mut().despawn(entity);
        let without = studio.picture();
        let gone = without.iter().zip(&before).filter(|(a, b)| a != b).count();
        before = without;
        assert!(gone > 50, "only {gone} pixels changed");
    }
}

/// Entities whose materials differ in no more than a value are drawn at once as
/// well, each in its own colour.
#[test]
fn entities_of_other_colours_are_drawn_at_once() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let mut graph = Graph::new("sphere in a colour");
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", 0.4f32).unwrap();
    let look = graph.add("material.output");
    let lit = Lighting::Unlit as u32;
    graph.set(look, "lighting", lit).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    graph.add_output("surface", set, "shape").unwrap();
    let [red, green] = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0]].map(|color| {
        graph
            .set(look, "base_color", Value::F32(color.to_vec()))
            .unwrap();
        add_graph(&mut studio.oneiroi(), &graph)
    });
    for (x, program) in [(-1.0, red), (0.0, green), (1.0, red)] {
        studio.spawn(program, Transform::from_xyz(x, 0.0, 0.0));
    }
    let picture = studio.picture();
    // The camera sees 3.3 in 128 pixels.
    let at = |x: usize| picture[SIZE / 2 * SIZE + x];
    assert_eq!(at(SIZE / 2 - 38), [255, 0, 0, 255]);
    assert_eq!(at(SIZE / 2), [0, 255, 0, 255]);
    assert_eq!(at(SIZE / 2 + 38), [255, 0, 0, 255]);
    assert_eq!(render::views(&studio.app), 1);
}

/// Adds a sphere with a `radius` in `color` to `graph`: `shape` of what comes back.
fn colored(graph: &mut Graph, radius: f32, color: [f32; 3]) -> NodeId {
    let sphere = graph.add(SPHERE.id);
    graph.set(sphere, "radius", radius).unwrap();
    let look = graph.add("material.output");
    let color = Value::F32(color.to_vec());
    graph.set(look, "base_color", color).unwrap();
    let set = graph.add("material.set");
    graph.connect(sphere, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    set
}

/// Entities which are stretched, mirrored or show references, like the leaves of a
/// tree, are drawn at once, and look like everything they show on its own.
#[test]
fn trees_are_drawn_at_once() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.shadows_in();
    let wall = Transform::from_xyz(0.0, 0.0, -1.0);
    studio.spawn_mesh(Rectangle::new(6.0, 6.0).into(), default_look(), wall);

    // The trunk, and the leaves in a row above it: how many, how large and in
    // which colour.
    let (trunk, grey) = (0.3, [0.4, 0.4, 0.4]);
    let ends = [Vec3::new(-0.7, 0.5, 0.0), Vec3::new(0.7, 0.8, 0.3)];
    let kinds = [
        (3u32, 0.25, [0.9, 0.1, 0.1]),
        (4, 0.15, [0.1, 0.8, 0.1]),
        (4, 0.2, [0.1, 0.2, 0.9]),
    ];
    let trees = kinds.map(|(count, radius, color)| {
        let mut graph = Graph::new("tree");
        let trunk = colored(&mut graph, trunk, grey);
        graph.add_output("trunk", trunk, "shape").unwrap();
        let points = graph.add("points.line");
        for (port, end) in ["from", "to"].into_iter().zip(ends) {
            let end = Value::F32(end.to_array().to_vec());
            graph.set(points, port, end).unwrap();
        }
        graph.set(points, "count", count).unwrap();
        let leaf = colored(&mut graph, radius, color);
        let leaves = graph.add(REFERENCE.id);
        graph.connect(points, "points", leaves, "points").unwrap();
        graph.connect(leaf, "shape", leaves, "shape").unwrap();
        let align = reference::Align::Position as u32;
        graph.set(leaves, "align", align).unwrap();
        graph.add_output("leaves", leaves, "instances").unwrap();
        add_graph(&mut studio.oneiroi(), &graph)
    });
    let at = |x: f32, y: f32, turn: f32, scale: [f32; 3]| {
        let turn = Quat::from_euler(EulerRot::XYZ, turn, 0.5 * turn, 0.3);
        Transform::from_xyz(x, y, 0.0)
            .with_rotation(turn)
            .with_scale(scale.into())
    };
    let places = [
        (0, at(-0.9, 0.7, 0.0, [0.7, 0.7, 0.7])),
        (1, at(0.8, 0.8, 0.6, [0.6, 0.6, 0.6])),
        (2, at(-0.8, -0.8, 0.3, [0.5, 1.0, 0.7])),
        (0, at(0.7, -0.7, -0.4, [-0.7, 0.5, 0.6])),
    ];
    let first = studio.spawn(trees[places[0].0], places[0].1);
    let alone = studio.picture();
    assert_eq!(render::views(&studio.app), 2);
    // Its leaves keep their colour while the shader for those of all is compiled.
    let mut entities = vec![first];
    entities.extend(
        places[1..]
            .iter()
            .map(|&(kind, at)| studio.spawn(trees[kind], at)),
    );
    let red = |pixel: &[u8; 4]| pixel[0] > 80 && pixel[1] < 60 && pixel[2] < 60;
    let leaves: Vec<usize> = (0..SIZE * SIZE).filter(|&at| red(&alone[at])).collect();
    assert!(leaves.len() > 100, "{} pixels of leaves", leaves.len());
    let (mut frames, mut joined) = (0, 0);
    while joined < 3 {
        assert!(frames < 2000, "they are never drawn at once");
        frames += 1;
        studio.app.update();
        joined += usize::from(render::views(&studio.app) == 2);
        if let Some(picture) = studio.latest.lock().unwrap().take() {
            let lost = leaves.iter().filter(|&&at| !red(&picture[at])).count();
            // Shadows of the others may fall onto them.
            assert!(lost * 10 < leaves.len(), "{lost} after {frames} frames");
        }
    }
    let at_once = studio.picture();
    // The trunks, and the leaves.
    assert_eq!(render::views(&studio.app), 2);
    let world = studio.app.sub_app(RenderApp).world();
    let maps = world.resource::<Shadows>().views();
    assert!(maps.iter().all(|&views| views == 2), "{maps:?}");

    for entity in entities {
        studio.app.world_mut().despawn(entity);
    }
    let sphere = |studio: &mut Studio, radius, color| {
        let mut graph = Graph::new("sphere");
        let sphere = colored(&mut graph, radius, color);
        graph.add_output("surface", sphere, "shape").unwrap();
        add_graph(&mut studio.oneiroi(), &graph)
    };
    let trunk = sphere(&mut studio, trunk, grey);
    for (kind, at) in places {
        studio.spawn(trunk, at);
        let (count, radius, color) = kinds[kind];
        let leaf = sphere(&mut studio, radius, color);
        for index in 0..count {
            let on = ends[0].lerp(ends[1], index as f32 / (count - 1) as f32);
            let translation = at.transform_point(on);
            studio.spawn(leaf, Transform { translation, ..at });
        }
    }
    // On layers of their own, so that none are drawn at once.
    let shown = |entity: EntityRef| entity.contains::<OneiroiInstance>().then(|| entity.id());
    let world = studio.app.world_mut();
    let spheres: Vec<Entity> = world.iter_entities().filter_map(shown).collect();
    for (index, &sphere) in spheres.iter().enumerate() {
        let layers = RenderLayers::from_layers(&[0, index + 1]);
        world.entity_mut(sphere).insert(layers);
    }
    let one_by_one = studio.picture();
    assert_eq!(render::views(&studio.app), 4 + 3 + 4 + 4 + 3);
    assert_alike(&at_once, &one_by_one, "trees");
    // The wall is most of it, so a lost leaf has to be seen as well: one of the
    // smallest has 40 pixels.
    let lost = at_once.iter().zip(&one_by_one).filter(|(a, b)| {
        let by = a.iter().zip(*b).map(|(a, b)| a.abs_diff(*b)).max();
        by > Some(40)
    });
    let lost = lost.count();
    assert!(lost < 20, "{lost} pixels are lost");
}

/// References which are kept as places of a block look like those with a row each, on
/// entities which are turned, stretched and mirrored, and in their shadows.
#[test]
fn places_of_a_block_are_drawn_like_their_references() {
    let _one = one_at_a_time();
    let mut graph = Graph::new("grid");
    // Rows of balls above each other: far more than are in the picture, each too large
    // to be thinned out.
    let line = |graph: &mut Graph, half: Vec3| {
        let points = graph.add("points.line");
        for (port, end) in [("from", -half), ("to", half)] {
            let end = Value::F32(end.to_array().to_vec());
            graph.set(points, port, end).unwrap();
        }
        graph.set(points, "count", 300u32).unwrap();
        points
    };
    let ball = graph.add(SPHERE.id);
    graph.set(ball, "radius", 0.2f32).unwrap();
    let look = graph.add("material.output");
    let random = graph.add("material.random");
    graph.connect(random, "value", look, "metallic").unwrap();
    let set = graph.add("material.set");
    graph.connect(ball, "surface", set, "shape").unwrap();
    graph.connect(look, "material", set, "material").unwrap();
    let mut shape = (set, "shape");
    for half in [Vec3::new(75.0, 0.0, 8.0), Vec3::new(3.0, 75.0, 0.0)] {
        let points = line(&mut graph, half);
        let references = graph.add(REFERENCE.id);
        graph
            .connect(points, "points", references, "points")
            .unwrap();
        graph
            .connect(shape.0, shape.1, references, "shape")
            .unwrap();
        let align = reference::Align::Position as u32;
        graph.set(references, "align", align).unwrap();
        shape = (references, "instances");
    }
    graph.add_output("balls", shape.0, shape.1).unwrap();
    let trunk = colored(&mut graph, 0.5, [0.1, 0.2, 0.9]);
    graph.add_output("trunk", trunk, "shape").unwrap();

    let at = |x: f32, turn: f32, scale: [f32; 3]| {
        let turn = Quat::from_euler(EulerRot::XYZ, turn, 0.5 * turn, 0.3);
        Transform::from_xyz(x, 0.1, -0.3)
            .with_rotation(turn)
            .with_scale(scale.into())
    };
    let places = [
        at(0.0, 0.0, [1.0, 1.0, 1.0]),
        at(0.2, 0.4, [0.9, 1.6, 1.2]),
        at(-0.1, -0.3, [-1.3, 1.0, 1.1]),
        // From afar, where they are thinned out and flat.
        at(0.0, 0.0, [0.1, 0.1, 0.1]),
        at(0.0, 0.4, [-0.1, 0.13, 0.12]),
    ];
    let pictures = [NodeRegistry::new(), NodeRegistry::with_places()].map(|registry| {
        let in_places = registry.has_places();
        let mut studio = Studio::drawing(registry, Msaa::Off, false);
        studio.shadows_in();
        let wall = Transform::from_xyz(0.0, 0.0, -1.0);
        studio.spawn_mesh(Rectangle::new(6.0, 6.0).into(), default_look(), wall);
        let program = add_graph(&mut studio.oneiroi(), &graph);
        places.map(|place| {
            // The others are drawn as fine as they can be.
            if place.scale.y < 0.2 {
                studio.oneiroi().coarseness = 1.0;
            }
            let entity = studio.spawn(program, place);
            let picture = studio.picture();
            assert_eq!(render::views(&studio.app), 2);
            let world = studio.app.world();
            let shown = world.get::<OneiroiInstance>(entity).unwrap();
            let engine = &world.resource::<Oneiroi>().engine;
            let key = engine.output_key_at(&shown.instance, 0).unwrap();
            let words = engine.store().get(key).unwrap().len;
            let rows = if in_places { 600 } else { 300 * 300 };
            assert_eq!(words, rows * 10);
            let triangles = studio.triangles();
            studio.app.world_mut().despawn(entity);
            (picture, triangles)
        })
    });
    let [(rows_of, rows_drawn), (in_places, places_drawn)]: [(Vec<_>, Vec<_>); 2] =
        pictures.map(|drawn| drawn.into_iter().unzip());
    println!("triangles: {rows_drawn:?} and {places_drawn:?}");
    let off = |a: &[u8; 4], b: &[u8; 4]| (0..3).any(|at| a[at].abs_diff(b[at]) > 8);
    let count = |a: &Picture, b: &Picture| a.iter().zip(b).filter(|(a, b)| off(a, b)).count();
    for index in 0..3 {
        let (rows, in_places) = (&rows_of[index], &in_places[index]);
        let differ = count(rows, in_places);
        // Another place does show in the picture.
        let moved = count(rows, &rows_of[(index + 1) % 3]);
        println!("{index}: {differ} pixels differ, {moved} from the next place");
        assert!(moved > 2000, "{moved}");
        // Outlines are measured before they are stretched, so a few pixels of those are
        // others. The smallest ball has 200 pixels.
        assert!(differ < 150, "{differ} pixels differ in place {index}");
    }
    // How bright each part of the picture is.
    const PART: usize = 32;
    let bright = |picture: &Picture| -> Vec<f32> {
        let parts = (0..SIZE / PART).flat_map(|y| (0..SIZE / PART).map(move |x| (x, y)));
        let of = |(x, y): (usize, usize)| {
            let rows = (0..PART).map(|row| (y * PART + row) * SIZE + x * PART);
            let pixels = rows.flat_map(|at| &picture[at..at + PART]);
            let sum: u32 = pixels
                .flat_map(|pixel| &pixel[..3])
                .map(|&c| u32::from(c))
                .sum();
            sum as f32 / (3 * PART * PART) as f32
        };
        parts.map(of).collect()
    };
    for index in 3..places.len() {
        let (rows, in_places) = (bright(&rows_of[index]), bright(&in_places[index]));
        let off = rows.iter().zip(&in_places).map(|(a, b)| (a - b).abs());
        let most = off.fold(0.0, f32::max);
        println!("{index}: {most} off, {rows:.0?} and {in_places:.0?}");
        // As flat quads each has the light of one of 16 points of the ball, and as all balls
        // are turned the same way, those are the same for all. The wall is brighter by 35.
        assert!(most < 20.0, "{most} off in place {index}");
        // Which takes far fewer triangles than the balls do.
        if let (Some(rows), Some(places)) = (rows_drawn[index], places_drawn[index]) {
            assert!(places > 0.0 && places * 4.0 < rows, "{places} of {rows}");
        }
    }
}

/// References on the points of a shape, which every view makes for itself, are drawn
/// once their shaders are there, which nothing compiles before.
#[test]
fn references_on_distributed_points_are_drawn() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    oneiroi::nodes::distribute::register(&mut studio.oneiroi().registry);
    let mut graph = Graph::new("beads");
    let ground = colored(&mut graph, 1.0, [0.02, 0.02, 0.02]);
    let points = graph.add("distribute.points");
    graph.connect(ground, "shape", points, "shape").unwrap();
    graph.set(points, "density", 4.0f32).unwrap();
    let bead = colored(&mut graph, 0.1, [0.9, 0.0, 0.0]);
    let beads = graph.add(REFERENCE.id);
    graph.connect(points, "points", beads, "points").unwrap();
    graph.connect(bead, "shape", beads, "shape").unwrap();
    graph.add_output("beads", beads, "instances").unwrap();
    let program = add_graph(&mut studio.oneiroi(), &graph);
    studio.spawn(program, Transform::from_scale(Vec3::new(1.0, 1.4, 1.0)));
    let picture = studio.picture();
    let red = picture
        .iter()
        .filter(|pixel| pixel[0] > 60 && pixel[1] < 40);
    // Some 25 of them face the camera, with 40 pixels each.
    let red = red.count();
    assert!((400..2000).contains(&red), "{red}");
}

/// Materials which only depend on where on a surface they are look the same baked,
/// share their views even if they are built differently, and are live again once
/// there is no room for them.
#[test]
fn baked_materials_look_like_live_ones() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    studio.shadows_in();
    studio.oneiroi().bake_bytes = 0;
    let wall = Transform::from_xyz(0.0, 0.0, -1.0);
    studio.spawn_mesh(Rectangle::new(6.0, 6.0).into(), default_look(), wall);

    // Noise between two colours, on the UV or in meters where it repeats, and once
    // more in the roughness or as holes.
    struct Look {
        colors: [[f32; 3]; 2],
        tile: Option<f32>,
        rough: bool,
        holes: bool,
    }
    let plain = |a, b| Look {
        colors: [a, b],
        tile: None,
        rough: false,
        holes: false,
    };
    let looks = [
        plain([0.9, 0.1, 0.1], [0.5, 0.5, 0.0]),
        plain([0.1, 0.1, 0.9], [0.0, 0.5, 0.5]),
        Look {
            rough: true,
            ..plain([0.1, 0.8, 0.1], [0.4, 0.4, 0.4])
        },
        Look {
            tile: Some(2.0),
            ..plain([0.9, 0.9, 0.1], [0.1, 0.1, 0.1])
        },
        Look {
            tile: Some(3.0),
            ..plain([0.9, 0.1, 0.9], [0.1, 0.3, 0.1])
        },
        Look {
            holes: true,
            ..plain([0.9, 0.9, 0.9], [0.2, 0.2, 0.2])
        },
    ];
    for (index, look) in looks.iter().enumerate() {
        let mut graph = Graph::new("noise");
        let sphere = graph.add(SPHERE.id);
        graph.set(sphere, "radius", 0.45f32).unwrap();
        let from = match look.tile {
            Some(_) => "material.uv_meters",
            None => "material.surface_uv",
        };
        let from = graph.add(from);
        let noise = graph.add("value.noise");
        graph.connect(from, "uv", noise, "vectors").unwrap();
        graph.set(noise, "scale", 5.0f32).unwrap();
        graph.set(noise, "detail", 0.0f32).unwrap();
        if let Some(tile) = look.tile {
            graph.set(noise, "tile", tile).unwrap();
        }
        let mix = graph.add("value.mix");
        graph.connect(noise, "values", mix, "factor").unwrap();
        for (port, color) in ["a", "b"].into_iter().zip(look.colors) {
            graph.set(mix, port, Value::F32(color.to_vec())).unwrap();
        }
        let output = graph.add("material.output");
        graph.connect(mix, "vectors", output, "base_color").unwrap();
        // Only what is expensive is baked: octaves which add nothing cost as much.
        let costly = graph.add("value.noise");
        graph.connect(from, "uv", costly, "vectors").unwrap();
        let (scale, detail) = match look.tile {
            Some(_) => (5.0f32, 2.0f32),
            None => (0.001, 15.0),
        };
        let inputs = [("scale", scale), ("detail", detail), ("roughness", 0.0)];
        for (port, value) in inputs {
            graph.set(costly, port, value).unwrap();
        }
        if let Some(tile) = look.tile {
            graph.set(costly, "tile", tile).unwrap();
        }
        graph
            .connect(costly, "values", output, "reflectance")
            .unwrap();
        let more = [(look.rough, "perceptual_roughness"), (look.holes, "alpha")];
        for (_, port) in more.into_iter().filter(|(more, _)| *more) {
            graph.connect(noise, "values", output, port).unwrap();
        }
        if look.holes {
            let mask = oneiroi::material::AlphaMode::Mask as u32;
            graph.set(output, "alpha_mode", mask).unwrap();
        }
        let set = graph.add("material.set");
        graph.connect(sphere, "surface", set, "shape").unwrap();
        graph.connect(output, "material", set, "material").unwrap();
        graph.add_output("surface", set, "shape").unwrap();
        let program = add_graph(&mut studio.oneiroi(), &graph);
        let (x, y) = ((index % 3) as f32 - 1.0, (index / 3) as f32 - 0.5);
        studio.spawn(program, Transform::from_xyz(x, y, 0.0));
    }
    let live = studio.picture();
    // The first two are built alike, and so are those in meters.
    assert_eq!(render::views(&studio.app), 4);

    studio.oneiroi().bake_bytes = 1 << 28;
    let baked = studio.picture();
    // On the UV, in meters, and with holes.
    assert_eq!(render::views(&studio.app), 3);
    assert_ne!(live, baked, "nothing is baked");
    let (mut sum, mut far) = (0, 0);
    for (a, b) in live.iter().zip(&baked) {
        let by = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
        let by = by.expect("there are four channels");
        sum += u32::from(by);
        far += usize::from(by > 24);
    }
    let found = format!("{sum} in all, {far} far off");
    println!("{found}");
    // Seen from the side, a baked pattern keeps more of what is fine: less than 1 of
    // 255 for each pixel, and the edges of holes.
    assert!(sum < (SIZE * SIZE) as u32 && far < 60, "{found}");

    studio.oneiroi().bake_bytes = 0;
    let again = studio.picture();
    assert_eq!(render::views(&studio.app), 4);
    let off = live.iter().zip(&again).filter(|(a, b)| a != b).count();
    assert_eq!(off, 0, "it is not live again");
}

/// Entities whose materials read other images are drawn at once as well, each with
/// its own.
#[test]
fn entities_with_other_images_are_drawn_at_once() {
    let _one = one_at_a_time();
    let mut studio = Studio::new(Msaa::Off);
    let colors = [
        ("red.png", [255, 0, 0, 255]),
        ("green.png", [0, 255, 0, 255]),
        ("blue.png", [0, 0, 255, 255]),
    ];
    for (index, (path, color)) in colors.into_iter().enumerate() {
        let image = image(4, TextureFormat::Rgba8UnormSrgb, |_, _| color);
        save(&studio, path, &image);
        let mut oneiroi = studio.oneiroi();
        let program = sphere_with(&mut oneiroi, path, ColorSpace::Srgb, Lighting::Unlit);
        let at = Transform::from_xyz(index as f32 - 1.0, 0.0, 0.0);
        studio.spawn(program, at.with_scale(Vec3::splat(0.4)));
    }
    let picture = studio.picture();
    // The camera sees 3.3 in 128 pixels.
    for (index, (path, color)) in colors.into_iter().enumerate() {
        let x = SIZE / 2 + 38 * index - 38;
        assert_eq!(picture[SIZE / 2 * SIZE + x], color, "{path}");
    }
    assert_eq!(render::views(&studio.app), 1);
}
