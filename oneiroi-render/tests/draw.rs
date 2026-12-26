//! Draws surfaces straight from their patches and compares the picture
//! with the one of the mesh the CPU makes of the same surface.
//!
//! These tests need a graphics adapter. A software one is enough. Without
//! any they pass without having checked anything, unless
//! `ONEIROI_REQUIRE_GPU=1`, as on CI.

#[path = "../../oneiroi-wgpu/tests/common/mod.rs"]
mod common;

use std::sync::OnceLock;

use glam::{Affine3A, Vec2, Vec3};
use oneiroi_core::{
    cost::PixelWork,
    engine::{Engine, Instance, Metrics},
    material::{
        AlphaMode, BAKED_ORDER, BakeDomain, BakePlan, ColorSpace, ConstantKind, Expr, Faces,
        Fineness, LayerMask, Lighting, MaterialSettings, STANDARD_INPUTS, ShadedInput,
        TRIPLANAR_WGSL, TextureDecl, TextureFilter, TextureWrap, bake_plan, baked_material, cheap,
        generate, sampler, standard_material,
    },
    node::NodeRegistry,
    program::{ProgramBuilder, SlotId},
};
use oneiroi_nodes::{
    curve::{ControlPoint, NURBS, SweptPatch, TubePatch, nurbs::clamped_uniform_knots, swept},
    primitive::CIRCLE,
    surface,
};
use oneiroi_render::{
    MeshData, MeshPreview, Renderer,
    light::{
        Environment, Equirect, SHADOW_SIZE, Sky, SunShadow, Tonemapper, our_light, read_hdr,
        to_rgbe, tonemapped_at_texel,
    },
    orbit::OrbitCamera,
};
use oneiroi_shaders::{Images as Access, LodColors};
use oneiroi_wgpu::{
    AutoDetail, CopiedShape, Copies, DeferredExecutor, DrawSource, DrawStage, DrawView,
    GpuExecutor, HostLight, PassKind, SharedMaterial, SharedPipelines, ViewMaterial, ViewSlice,
    bake::{BakeMaterial, Baker},
    images::{Image, ImageId, Images, image_access},
};

const SIZE: u32 = 128;
const BACKGROUND: [u8; 4] = [0, 0, 255, 255];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// How close the mesh of a surface is to it.
const TOLERANCE: f32 = 0.005;

/// A device, with mesh shaders if the adapter has them, the same one for
/// every test. `WGPU_BACKEND` picks the backend and `WGPU_VALIDATION=1`
/// turns on its validation, the same as in the editor.
///
/// Shaders are compiled with optimizations like in the editor, also in a
/// debug build. On DX12, DXC refuses some unoptimized mesh shaders.
/// `WGPU_DEBUG=1` compiles them without.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    static DEVICE: OnceLock<Result<(wgpu::Device, wgpu::Queue), &'static str>> = OnceLock::new();
    match DEVICE.get_or_init(new_device) {
        Ok(device) => Some(device.clone()),
        Err(what) => {
            common::unchecked(what);
            None
        }
    }
}

/// A device with no more than the editor asks for: the default limits
/// with three bind groups, and the limits of the adapter for mesh shaders
/// and binding arrays, like the device of iced (kistz/iced
/// `patch-features`).
fn editor_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
        | oneiroi_wgpu::FEATURES
        | oneiroi_wgpu::images::IMAGE_FEATURES
        | wgpu::Features::TIMESTAMP_QUERY;
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: {
            // The fork takes the elements of binding arrays only where it
            // gets arrays of buffers (not on DX12).
            let arrays = adapter
                .features()
                .contains(wgpu::Features::BUFFER_BINDING_ARRAY);
            let adapter = adapter.limits();
            wgpu::Limits {
                max_bind_groups: 3,
                max_non_sampler_bindings: 2048,
                max_binding_array_elements_per_shader_stage: match arrays {
                    true => adapter.max_binding_array_elements_per_shader_stage,
                    false => 0,
                },
                max_task_workgroup_total_count: adapter.max_task_workgroup_total_count,
                max_task_workgroups_per_dimension: adapter.max_task_workgroups_per_dimension,
                max_mesh_workgroup_total_count: adapter.max_mesh_workgroup_total_count,
                max_mesh_workgroups_per_dimension: adapter.max_mesh_workgroups_per_dimension,
                max_task_invocations_per_workgroup: adapter.max_task_invocations_per_workgroup,
                max_task_invocations_per_dimension: adapter.max_task_invocations_per_dimension,
                max_mesh_invocations_per_workgroup: adapter.max_mesh_invocations_per_workgroup,
                max_mesh_invocations_per_dimension: adapter.max_mesh_invocations_per_dimension,
                max_task_payload_size: adapter.max_task_payload_size,
                max_mesh_output_vertices: adapter.max_mesh_output_vertices,
                max_mesh_output_primitives: adapter.max_mesh_output_primitives,
                max_mesh_output_layers: adapter.max_mesh_output_layers,
                max_mesh_multiview_view_count: adapter.max_mesh_multiview_view_count,
                ..wgpu::Limits::default()
            }
        },
        // SAFETY: mesh shaders are what is being tested here.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    };
    pollster::block_on(adapter.request_device(&descriptor)).ok()
}

fn new_device() -> Result<(wgpu::Device, wgpu::Queue), &'static str> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|_| "no graphics adapter, nothing was checked")?;
    let info = adapter.get_info();
    let mesh_shaders = adapter
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
    eprintln!(
        "{} on {:?}, driver {} {}, {}",
        info.name,
        info.backend,
        info.driver,
        info.driver_info,
        match mesh_shaders {
            true => "with mesh shaders",
            false => "without mesh shaders",
        }
    );
    let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
        | oneiroi_wgpu::FEATURES
        | oneiroi_wgpu::images::IMAGE_FEATURES
        | wgpu::Features::TIMESTAMP_QUERY;
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: adapter.limits(),
        // SAFETY: mesh shaders are what is being tested here.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor))
        .map_err(|_| "no device of the adapter, nothing was checked")?;
    device.set_device_lost_callback(|reason, message| {
        eprintln!("the GPU device was lost ({reason:?}): {message}");
    });
    Ok((device, queue))
}

/// `renderer`, which draws with vertex shaders wherever it is.
fn without_mesh_shaders(mut renderer: Renderer) -> Renderer {
    renderer.stage = renderer.stage.without_mesh_shaders();
    renderer
}

/// A renderer on the device of [`device`] which shares its pipelines with
/// those of every other test. WARP compiles each new pipeline again when
/// it first runs, up to a minute for the largest shaders, which most of
/// these tests would otherwise each wait for.
fn shared_renderer(device: &wgpu::Device) -> Renderer {
    static PIPELINES: OnceLock<SharedPipelines> = OnceLock::new();
    static LIGHT: OnceLock<HostLight> = OnceLock::new();
    let pipelines = PIPELINES.get_or_init(Default::default);
    let light = LIGHT.get_or_init(|| our_light(device));
    let stage = DrawStage::new(device, FORMAT).sharing_pipelines(pipelines);
    Renderer::with_stage(stage, light.clone())
}

fn registry() -> NodeRegistry {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    registry
}

/// A square with sharp corners as a NURBS curve, counter-clockwise.
fn square(b: &mut ProgramBuilder) -> SlotId {
    let corners = [
        (0.3, -0.3),
        (0.3, 0.3),
        (-0.3, 0.3),
        (-0.3, -0.3),
        (0.3, -0.3),
    ];
    let mut points = vec![ControlPoint::at(Vec3::new(0.3, -0.3, 0.))];
    for pair in corners.windows(2) {
        let (from, to) = (Vec2::from(pair[0]), Vec2::from(pair[1]));
        for step in 1..=3 {
            let point = from.lerp(to, step as f32 / 3.0);
            points.push(ControlPoint::at(point.extend(0.)));
        }
    }
    let mut knots = vec![0.0; 4];
    for knot in [0.25, 0.5, 0.75] {
        knots.extend([knot; 3]);
    }
    knots.extend([1.0; 4]);
    let (points, knots) = (b.constant(&points), b.constant(&knots));
    b.node(&NURBS, &[points, knots]).unwrap()[0]
}

const BENT: [[f32; 4]; 5] = [
    [-2., -1., 0., 1.],
    [-1., 1., 0., 1.],
    [0., -1., 1., 1.],
    [1., 1., 0., 1.],
    [2., -1., 0., 1.],
];

/// A profile swept along a bent curve, as a surface and as its mesh.
fn program(registry: &NodeRegistry, circle: bool) -> oneiroi_core::program::Program {
    program_along(registry, circle, &BENT)
}

fn program_along(
    registry: &NodeRegistry,
    circle: bool,
    spine: &[[f32; 4]],
) -> oneiroi_core::program::Program {
    program_scaled(registry, circle, spine, &[])
}

/// [`program_along`] with the profile scaled along the spine through the
/// polyline `scale`.
fn program_scaled(
    registry: &NodeRegistry,
    circle: bool,
    spine: &[[f32; 4]],
    scale: &[Vec3],
) -> oneiroi_core::program::Program {
    let mut b = ProgramBuilder::new("surface");
    let points: Vec<ControlPoint> = spine.iter().copied().map(ControlPoint::from).collect();
    let points = b.constant(&points);
    let knots = b.constant(&clamped_uniform_knots(spine.len()));
    let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
    let profile = if circle {
        let radius = b.constant::<f32>(&[0.3]);
        b.node(&CIRCLE, &[radius]).unwrap()[0]
    } else {
        square(&mut b)
    };
    let surface = match scale.is_empty() {
        true => swept(&mut b, registry, spine, profile).unwrap(),
        false => {
            let ends = b.constant::<u32>(&[0]);
            let scale = b.constant(&oneiroi_nodes::curve::polyline(scale, false));
            b.generic(
                registry,
                &oneiroi_nodes::curve::SWEEP,
                &[spine, profile, ends, scale],
            )
            .unwrap()[0]
        }
    };
    let tolerance = b.constant::<f32>(&[TOLERANCE]);
    let mesh = surface::mesh(&mut b, registry, surface, tolerance).unwrap();
    b.output("surface", surface);
    b.output("spine", spine);
    b.output("profile", profile);
    for (name, slot) in mesh {
        b.output(name, slot);
    }
    material_constants(&mut b);
    b.finish()
}

/// The constants of materials, see [`Scene::material`].
fn material_constants(b: &mut ProgramBuilder) {
    for (name, value) in [
        ("red", Vec3::X),
        ("green", Vec3::Y),
        ("zero", Vec3::ZERO),
        ("white", Vec3::ONE),
    ] {
        let slot = b.constant(&[value]);
        b.output(name, slot);
    }
    for (name, value) in [
        ("one", 1.0f32),
        ("nil", 0.0),
        ("soft", 0.01),
        ("sharp", 4.0),
    ] {
        let slot = b.constant(&[value]);
        b.output(name, slot);
    }
    // A hue which strays by up to half a turn, and masks by facing and none.
    for (name, value) in [
        ("hue", Vec3::new(0.5, 0.0, 0.0)),
        ("orange", Vec3::new(0.8, 0.5, 0.2)),
        ("teal", Vec3::new(0.2, 0.7, 0.5)),
        ("violet", Vec3::new(0.4, 0.3, 0.9)),
        // Strays by nothing visible, but goes through the colour space.
        ("faint", Vec3::new(0.0, 1e-6, 0.0)),
    ] {
        let slot = b.constant(&[value]);
        b.output(name, slot);
    }
    for (name, value) in [
        ("facing", LayerMask::Facing as u32),
        ("height", LayerMask::Height as u32),
        ("part", LayerMask::Part as u32),
        ("unmasked", LayerMask::None as u32),
    ] {
        let slot = b.constant(&[value]);
        b.output(name, slot);
    }
}

/// Lets `draw` draw into a blue texture and returns its pixels.
fn picture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
) -> Vec<[u8; 4]> {
    picture_in(device, queue, FORMAT, wgpu::Color::BLUE, draw)
}

/// [`picture`] in `format`, first cleared to `clear`.
fn picture_in(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    clear: wgpu::Color,
    draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
) -> Vec<[u8; 4]> {
    let extent = wgpu::Extent3d {
        width: SIZE,
        height: SIZE,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(clear),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    draw(&mut encoder, &view);

    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (SIZE * SIZE * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: None,
            },
        },
        extent,
    );
    queue.submit([encoder.finish()]);

    buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let pixels: Vec<[u8; 4]> = bytemuck::cast_slice(&buffer.get_mapped_range(..).unwrap()).to_vec();

    if let Ok(directory) = std::env::var("ONEIROI_TEST_IMAGES") {
        static DRAWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let draw = DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut image = format!("P6 {SIZE} {SIZE} 255\n").into_bytes();
        image.extend(pixels.iter().flat_map(|pixel| &pixel[..3]));
        let name = std::thread::current().name().unwrap_or("draw").to_owned();
        std::fs::write(format!("{directory}/{name}-{draw}.ppm"), image).unwrap();
    }
    pixels
}

/// How many of `pixels` are `color`.
fn covered_by(pixels: &[[u8; 4]], color: [u8; 4]) -> usize {
    pixels.iter().filter(|&&pixel| pixel == color).count()
}

fn covered(pixels: &[[u8; 4]]) -> usize {
    pixels.iter().filter(|pixel| **pixel != BACKGROUND).count()
}

/// How many pixels are clearly not the same in both pictures.
fn different(a: &[[u8; 4]], b: &[[u8; 4]]) -> usize {
    a.iter()
        .zip(b)
        .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 12))
        .count()
}

struct Scene {
    device: wgpu::Device,
    queue: wgpu::Queue,
    engine: Engine<GpuExecutor>,
    registry: NodeRegistry,
    instance: Instance,
    camera: OrbitCamera,
}

fn scene(circle: bool) -> Option<Scene> {
    scene_along(circle, &BENT)
}

fn scene_along(circle: bool, spine: &[[f32; 4]]) -> Option<Scene> {
    scene_scaled(circle, spine, &[])
}

fn scene_scaled(circle: bool, spine: &[[f32; 4]], scale: &[Vec3]) -> Option<Scene> {
    scene_of(|registry| program_scaled(registry, circle, spine, scale))
}

/// A scene of the program `program` makes.
fn scene_of(
    program: impl FnOnce(&NodeRegistry) -> oneiroi_core::program::Program,
) -> Option<Scene> {
    let (device, queue) = device()?;
    let registry = registry();
    let mut engine = Engine::new(GpuExecutor::new(device.clone(), queue.clone()));
    let id = engine.add_program(program(&registry));
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);

    let mut camera = OrbitCamera::default();
    camera.yaw_pitch_delta(0.5, -0.4);
    camera.frame(Vec3::ZERO, 7.0);
    Some(Scene {
        device,
        queue,
        engine,
        registry,
        instance,
        camera,
    })
}

impl Scene {
    fn view(&self, rings: u32, sides: u32) -> DrawView {
        DrawView {
            view_projection: self.camera.view_projection(1.0),
            world: Affine3A::IDENTITY,
            light: self.camera.position() - self.camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings,
            sides,
            auto: None,
        }
    }

    /// As fine as it appears, about `error` pixels off.
    fn auto(&self, error: f32, colors: LodColors) -> DrawView {
        DrawView {
            auto: Some(AutoDetail {
                error,
                max_level: 6,
                viewport: (SIZE as f32, SIZE as f32),
                colors,
                count: true,
            }),
            ..self.view(1, 1)
        }
    }

    /// Draws the surface with an unlit material from now on, which is all
    /// of the colour of the output `color` and seen from `faces`.
    fn material(&mut self, renderer: &mut Renderer, color: &str, faces: Faces) {
        self.material_lit(renderer, color, faces, Lighting::Unlit);
    }

    /// [`Scene::material`], `lighting` lit: a rough dielectric which
    /// reflects nothing head on, all of its light diffuse.
    fn material_lit(
        &mut self,
        renderer: &mut Renderer,
        color: &str,
        faces: Faces,
        lighting: Lighting,
    ) {
        let settings = MaterialSettings {
            faces,
            lighting,
            ..Default::default()
        };
        self.material_at(renderer, 0, color, "one", settings);
    }

    /// The material of view `index` from now on: of the colour of the
    /// output `color`, with an alpha of the output `alpha` and a cutoff of
    /// one, so that a mask with an alpha of nil is all holes.
    fn material_at(
        &mut self,
        renderer: &mut Renderer,
        index: usize,
        color: &str,
        alpha: &str,
        settings: MaterialSettings,
    ) {
        let (generated, constants) = self.material_of(color, alpha, settings);
        let constants: Vec<_> = constants
            .iter()
            .map(|(page, location)| (page, *location))
            .collect();
        renderer.stage.use_material(
            index,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings,
                constants: &constants,
                images: &[],
            }),
        );
    }

    /// What [`Scene::material_at`] draws with: the material, and where its
    /// constants are.
    fn material_of(
        &mut self,
        color: &str,
        alpha: &str,
        settings: MaterialSettings,
    ) -> (
        oneiroi_core::material::Generated,
        Vec<(wgpu::Buffer, oneiroi_core::store::Location)>,
    ) {
        let exprs = [
            Expr::Constant(ConstantKind::Vec3),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::Vec3),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
        ];
        // Base colour, alpha, cutoff, metallic, roughness, reflectance,
        // emissive, occlusion.
        let fields = [0, 4, 1, 3, 1, 3, 2, 1];
        let generated = generate(&exprs, &fields, &settings);
        let names = [color, "one", "zero", "nil", alpha];
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let constants: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let key = self
                    .engine
                    .output_key(&self.instance, names[expr as usize])
                    .unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let constants = constants
            .into_iter()
            .map(|(page, location, _)| (page, location))
            .collect();
        (generated, constants)
    }

    /// Draws the surface with what its pixels know of `input` as their
    /// unlit colour from now on.
    fn shown(&mut self, renderer: &mut Renderer, input: ShadedInput) {
        let exprs = [
            Expr::Input(input),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::Vec3),
        ];
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let generated = generate(&exprs, &[0, 1, 1, 2, 1, 2, 3, 1], &settings);
        let names = ["", "one", "nil", "zero"];
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let pages: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let key = self
                    .engine
                    .output_key(&self.instance, names[expr as usize])
                    .unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let pages: Vec<_> = pages
            .iter()
            .map(|(page, location, _)| (page, *location))
            .collect();
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings,
                constants: &pages,
                images: &[],
            }),
        );
    }

    /// Draws the surface with the colour of the first of `images` at its
    /// surface UV, read nearest and clamped, unlit, from now on.
    fn textured(&mut self, renderer: &mut Renderer, images: &[ImageId]) {
        let exprs = [
            Expr::Input(ShadedInput::SurfaceUv),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::Vec3),
            Expr::Texture {
                texture: TextureDecl {
                    path: "halves.png".into(),
                    color: ColorSpace::Linear,
                },
                sampler: sampler(TextureWrap::Clamp, TextureFilter::Nearest),
                uv: 0,
            },
            Expr::Field {
                of: 4,
                field: "rgb",
            },
        ];
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let generated = generate(&exprs, &[5, 1, 1, 2, 1, 2, 3, 1], &settings);
        assert_eq!(generated.textures.len(), 1);
        let names = ["", "one", "nil", "zero"];
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let pages: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let key = self
                    .engine
                    .output_key(&self.instance, names[expr as usize])
                    .unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let pages: Vec<_> = pages
            .iter()
            .map(|(page, location, _)| (page, *location))
            .collect();
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings,
                constants: &pages,
                images,
            }),
        );
    }

    /// Draws the surface unlit with the colour `color`, an expression of
    /// `exprs`, which reads `images`, from now on. `named` are the outputs
    /// the constant expressions among `exprs` read.
    fn colored_by(
        &mut self,
        renderer: &mut Renderer,
        mut exprs: Vec<Expr>,
        named: &[(u32, &str)],
        color: u32,
        images: &[ImageId],
    ) {
        let first = exprs.len() as u32;
        exprs.extend([
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::Vec3),
        ]);
        let mut names: Vec<(u32, &str)> = named.to_vec();
        names.extend([(first, "one"), (first + 1, "nil"), (first + 2, "zero")]);
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let (one, nil, zero) = (first, first + 1, first + 2);
        let generated = generate(
            &exprs,
            &[color, one, one, nil, one, nil, zero, one],
            &settings,
        );
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let pages: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let name = names.iter().find(|(at, _)| *at == expr).unwrap().1;
                let key = self.engine.output_key(&self.instance, name).unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let pages: Vec<_> = pages
            .iter()
            .map(|(page, location, _)| (page, *location))
            .collect();
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings,
                constants: &pages,
                images,
            }),
        );
    }

    /// Bakes the material [`Scene::colored_by`] makes of the same, with
    /// `baker`, and draws the surface with what it is baked into from now
    /// on: `false` if it can not be baked or there is no room for it.
    fn baked_by(
        &mut self,
        renderer: &mut Renderer,
        baker: &mut Baker,
        mut exprs: Vec<Expr>,
        named: &[(u32, &str)],
        color: u32,
        images: &[ImageId],
    ) -> bool {
        let first = exprs.len() as u32;
        exprs.extend([
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::Vec3),
        ]);
        let mut names: Vec<(u32, &str)> = named.to_vec();
        names.extend([(first, "one"), (first + 1, "nil"), (first + 2, "zero")]);
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let (one, nil, zero) = (first, first + 1, first + 2);
        let fields = [color, one, one, nil, one, nil, zero, one];
        let Some(plan) = bake_plan(&exprs, &fields, |_| None) else {
            return false;
        };
        let generated = generate(&exprs, &fields, &settings);
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let pages: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let name = names.iter().find(|(at, _)| *at == expr).unwrap().1;
                let key = self.engine.output_key(&self.instance, name).unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let pages: Vec<_> = pages
            .iter()
            .map(|(page, location, _)| (page, *location))
            .collect();
        let (device, queue) = (self.device.clone(), self.queue.clone());
        let all = renderer.stage.images(&device, &queue);
        if !baker.admit(all, &[(7, plan)])[0] {
            return false;
        }
        let material = BakeMaterial {
            key: 7,
            wgsl: &generated.wgsl,
            structure: generated.structure,
            plan,
            constants: &pages,
            images,
        };
        let mut baked = baker.bake(&device, &queue, all, std::slice::from_ref(&material));
        if baked[0].is_none() {
            baker.wait_for_pipelines();
            baked = baker.bake(&device, &queue, all, std::slice::from_ref(&material));
        }
        assert!(baker.take_errors().is_empty());
        let Some(ids) = baked[0] else {
            return false;
        };
        let drawn = baked_material(&settings, plan.domain);
        let ids = BAKED_ORDER.map(|image| ids[image as usize]);
        // A tile reads the period the baker keeps.
        let period = baker.period(7).filter(|_| !drawn.constants.is_empty());
        let period: Vec<_> = period
            .iter()
            .map(|(buffer, location)| (buffer, *location))
            .collect();
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &drawn.wgsl,
                structure: drawn.structure,
                settings,
                constants: &period,
                images: &ids,
            }),
        );
        true
    }

    /// Draws the surface with the colour of the first of `images` laid on
    /// it from three sides in `space`, a meter to a repeat, from now on.
    fn triplanar(&mut self, renderer: &mut Renderer, images: &[ImageId], space: u32) {
        use ShadedInput::*;
        let call = |name, args: &[u32]| Expr::Call {
            name,
            library: &[TRIPLANAR_WGSL],
            args: args.into(),
            fineness: Fineness::unknown,
            cost: cheap,
        };
        let texture = |uv| Expr::Texture {
            texture: TextureDecl {
                path: "stone.png".into(),
                color: ColorSpace::Linear,
            },
            sampler: sampler(TextureWrap::Repeat, TextureFilter::Nearest),
            uv,
        };
        let exprs = vec![
            Expr::Input(WorldPosition),
            Expr::Input(RestPosition),
            Expr::Literal(space),
            call("triplanar_space", &[0, 1, 2]),
            Expr::Input(Normal),
            Expr::Input(RestNormal),
            call("triplanar_space", &[4, 5, 2]),
            // Size and sharpness, from 7 on.
            Expr::Constant(ConstantKind::F32),
            Expr::Constant(ConstantKind::F32),
            call("triplanar_uv_x", &[3, 7]),
            call("triplanar_uv_y", &[3, 7]),
            call("triplanar_uv_z", &[3, 7]),
            texture(9),
            texture(10),
            texture(11),
            call("triplanar_weights", &[6, 8]),
            call("triplanar_blend", &[12, 13, 14, 15]),
            Expr::Field {
                of: 16,
                field: "rgb",
            },
        ];
        self.colored_by(renderer, exprs, &[(7, "one"), (8, "sharp")], 17, images);
    }

    /// A standard material of the outputs `constants`, in the order of the
    /// inputs of Standard Material, unlit, on view `index` from now on.
    fn standard_at(&mut self, renderer: &mut Renderer, index: usize, constants: [&str; 15]) {
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let generated = standard_material(&settings);
        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let first = STANDARD_INPUTS.len() as u32;
        let pages: Vec<_> = generated
            .constants
            .iter()
            .map(|&expr| {
                let name = constants[(expr - first) as usize];
                let key = self.engine.output_key(&self.instance, name).unwrap();
                let (store, executor) = self.engine.parts_mut();
                let location = store.get(key).unwrap();
                (executor.page(location.page).unwrap().clone(), location, key)
            })
            .collect();
        let pages: Vec<_> = pages
            .iter()
            .map(|(page, location, _)| (page, *location))
            .collect();
        renderer.stage.use_material(
            index,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings,
                constants: &pages,
                images: &[],
            }),
        );
    }

    /// The surface drawn straight from its patches.
    fn drawn(&mut self, renderer: &mut Renderer, view: DrawView) -> Vec<[u8; 4]> {
        self.output(renderer, "surface", view)
    }

    /// Any output which can be drawn as it is.
    fn output(&mut self, renderer: &mut Renderer, name: &str, view: DrawView) -> Vec<[u8; 4]> {
        self.look(renderer, &view);
        self.prepare_at(renderer, 0, name, (SIZE, SIZE), view);
        picture(&self.device, &self.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        })
    }

    /// Begins a frame which sees everything as `view` does.
    fn look(&self, renderer: &mut Renderer, view: &DrawView) {
        let seen = view.view_projection;
        renderer.look_from(&self.device, &self.queue, (SIZE, SIZE), seen, None);
    }

    /// Prepares view `index` of `renderer` to draw the output `name` into a
    /// target of `size`.
    fn prepare_at(
        &mut self,
        renderer: &mut Renderer,
        index: usize,
        name: &str,
        size: (u32, u32),
        view: DrawView,
    ) {
        let key = self.engine.output_key(&self.instance, name).unwrap();
        let program = self.engine.programs().get(self.instance.program());
        let output = &program.outputs[program.output_index(name).unwrap()];
        let ty = program.slot(output.slot).ty;
        let drawable = *self.registry.drawable(&ty).unwrap();

        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let location = store.get(key).unwrap();
        let page = executor.page(location.page).unwrap();
        renderer.stage.prepare_view(
            index,
            &self.device,
            &self.queue,
            size,
            &drawable,
            DrawSource::Elements(page, location),
            &view,
        );
    }

    /// How fine the CPU made the mesh of the surface.
    fn detail(&mut self, circle: bool) -> (u32, u32) {
        let (rings, sides) = match circle {
            true => {
                let patches = self
                    .engine
                    .fetch::<TubePatch>(&self.instance, "surface")
                    .unwrap();
                surface::detail(patches, TOLERANCE)
            }
            false => {
                let patches = self
                    .engine
                    .fetch::<SweptPatch>(&self.instance, "surface")
                    .unwrap();
                surface::detail(patches, TOLERANCE)
            }
        };
        (rings as u32, sides as u32)
    }

    /// The mesh the CPU made of the same surface.
    fn meshed(&mut self) -> Vec<[u8; 4]> {
        let positions = self
            .engine
            .fetch::<Vec3>(&self.instance, "positions")
            .unwrap()
            .to_vec();
        let normals = self
            .engine
            .fetch::<Vec3>(&self.instance, "normals")
            .unwrap()
            .to_vec();
        let indices = self
            .engine
            .fetch::<u32>(&self.instance, "indices")
            .unwrap()
            .to_vec();

        let mut preview = MeshPreview::new(&self.device, FORMAT);
        preview.set_mesh(
            &self.device,
            &self.queue,
            Some(MeshData {
                positions: &positions,
                normals: Some(&normals),
                indices: &indices,
            }),
        );
        let view = self.view(0, 0);
        preview.prepare(
            &self.device,
            &self.queue,
            (SIZE, SIZE),
            view.view_projection,
            view.light,
        );
        picture(&self.device, &self.queue, |encoder, target| {
            preview.render(encoder, target, None)
        })
    }
}

#[test]
fn a_surface_drawn_from_its_patches_looks_like_its_mesh() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        let mut renderer = shared_renderer(&scene.device);
        // As fine as the mesh is, so both are the same triangles.
        let (rings, sides) = scene.detail(circle);
        let drawn = scene.drawn(&mut renderer, scene.view(rings, sides));
        let meshed = scene.meshed();
        assert!(
            renderer.stage.errors().is_empty(),
            "{:?}",
            renderer.stage.errors()
        );

        // Clearly there, and the same picture up to a few pixels on edges.
        let lit = covered(&meshed);
        assert!(lit > 500, "{lit}");
        let off = different(&drawn, &meshed);
        assert!(off * 50 < lit, "{off} of {lit} pixels differ");
    }
}

#[test]
fn a_scaled_surface_drawn_from_its_patches_looks_like_its_mesh() {
    // Wide at the start, narrow in the middle, and from there to a point.
    let scale = [
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(0.5, 0.5, 0.0),
        Vec3::new(1.0, 0.0, 0.0),
    ];
    for circle in [true, false] {
        let Some(mut scene) = scene_scaled(circle, &BENT, &scale) else {
            return;
        };
        let mut renderer = shared_renderer(&scene.device);
        let (rings, sides) = scene.detail(circle);
        let drawn = scene.drawn(&mut renderer, scene.view(rings, sides));
        let meshed = scene.meshed();
        assert!(
            renderer.stage.errors().is_empty(),
            "{:?}",
            renderer.stage.errors()
        );
        let lit = covered(&meshed);
        assert!(lit > 300, "{lit}");
        let off = different(&drawn, &meshed);
        assert!(off * 50 < lit, "{off} of {lit} pixels differ");
    }
}

#[test]
fn detail_is_decided_when_drawing() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let mut renderer = shared_renderer(&scene.device);
    let nodes = scene.engine.executor().stats();

    // The same patches, drawn coarse and fine.
    let coarse = scene.drawn(&mut renderer, scene.view(2, 3));
    let fine = scene.drawn(&mut renderer, scene.view(40, 40));
    assert!(covered(&coarse) > 200 && covered(&fine) > covered(&coarse));
    assert!(different(&coarse, &fine) > 100);
    // Nothing ran for it and nothing was brought back from the device.
    let stats = scene.engine.executor().stats();
    assert_eq!(
        (stats.gpu, stats.cpu, stats.downloads),
        (nodes.gpu, nodes.cpu, nodes.downloads)
    );

    // Drawing the same thing again needs no new bind group.
    let made = renderer.stage.bind_groups();
    for _ in 0..3 {
        scene.drawn(&mut renderer, scene.view(40, 40));
    }
    assert_eq!(renderer.stage.bind_groups(), made);

    renderer.stage.clear();
    let nothing = picture(&scene.device, &scene.queue, |encoder, target| {
        renderer.render_all(encoder, target, None)
    });
    assert_eq!(covered(&nothing), 0);
}

#[test]
fn curves_and_profiles_are_drawn_as_lines() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let mut renderer = shared_renderer(&scene.device);
    let tube = scene.drawn(&mut renderer, scene.view(12, 10));

    // The curve runs through the middle of the tube around it.
    let curve = scene.output(&mut renderer, "spine", scene.view(32, 1));
    let on_curve = covered(&curve);
    assert!(on_curve > 40 && on_curve * 3 < covered(&tube), "{on_curve}");
    let inside = curve
        .iter()
        .zip(&tube)
        .filter(|(line, tube)| **line != BACKGROUND && **tube != BACKGROUND)
        .count();
    assert!(inside * 10 > on_curve * 9, "{inside} of {on_curve}");

    // The circle is a small closed line around the origin.
    scene.camera.frame(Vec3::ZERO, 1.5);
    let circle = scene.output(&mut renderer, "profile", scene.view(48, 1));
    let on_circle = covered(&circle);
    assert!(on_circle > 60, "{on_circle}");
    let middle = (SIZE * SIZE / 2 + SIZE / 2) as usize;
    assert_eq!(circle[middle], BACKGROUND);

    assert!(
        renderer.stage.errors().is_empty(),
        "{:?}",
        renderer.stage.errors()
    );
}

#[test]
fn drawing_stays_inside_its_bounds() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let mut renderer = shared_renderer(&scene.device);
    scene.drawn(&mut renderer, scene.view(12, 10));

    let half = SIZE as f32 / 2.0;
    let pixels = picture(&scene.device, &scene.queue, |encoder, target| {
        renderer.render_all(encoder, target, Some((half, 0.0, half, SIZE as f32)))
    });
    assert!(covered(&pixels) > 100);
    for row in pixels.as_chunks::<{ SIZE as usize }>().0 {
        assert_eq!(covered(&row[..SIZE as usize / 2]), 0);
    }
}

#[test]
fn a_device_can_turn_up_later() {
    let Some((device, queue)) = device() else {
        return;
    };
    let registry = registry();
    let mut engine = Engine::new(DeferredExecutor::default());
    let id = engine.add_program(program(&registry, true));
    let mut instance = engine.instantiate(id);

    // Planned without a device, as an application does it.
    assert_eq!(engine.plan([&mut instance]), 4);
    assert!(engine.executor().gpu().is_none());

    engine.executor_mut().attach(device.clone(), queue.clone());
    assert_eq!(engine.flush(), 4);

    let key = engine.output_key(&instance, "surface").unwrap();
    let (store, executor) = engine.parts_mut();
    let gpu = executor.gpu_mut().unwrap();
    gpu.sync(store);
    let location = store.get(key).unwrap();
    // 2 segments and 2 caps.
    assert!(gpu.page(location.page).is_some() && location.len == 4 * 42);
}

/// Both ways of drawing a surface as fine as it appears: with vertex
/// shaders only, and with mesh shaders if the device has them.
fn renderers(scene: &Scene) -> Vec<(&'static str, Renderer)> {
    let mut renderers = vec![(
        "vertex pulling",
        without_mesh_shaders(shared_renderer(&scene.device)),
    )];
    let renderer = shared_renderer(&scene.device);
    if renderer.stage.uses_mesh_shaders() {
        renderers.push(("mesh shaders", renderer));
    } else {
        common::unchecked_without(
            common::Feature::MeshShaders,
            "no mesh shaders, only vertex pulling was checked",
        );
    }
    renderers
}

/// How many pixels are missing in the middle of what should be there: a
/// gap between two patches shows up as background inside the surface.
fn holes(drawn: &[[u8; 4]], reference: &[[u8; 4]]) -> usize {
    let size = SIZE as usize;
    let solid = |x: usize, y: usize| reference[y * size + x] != BACKGROUND;
    let mut holes = 0;
    for y in 2..size - 2 {
        for x in 2..size - 2 {
            // Well inside: everything around it is part of the surface.
            let inside = (y - 2..=y + 2).all(|y| (x - 2..=x + 2).all(|x| solid(x, y)));
            if inside && drawn[y * size + x] == BACKGROUND {
                holes += 1;
            }
        }
    }
    holes
}

/// How much red and how much blue there is in what was drawn.
fn red_and_blue(pixels: &[[u8; 4]]) -> (u32, u32) {
    pixels
        .iter()
        .filter(|pixel| **pixel != BACKGROUND)
        .fold((0, 0), |(red, blue), pixel| {
            (red + pixel[0] as u32, blue + pixel[2] as u32)
        })
}

#[test]
fn detail_follows_the_size_on_screen() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        // What it should look like: the surface drawn very fine.
        let mut fixed = shared_renderer(&scene.device);
        let near = scene.drawn(&mut fixed, scene.view(64, 64));
        let lit = covered(&near);

        for (name, mut renderer) in renderers(&scene) {
            // Small steps look like the fine picture up to its outline,
            // without a gap anywhere between the patches.
            let fine = scene.drawn(&mut renderer, scene.auto(0.1, LodColors::Shaded));
            let off = different(&fine, &near);
            assert!(off * 10 < lit, "{name}: {off} of {lit} pixels differ");
            assert_eq!(holes(&fine, &near), 0, "{name}");

            // Steps as long as the whole picture leave as few as there
            // can be: one per edge, and four around a closed profile.
            let coarse = scene.drawn(&mut renderer, scene.auto(4096.0, LodColors::Shaded));
            let least = scene.drawn(&mut fixed, scene.view(1, if circle { 4 } else { 1 }));
            assert!(different(&coarse, &least) * 40 < lit, "{name}");
            assert!(different(&coarse, &near) > lit / 10, "{name}");

            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
        }
    }
}

/// How many pixels in the middle of the picture are not drawn.
fn open_in_the_middle(pixels: &[[u8; 4]]) -> usize {
    let size = SIZE as usize;
    let (from, to) = (size / 2 - 16, size / 2 + 16);
    (from..to)
        .flat_map(|y| (from..to).map(move |x| y * size + x))
        .filter(|index| pixels[*index] == BACKGROUND)
        .count()
}

#[test]
fn there_are_no_cracks_between_patches() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        // Right where the two segments of the curve meet, so close that
        // the surface covers the middle of the picture. The near patch is
        // much finer there than the far one next to it.
        let curve = oneiroi_nodes::curve::nurbs::CubicNurbs::new(
            [
                [-2., -1., 0., 1.],
                [-1., 1., 0., 1.],
                [0., -1., 1., 1.],
                [1., 1., 0., 1.],
                [2., -1., 0., 1.],
            ]
            .into_iter()
            .map(|point| ControlPoint::from(point).homogeneous())
            .collect(),
            clamped_uniform_knots(5),
        );
        let seam = curve.segments()[0].frame(1.0);
        scene.camera.frame(seam.position, 1.1);

        let mut fixed = shared_renderer(&scene.device);
        let reference = scene.drawn(&mut fixed, scene.view(64, 64));
        assert_eq!(
            open_in_the_middle(&reference),
            0,
            "the surface covers the middle"
        );

        for (name, mut renderer) in renderers(&scene) {
            for error in [0.1, 0.3, 1.0, 3.0, 10.0, 60.0] {
                let drawn = scene.drawn(&mut renderer, scene.auto(error, LodColors::Detail));
                assert_eq!(open_in_the_middle(&drawn), 0, "{name} at {error}");
            }
        }
    }
}

#[test]
fn what_is_far_away_is_drawn_coarser() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        // Coloured by how fine each patch is drawn: red is fine.
        scene.camera.frame(Vec3::ZERO, 5.0);
        let near = red_and_blue(&scene.drawn(&mut renderer, scene.auto(0.5, LodColors::Detail)));
        scene.camera.frame(Vec3::ZERO, 40.0);
        let far = red_and_blue(&scene.drawn(&mut renderer, scene.auto(0.5, LodColors::Detail)));

        assert!(near.0 > near.1, "{name}: near is fine, {near:?}");
        assert!(far.1 > far.0, "{name}: far is coarse, {far:?}");
    }
}

#[test]
fn both_ways_draw_the_same_picture() {
    let Some(mut scene) = scene(false) else {
        return;
    };
    let mut renderers = renderers(&scene);
    if renderers.len() < 2 {
        return;
    }
    // From close by and at an angle, where the patches differ in detail.
    scene.camera.yaw_pitch_delta(0.9, 0.2);
    scene.camera.frame(Vec3::new(1.0, 0.0, 0.0), 4.0);
    for error in [0.25, 2.0, 20.0] {
        let pulled = scene.drawn(&mut renderers[0].1, scene.auto(error, LodColors::Shaded));
        let meshed = scene.drawn(&mut renderers[1].1, scene.auto(error, LodColors::Shaded));
        let lit = covered(&pulled);
        assert!(lit > 500);
        let off = different(&pulled, &meshed);
        assert!(off * 50 < lit, "{off} of {lit} pixels differ at {error}");
    }
}

#[test]
fn what_is_out_of_view_is_not_drawn() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        // The camera looks at something far to the side of the tube.
        scene.camera.frame(Vec3::new(0.0, 60.0, 0.0), 7.0);
        let away = scene.drawn(&mut renderer, scene.auto(0.5, LodColors::Shaded));
        assert_eq!(covered(&away), 0, "{name}");

        // Half of it in view is half of the fine picture.
        scene.camera.frame(Vec3::new(2.0, 0.0, 0.0), 3.0);
        let mut fixed = shared_renderer(&scene.device);
        let reference = scene.drawn(&mut fixed, scene.view(64, 64));
        let partly = scene.drawn(&mut renderer, scene.auto(0.1, LodColors::Shaded));
        let lit = covered(&reference);
        assert!(lit > 500);
        assert!(different(&partly, &reference) * 40 < lit, "{name}");
    }
}

/// Prepares view `index` of `stage` with what the scene shows and counts
/// its triangles once they arrived.
fn counted(scene: &mut Scene, renderer: &mut Renderer, error: f32) -> u32 {
    counted_with(scene, renderer, error, LodColors::Shaded).0
}

/// [`counted`] in `colors`, and the triangles which were turned away.
fn counted_with(
    scene: &mut Scene,
    renderer: &mut Renderer,
    error: f32,
    colors: LodColors,
) -> (u32, u32) {
    let view = scene.auto(error, colors);
    scene.drawn(renderer, view);
    arrived(scene, renderer);
    (
        renderer.stage.triangles(0).expect("they were counted"),
        renderer.stage.turned_away(0).expect("they were counted"),
    )
}

/// Waits until what the last frame counted is there to read.
fn arrived(scene: &Scene, renderer: &mut Renderer) {
    assert!(renderer.stage.counting(), "the last frame counted");
    while renderer.stage.counting() {
        renderer.stage.receive_counts();
        scene
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        renderer.stage.receive_counts();
    }
}

#[test]
fn passes_are_timed_without_anybody_waiting() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        renderer
            .stage
            .set_metrics(&scene.device, &scene.queue, Metrics::Gpu);
        if !renderer.stage.measures_gpu() {
            common::unchecked("no timestamps, passes were not timed");
            return;
        }
        let view = scene.auto(0.5, LodColors::Shaded);
        scene.look(&mut renderer, &view);
        scene.prepare_at(&mut renderer, 0, "surface", (SIZE, SIZE), view);
        // The picture is read back, so the device is done with the frame
        // before the timestamps are even asked for.
        picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None);
            renderer.stage.resolve_pass_times(encoder);
        });
        // Asking maps them, it does not wait until they are there.
        renderer.stage.receive_pass_times();
        assert!(renderer.stage.pass_times().is_empty(), "{name}");
        // The tests share a device, so another one may have polled it first and
        // be about to say that they are there.
        let start = std::time::Instant::now();
        while renderer.stage.pass_times().is_empty() && start.elapsed().as_secs() < 10 {
            let poll = wgpu::PollType::wait_indefinitely();
            scene.device.poll(poll).unwrap();
            renderer.stage.receive_pass_times();
        }
        // The LOD prepass, then the draw, in the order they ran.
        let times = renderer.stage.pass_times();
        let kinds: Vec<PassKind> = times.iter().map(|pass| pass.kind).collect();
        assert_eq!(kinds.first(), Some(&PassKind::Prepass), "{name}: {kinds:?}");
        assert_eq!(kinds.last(), Some(&PassKind::Draw), "{name}: {kinds:?}");
        assert!(
            times.windows(2).all(|pair| pair[0].end <= pair[1].end),
            "{name}: {times:?}"
        );

        // Off, no pass gets timestamps and nothing is left to arrive.
        renderer
            .stage
            .set_metrics(&scene.device, &scene.queue, Metrics::Off);
        assert!(!renderer.stage.measures_gpu() && renderer.stage.pass_times().is_empty());
    }
}

#[test]
fn triangles_are_counted() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        for (name, mut renderer) in renderers(&scene) {
            // As coarse as it gets: one step along each of the 2 segments
            // and across each of the 2 caps, and around either a circle of
            // 4 steps or 4 straight edges. Some of those face away, they
            // are counted but not drawn.
            let (drawn, away) = counted_with(&mut scene, &mut renderer, 4096.0, LodColors::Shaded);
            assert_eq!(drawn + away, 32, "{name}");
            assert!(away > 0 && drawn > 0, "{name}: {drawn} {away}");
            // Coloured by facing, they are drawn as well.
            let facing = counted_with(&mut scene, &mut renderer, 4096.0, LodColors::Facing);
            assert_eq!(facing, (32, away), "{name}");

            let fine = counted(&mut scene, &mut renderer, 0.25);
            let coarse = counted(&mut scene, &mut renderer, 4.0);
            assert!(
                fine > 4 * coarse / 2 && coarse > drawn,
                "{name}: {fine} {coarse}"
            );

            // What is out of view has none, of either.
            let camera = scene.camera;
            scene.camera.frame(Vec3::new(0.0, 60.0, 0.0), 7.0);
            let away = counted_with(&mut scene, &mut renderer, 0.25, LodColors::Shaded);
            assert_eq!(away, (0, 0), "{name}");
            scene.camera = camera;
        }
    }
}

/// Whether a pixel is the red of something which faces away, coloured by
/// facing.
fn faces_away(pixel: &[u8; 4]) -> bool {
    *pixel != BACKGROUND && u32::from(pixel[0]) > 2 * u32::from(pixel[1].max(pixel[2]))
}

/// Pieces which face away are left out, and nothing which could be seen
/// goes with them: drawn with them, coloured by facing, no pixel is
/// covered which is not without them, and hardly any is red. The pieces
/// left are cut and drawn alike either way, so not a single pixel may be
/// lost.
#[test]
fn what_faces_away_is_not_drawn() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        for (name, mut renderer) in renderers(&scene) {
            for (yaw, pitch) in [(0.0, 0.0), (1.4, 0.6), (3.0, -0.9), (-2.0, 0.3)] {
                let camera = scene.camera;
                scene.camera.yaw_pitch_delta(yaw, pitch);
                let (_, away) = counted_with(&mut scene, &mut renderer, 0.25, LodColors::Shaded);
                let culled = scene.drawn(&mut renderer, scene.auto(0.25, LodColors::Shaded));
                let all = scene.drawn(&mut renderer, scene.auto(0.25, LodColors::Facing));
                scene.camera = camera;

                let lit = covered(&all);
                assert!(lit > 500 && away > 0, "{name} {yaw}: {lit} {away}");
                let lost = all
                    .iter()
                    .zip(&culled)
                    .filter(|(all, culled)| **all != BACKGROUND && **culled == BACKGROUND)
                    .count();
                assert_eq!(lost, 0, "{name} {yaw}: of {lit}");
                let red = all.iter().filter(|pixel| faces_away(pixel)).count();
                assert!(red * 50 < lit, "{name} {yaw}: {red} of {lit} face away");
            }
        }
    }
}

#[test]
fn several_views_draw_the_same_patches() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        // Every view alone, as a reference.
        let front = scene.camera;
        let front_view = scene.auto(0.5, LodColors::Shaded);
        let alone_front = scene.drawn(&mut renderer, front_view);
        scene.camera.yaw_pitch_delta(1.4, 0.6);
        let side_view = scene.auto(0.5, LodColors::Shaded);
        let alone_side = scene.drawn(&mut renderer, side_view);
        assert!(different(&alone_front, &alone_side) > 200, "{name}");

        // Both prepared at once from the same patches, and drawn after.
        let key = scene.engine.output_key(&scene.instance, "surface").unwrap();
        let program = scene.engine.programs().get(scene.instance.program());
        let drawable = *scene
            .registry
            .drawable(&program.slot(program.outputs[0].slot).ty)
            .unwrap();
        let ran = scene.engine.executor().stats();
        let (store, executor) = scene.engine.parts_mut();
        executor.sync(store);
        let location = store.get(key).unwrap();
        let page = executor.page(location.page).unwrap();
        for (index, view) in [front_view, side_view].iter().enumerate() {
            renderer.stage.prepare_view(
                index,
                &scene.device,
                &scene.queue,
                (SIZE, SIZE),
                &drawable,
                DrawSource::Elements(page, location),
                view,
            );
        }
        let both: Vec<_> = (0..2)
            .map(|index| {
                picture(&scene.device, &scene.queue, |encoder, target| {
                    renderer.render_view(index, encoder, target, None)
                })
            })
            .collect();
        assert_eq!(different(&both[0], &alone_front), 0, "{name}");
        assert_eq!(different(&both[1], &alone_side), 0, "{name}");
        // Nothing was made again for the second view.
        let stats = scene.engine.executor().stats();
        assert_eq!(
            (stats.gpu, stats.cpu, stats.downloads),
            (ran.gpu, ran.cpu, ran.downloads)
        );
        scene.camera = front;
    }
}

/// The arguments of all views are written together, once before their
/// work, and only what changed: views drawn one after the other still
/// draw what they were prepared with, and a view prepared anew changes
/// its own picture alone.
#[test]
fn the_arguments_of_views_are_written_once_and_only_when_they_change() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let front = scene.camera;
        let front_view = scene.auto(0.5, LodColors::Shaded);
        let alone_front = scene.drawn(&mut renderer, front_view);
        scene.camera.yaw_pitch_delta(1.4, 0.6);
        let side_view = scene.auto(0.5, LodColors::Shaded);
        let alone_side = scene.drawn(&mut renderer, side_view);
        scene.camera = front;
        assert!(different(&alone_front, &alone_side) > 200, "{name}");

        let key = scene.engine.output_key(&scene.instance, "surface").unwrap();
        let program = scene.engine.programs().get(scene.instance.program());
        let drawable = *scene
            .registry
            .drawable(&program.slot(program.outputs[0].slot).ty)
            .unwrap();
        let (store, executor) = scene.engine.parts_mut();
        executor.sync(store);
        let location = store.get(key).unwrap();
        let page = executor.page(location.page).unwrap();
        let frame = |renderer: &mut Renderer, views: &[(usize, &DrawView)]| {
            for (index, view) in views {
                renderer.stage.prepare_view(
                    *index,
                    &scene.device,
                    &scene.queue,
                    (SIZE, SIZE),
                    &drawable,
                    DrawSource::Elements(page, location),
                    view,
                );
            }
            let before = renderer.stage.uniform_uploads();
            let pictures: Vec<_> = (0..2)
                .map(|index| {
                    picture(&scene.device, &scene.queue, |encoder, target| {
                        renderer.render_view(index, encoder, target, None)
                    })
                })
                .collect();
            let after = renderer.stage.uniform_uploads();
            (pictures, after.0 - before.0, after.1 - before.1)
        };

        // Both views new: one write for both, before the first is drawn.
        // View 0 looked from the side before, so only view 1 is written.
        let (both, writes, first) = frame(&mut renderer, &[(0, &side_view), (1, &front_view)]);
        assert_eq!(writes, 1, "{name}");
        assert_eq!(different(&both[0], &alone_side), 0, "{name}");
        assert_eq!(different(&both[1], &alone_front), 0, "{name}");

        // Prepared the same again: nothing to write.
        let (same, writes, _) = frame(&mut renderer, &[(0, &side_view), (1, &front_view)]);
        assert_eq!(writes, 0, "{name}");
        assert_eq!(different(&same[0], &alone_side), 0, "{name}");
        assert_eq!(different(&same[1], &alone_front), 0, "{name}");

        // One view turned: only its arguments are written, and the other
        // view still draws what it did.
        let (turned, writes, bytes) = frame(&mut renderer, &[(1, &side_view)]);
        assert_eq!(writes, 1, "{name}");
        // One slot each time, of at most the largest offset alignment
        // wgpu allows, 256 bytes; not the blocks of both views.
        assert!(bytes <= 256 && bytes == first, "{name}: {bytes} {first}");
        assert_eq!(different(&turned[0], &alone_side), 0, "{name}");
        assert_eq!(different(&turned[1], &alone_side), 0, "{name}");
    }
}

/// Views drawn together count into one buffer, each at its own place:
/// every one gets what it counts when it is drawn alone.
#[test]
fn several_views_count_their_own_triangles() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let front = scene.camera;
        let front_view = scene.auto(0.5, LodColors::Shaded);
        let alone_front = counted(&mut scene, &mut renderer, 0.5);
        scene.camera.frame(Vec3::ZERO, 40.0);
        let far_view = scene.auto(0.5, LodColors::Shaded);
        let alone_far = counted(&mut scene, &mut renderer, 0.5);
        scene.camera = front;
        assert!(alone_front > alone_far, "{name}: {alone_front} {alone_far}");

        let key = scene.engine.output_key(&scene.instance, "surface").unwrap();
        let program = scene.engine.programs().get(scene.instance.program());
        let drawable = *scene
            .registry
            .drawable(&program.slot(program.outputs[0].slot).ty)
            .unwrap();
        let (store, executor) = scene.engine.parts_mut();
        executor.sync(store);
        let location = store.get(key).unwrap();
        let page = executor.page(location.page).unwrap();
        // The far one first, so the front one is no leftover of view 0.
        for (index, view) in [far_view, front_view, far_view].iter().enumerate() {
            renderer.stage.prepare_view(
                index,
                &scene.device,
                &scene.queue,
                (SIZE, SIZE),
                &drawable,
                DrawSource::Elements(page, location),
                view,
            );
        }
        picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
        arrived(&scene, &mut renderer);
        let counted: Vec<_> = (0..3)
            .map(|index| renderer.stage.triangles(index))
            .collect();
        assert_eq!(
            counted,
            [Some(alone_far), Some(alone_front), Some(alone_far)],
            "{name}"
        );
    }
}

#[test]
fn many_patches_are_drawn_alike_both_ways() {
    // A long winding curve: 37 segments, more than two task groups' worth.
    let spine: Vec<_> = (0..40)
        .map(|i| {
            let t = i as f32 * 0.35;
            [t.cos() * 2.0, t * 0.3 - 2.0, t.sin() * 2.0, 1.0]
        })
        .collect();
    for circle in [true, false] {
        let Some(mut scene) = scene_along(circle, &spine) else {
            return;
        };
        let mut renderers = renderers(&scene);
        if renderers.len() < 2 {
            return;
        }
        // Close by, where some patches are cut into blocks, and far away,
        // where many small ones share a mesh shader.
        for (distance, error) in [(4.0, 0.25), (9.0, 1.0), (40.0, 0.5)] {
            scene.camera.frame(Vec3::ZERO, distance);
            let pulled = scene.drawn(&mut renderers[0].1, scene.auto(error, LodColors::Shaded));
            let meshed = scene.drawn(&mut renderers[1].1, scene.auto(error, LodColors::Shaded));
            let lit = covered(&pulled);
            assert!(lit > 100, "{lit}");
            let off = different(&pulled, &meshed);
            assert!(off * 50 < lit, "{off} of {lit} pixels differ at {distance}");

            let a = counted(&mut scene, &mut renderers[0].1, error);
            let b = counted(&mut scene, &mut renderers[1].1, error);
            assert_eq!(a, b);
        }
        assert!(renderers[1].1.stage.errors().is_empty());
    }
}

/// Tubes put onto three points along a line, as instances and copied.
fn instances_scene() -> Option<Scene> {
    instances_scene_on(device()?)
}

/// [`instances_scene`] on `device`.
fn instances_scene_on((device, queue): (wgpu::Device, wgpu::Queue)) -> Option<Scene> {
    let registry = registry();
    let mut b = ProgramBuilder::new("instances");
    let points = b.constant(&BENT.map(ControlPoint::from));
    let knots = b.constant(&clamped_uniform_knots(BENT.len()));
    let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
    let radius = b.constant::<f32>(&[0.3]);
    let circle = b.node(&CIRCLE, &[radius]).unwrap()[0];
    let tube = swept(&mut b, &registry, spine, circle).unwrap();

    let line = b.constant(
        &[
            [-3., -3., 0., 1.],
            [-1., -1., 0., 1.],
            [1., 1., 0., 1.],
            [3., 3., 0., 1.],
        ]
        .map(ControlPoint::from),
    );
    let knots = b.constant(&clamped_uniform_knots(4));
    let line = b.node(&NURBS, &[line, knots]).unwrap()[0];
    let count = b.constant(&[3u32]);
    let spacing = b.constant(&[0.0f32]);
    let t = b.constant::<f32>(&[]);
    let frames = b
        .node(
            &oneiroi_nodes::curve::SAMPLE_CURVE,
            &[line, count, spacing, t],
        )
        .unwrap()[0];
    let scale = b.constant(&[0.8f32]);
    let placed = oneiroi_nodes::with_defaults(
        &mut b,
        &registry,
        &instance::INSTANCE,
        &[frames, tube, scale],
    )
    .unwrap()[0];
    let copies = b.generic(&registry, &instance::REALIZE, &[placed]).unwrap()[0];
    b.output("instances", placed);
    b.output("copies", copies);
    material_constants(&mut b);

    let mut engine = Engine::new(GpuExecutor::new(device.clone(), queue.clone()));
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let mut camera = OrbitCamera::default();
    camera.yaw_pitch_delta(0.5, -0.4);
    camera.frame(Vec3::ZERO, 9.0);
    Some(Scene {
        device,
        queue,
        engine,
        registry,
        instance,
        camera,
    })
}

use oneiroi_nodes::instance;

impl Scene {
    /// The instances drawn where they are, from their rows and the shape
    /// they refer to. Those smaller than `min_pixels` are left out.
    fn instances(
        &mut self,
        renderer: &mut Renderer,
        view: DrawView,
        min_pixels: f32,
    ) -> Vec<[u8; 4]> {
        let rows = self.engine.output_key(&self.instance, "instances").unwrap();
        let (elements, groups) = self
            .engine
            .prototype_keys(&self.instance, "instances")
            .unwrap();
        let drawable = *self
            .registry
            .drawable(&<TubePatch as instance::Shape>::COPIES)
            .unwrap();

        // What the editor knows of the shape: a sphere around each group.
        let shape = self.engine.fetch_key::<u32>(elements).unwrap().to_vec();
        let offsets = self.engine.fetch_key::<u32>(groups).unwrap().to_vec();
        let words = <TubePatch as oneiroi_core::types::DataType>::INFO.words as usize;
        let len = shape.len() / words;
        let ranges: Vec<_> = match offsets.is_empty() {
            true => vec![0..len],
            false => offsets
                .windows(2)
                .map(|pair| pair[0] as usize..pair[1] as usize)
                .collect(),
        };
        let spheres: Vec<[f32; 4]> = ranges
            .iter()
            .map(|range| {
                let (center, radius) =
                    (drawable.bounds)(&shape[range.start * words..range.end * words]).unwrap();
                center.extend(radius).to_array()
            })
            .collect();
        let slots = ranges.iter().map(|range| range.len() as u32).max().unwrap();

        let (store, executor) = self.engine.parts_mut();
        executor.sync(store);
        let (rows, elements, groups) = (
            store.get(rows).unwrap(),
            store.get(elements).unwrap(),
            store.get(groups).unwrap(),
        );
        let rows_page = executor.page(rows.page).unwrap();
        let copies = Copies {
            outer: 0,
            places: 0,
            rows: (rows_page, rows),
            shape: CopiedShape {
                elements: (executor.page(elements.page).unwrap(), elements),
                groups: (executor.page(groups.page).unwrap_or(rows_page), groups),
                spheres: &spheres,
                detail: (drawable.detail)(&shape),
                quad: None,
                slots,
            },
            min_pixels,
            key: None,
        };
        renderer.look_from(
            &self.device,
            &self.queue,
            (SIZE, SIZE),
            view.view_projection,
            None,
        );
        renderer.stage.prepare_view(
            0,
            &self.device,
            &self.queue,
            (SIZE, SIZE),
            &drawable,
            DrawSource::Copies(copies),
            &view,
        );
        picture(&self.device, &self.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        })
    }
}

/// Instances look like the copies of their shape where they are, drawn
/// either way.
#[test]
fn instances_look_like_their_copies() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let instances = scene.instances(&mut renderer, view, 0.0);
        let copies = scene.output(&mut renderer, "copies", view);
        let lit = covered(&copies);
        assert!(lit > 300, "{name}: {lit}");
        assert!(
            different(&instances, &copies) * 50 < lit,
            "{name}: {} of {lit}",
            different(&instances, &copies)
        );
    }
}

/// Instances out of view are left out before anything else is done with
/// them, and so are those too small to see.
#[test]
fn instances_out_of_view_are_left_out() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let all = scene.instances(&mut renderer, scene.auto(0.25, LodColors::Shaded), 0.0);
        arrived(&scene, &mut renderer);
        let triangles = renderer.stage.triangles(0).unwrap();
        assert!(covered(&all) > 300 && triangles > 0, "{name}");

        // Only the instance at one end is in view.
        let camera = scene.camera;
        scene.camera.frame(Vec3::new(-3.0, -3.0, 0.0), 1.5);
        let one = scene.instances(&mut renderer, scene.auto(0.25, LodColors::Shaded), 0.0);
        arrived(&scene, &mut renderer);
        assert!(covered(&one) > 0, "{name}");

        // None of them. Counting comes after the culling, and finds
        // nothing left.
        scene.camera.frame(Vec3::new(0.0, 60.0, 0.0), 7.0);
        let none = scene.instances(&mut renderer, scene.auto(0.25, LodColors::Shaded), 0.0);
        arrived(&scene, &mut renderer);
        assert_eq!(covered(&none), 0, "{name}");
        assert_eq!(renderer.stage.triangles(0), Some(0), "{name}");

        // All in view, but each smaller than asked for.
        scene.camera = camera;
        let tiny = scene.instances(&mut renderer, scene.auto(0.25, LodColors::Shaded), 10_000.0);
        assert_eq!(covered(&tiny), 0, "{name}");
    }
}

#[test]
fn values_drawn_together_hide_each_other() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.view(8, 8);
        let surface = scene.drawn(&mut renderer, view);
        let spine = scene.output(
            &mut renderer,
            "spine",
            DrawView {
                color: Vec3::new(1.0, 0.0, 0.0),
                ..view
            },
        );
        assert!(
            different(&spine, &surface) > 100,
            "{name}: the curve alone is to be seen"
        );

        // The curve runs inside the tube, so the tube hides it: both in one
        // pass, with one depth.
        let program = scene.engine.programs().get(scene.instance.program());
        let drawables: Vec<_> = ["surface", "spine"]
            .iter()
            .map(|output| {
                let output = &program.outputs[program.output_index(output).unwrap()];
                *scene
                    .registry
                    .drawable(&program.slot(output.slot).ty)
                    .unwrap()
            })
            .collect();
        let keys = ["surface", "spine"]
            .map(|output| scene.engine.output_key(&scene.instance, output).unwrap());
        let (store, executor) = scene.engine.parts_mut();
        executor.sync(store);
        renderer.stage.clear();
        for (index, (key, drawable)) in keys.iter().zip(&drawables).enumerate() {
            let location = store.get(*key).unwrap();
            let page = executor.page(location.page).unwrap();
            let view = match index {
                0 => view,
                _ => DrawView {
                    color: Vec3::new(1.0, 0.0, 0.0),
                    ..view
                },
            };
            renderer.stage.prepare_view(
                index,
                &scene.device,
                &scene.queue,
                (SIZE, SIZE),
                drawable,
                DrawSource::Elements(page, location),
                &view,
            );
        }
        let together = picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
        // Only where the tube is open at its ends can the curve be seen.
        assert!(
            different(&together, &surface) < covered(&surface) / 50,
            "{name}"
        );
    }
}

/// How many hues are drawn, in steps of a degree, of the pixels which have
/// a colour at all: lit, and not grey.
fn hues(pixels: &[[u8; 4]]) -> usize {
    let mut seen = std::collections::HashSet::new();
    for pixel in pixels.iter().filter(|pixel| **pixel != BACKGROUND) {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|channel| channel as f32 / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        if max - min < 0.1 {
            continue;
        }
        let delta = max - min;
        let hue = if max == r {
            ((g - b) / delta).rem_euclid(6.0)
        } else if max == g {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        seen.insert((hue * 60.0) as u32);
    }
    seen.len()
}

#[test]
fn every_meshlet_gets_a_colour_of_its_own() {
    let Some(mut scene) = scene(false) else {
        return;
    };
    scene.camera.frame(Vec3::ZERO, 5.0);
    for (name, mut renderer) in renderers(&scene) {
        let shaded = hues(&scene.drawn(&mut renderer, scene.auto(0.1, LodColors::Shaded)));
        assert!(
            shaded <= 2,
            "{name}: shaded, the surface is one colour, not {shaded}"
        );
        // Fine, a large patch is cut into blocks, a meshlet each; coarse,
        // several small patches share one. Without mesh shaders every
        // patch gets a colour of its own however fine it is.
        let fine = hues(&scene.drawn(&mut renderer, scene.auto(0.1, LodColors::Meshlets)));
        let coarse = hues(&scene.drawn(&mut renderer, scene.auto(64.0, LodColors::Meshlets)));
        assert!(fine > 8, "{name}: {fine} colours");
        if name == "mesh shaders" {
            assert!(
                fine > coarse,
                "{name}: {fine} colours fine, {coarse} coarse"
            );
        }
    }
}

/// A material reads its constants right where they are: what a constant
/// holds changes the picture with nothing written for it, whatever it was
/// computed or uploaded by, got at in an array of all pages or bound with
/// the draw, from as many pages as it is in.
#[test]
fn a_material_reads_its_constants_where_they_are() {
    let red = [255, 0, 0, 255];
    let yellow = [255, 255, 0, 255];
    let Some(mut scene) = scene(true) else {
        return;
    };
    let unlit = MaterialSettings {
        lighting: Lighting::Unlit,
        ..Default::default()
    };
    let mut ways = vec![Access::Slots];
    match image_access(&scene.device) {
        Access::Bindless => ways.push(Access::Bindless),
        Access::Slots => common::unchecked_without(
            common::Feature::BindingArrays,
            "no binding arrays, only pages bound with every draw were checked",
        ),
    }
    let renderers: Vec<_> = ways
        .into_iter()
        .flat_map(|access| {
            renderers(&scene)
                .into_iter()
                .map(move |renderer| (access, renderer))
        })
        .collect();
    for (access, (name, mut renderer)) in renderers {
        let name = format!("{name}, {access:?}");
        let (device, queue) = (scene.device.clone(), scene.queue.clone());
        renderer
            .stage
            .use_images(Images::with_access(&device, &queue, access));
        let view = scene.auto(0.25, LodColors::Shaded);
        let (generated, constants) = scene.material_of("red", "one", unlit);
        let bound: Vec<_> = constants.iter().map(|(page, at)| (page, *at)).collect();
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings: unlit,
                constants: &bound,
                images: &[],
            }),
        );
        scene.drawn(&mut renderer, view);
        renderer.stage.wait_for_pipelines();
        let colored = scene.drawn(&mut renderer, view);
        assert!(colored.contains(&red), "{name}");
        let writes = renderer.stage.table_writes();

        // The base colour becomes yellow where it is, the material the same.
        let (page, at) = &constants[0];
        let words = [1f32, 1.0, 0.0].map(f32::to_bits);
        scene
            .queue
            .write_buffer(page, u64::from(at.offset) * 4, bytemuck::cast_slice(&words));
        let recolored = scene.drawn(&mut renderer, view);
        assert!(!recolored.contains(&red), "{name}");
        assert_eq!(
            covered_by(&recolored, yellow),
            covered_by(&colored, red),
            "{name}"
        );
        assert_eq!(
            renderer.stage.table_writes(),
            writes,
            "{name}: nothing written"
        );
        let words = [1f32, 0.0, 0.0].map(f32::to_bits);
        scene
            .queue
            .write_buffer(page, u64::from(at.offset) * 4, bytemuck::cast_slice(&words));
        assert_eq!(scene.drawn(&mut renderer, view), colored, "{name}");

        // What it gives off in a buffer of its own, far into it, the rest
        // where they were: each read in its own page.
        let magenta = [255, 0, 255, 255];
        let far = 200_000;
        let other = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (far + 4) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let words = [1f32, 0.0, 1.0].map(f32::to_bits);
        queue.write_buffer(&other, far * 4, bytemuck::cast_slice(&words));
        // The constant of the third expression, the one it gives off.
        let emissive = generated
            .constants
            .iter()
            .position(|&expr| expr == 2)
            .unwrap();
        let mut moved = bound.clone();
        moved[emissive] = (
            &other,
            oneiroi_core::store::Location {
                page: 9,
                offset: far as u32,
                len: 3,
            },
        );
        renderer.stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &generated.wgsl,
                structure: generated.structure,
                settings: unlit,
                constants: &moved,
                images: &[],
            }),
        );
        let moved = scene.drawn(&mut renderer, view);
        assert_eq!(
            covered_by(&moved, magenta),
            covered_by(&colored, red),
            "{name}"
        );
        assert!(
            renderer.stage.table_writes() > writes,
            "{name}: where it is changed"
        );
    }
}

/// A host which draws only when it is woken ends up with the material: it is
/// woken once the shader can be drawn with, and not before.
#[test]
fn a_compiled_material_wakes_the_host() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.view(8, 8);
        let plain = scene.drawn(&mut renderer, view);
        let (send, woken) = std::sync::mpsc::channel();
        renderer.stage.wake_when_compiled(move || {
            let _ = send.send(());
        });
        scene.material(&mut renderer, "red", Faces::Front);
        assert_eq!(scene.drawn(&mut renderer, view), plain, "{name}");
        woken
            .recv_timeout(std::time::Duration::from_secs(120))
            .expect("woken");
        while renderer.stage.compiling() {
            let colored = scene.drawn(&mut renderer, view);
            if renderer.stage.compiling() {
                woken
                    .recv_timeout(std::time::Duration::from_secs(120))
                    .expect("woken again");
            } else {
                assert_ne!(colored, plain, "{name}");
            }
        }
    }
}

/// A surface with a material is drawn in its colours, once the shader of
/// the material is compiled on another thread: until then without it. The
/// colour is a constant read on the GPU, so another colour is the same
/// shader, and the shape is the same with any material.
#[test]
fn a_material_colours_what_it_is_on() {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        for view in [scene.view(8, 8), scene.auto(0.25, LodColors::Shaded)] {
            let plain = scene.drawn(&mut renderer, view);
            assert!(covered(&plain) > 500, "{name}");
            assert!(!plain.contains(&red), "{name}");

            scene.material(&mut renderer, "red", Faces::Front);
            let compiling = scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            let colored = scene.drawn(&mut renderer, view);
            // Where the same constants are is not written again.
            let writes = renderer.stage.table_writes();
            assert!(writes > 0, "{name}");
            assert_eq!(scene.drawn(&mut renderer, view), colored, "{name}");
            assert_eq!(renderer.stage.table_writes(), writes, "{name}");
            scene.material(&mut renderer, "green", Faces::Front);
            let recolored = scene.drawn(&mut renderer, view);
            assert!(renderer.stage.table_writes() > writes, "{name}");
            assert!(
                !renderer.stage.compiling(),
                "{name}: another colour is the same shader"
            );
            // And back: where the first constants are is written again.
            scene.material(&mut renderer, "red", Faces::Front);
            assert_eq!(scene.drawn(&mut renderer, view), colored, "{name}");
            scene.material(&mut renderer, "green", Faces::Front);
            assert_eq!(scene.drawn(&mut renderer, view), recolored, "{name}");
            // Prepared again before it was drawn.
            scene.material(&mut renderer, "red", Faces::Front);
            scene.prepare_at(&mut renderer, 0, "surface", (SIZE, SIZE), view);
            assert_eq!(scene.drawn(&mut renderer, view), colored, "{name}");
            renderer.stage.use_material(0, None);
            let again = scene.drawn(&mut renderer, view);

            // The first frame did not wait for the shader of the material.
            assert_eq!(compiling, plain, "{name}");
            assert_eq!(again, plain, "{name}");
            for (pixels, color) in [(&colored, red), (&recolored, green)] {
                let wrong = pixels
                    .iter()
                    .zip(&plain)
                    .filter(|(pixel, plain)| match **plain == BACKGROUND {
                        true => **pixel != BACKGROUND,
                        false => **pixel != color,
                    })
                    .count();
                assert_eq!(wrong, 0, "{name}: {:?}", color);
            }
        }
    }
}

/// Two tubes, "a" and "b" behind it, and both joined: "first" and
/// "second" are their slices of the join, which are parts of it.
fn joined_tubes(registry: &NodeRegistry) -> oneiroi_core::program::Program {
    let mut b = ProgramBuilder::new("slices");
    let tube = |b: &mut ProgramBuilder, by: f32| {
        let points: Vec<ControlPoint> = BENT
            .iter()
            .map(|[x, y, z, w]| ControlPoint::from([*x, y + by, z - by, *w]))
            .collect();
        let points = b.constant(&points);
        let knots = b.constant(&clamped_uniform_knots(BENT.len()));
        let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let radius = b.constant::<f32>(&[0.3]);
        let profile = b.node(&CIRCLE, &[radius]).unwrap()[0];
        swept(b, registry, spine, profile).unwrap()
    };
    let a = tube(&mut b, 0.0);
    let behind = tube(&mut b, 0.8);
    let (joined, starts) = b.join_starts(&[a, behind]).unwrap();
    let first = b.slice(joined, starts, 0..1);
    let second = b.slice(joined, starts, 1..2);
    b.output("first", first);
    b.output("a", a);
    b.output("b", behind);
    b.output("second", second);
    b.output("joined", joined);
    material_constants(&mut b);
    b.finish()
}

/// Runs of a joined value, each drawn with its own material, look like
/// what they were joined of, drawn the same way: they are parts of the
/// value, which are drawn where they are.
#[test]
fn runs_of_a_join_are_drawn_like_their_parts() {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let Some(mut scene) = scene_of(joined_tubes) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        for view in [scene.view(8, 8), scene.auto(0.25, LodColors::Shaded)] {
            let settings = MaterialSettings {
                lighting: Lighting::Unlit,
                ..Default::default()
            };
            let mut together = Vec::new();
            for outputs in [["a", "b"], ["first", "second"]] {
                renderer.stage.clear();
                scene.look(&mut renderer, &view);
                for (index, (output, color)) in outputs.iter().zip(["red", "green"]).enumerate() {
                    scene.material_at(&mut renderer, index, color, "one", settings);
                    scene.prepare_at(&mut renderer, index, output, (SIZE, SIZE), view);
                }
                renderer.stage.wait_for_pipelines();
                // Prepared again once the material is there.
                for (index, output) in outputs.iter().enumerate() {
                    scene.prepare_at(&mut renderer, index, output, (SIZE, SIZE), view);
                }
                together.push(picture(&scene.device, &scene.queue, |encoder, target| {
                    renderer.render_all(encoder, target, None)
                }));
            }
            let count = |color| together[1].iter().filter(|pixel| **pixel == color).count();
            assert!(count(red) > 300 && count(green) > 100, "{name}");
            assert_eq!(different(&together[0], &together[1]), 0, "{name}");
        }
    }
}

/// Runs of a joined value drawn in one view, each with its material, look
/// like what they were joined of, each drawn on its own: the prepass finds
/// the slice of every patch, and draws each material once, so that all
/// pixels of a draw read the same constants. Runs of the same material
/// are one draw.
#[test]
fn runs_drawn_in_one_view_look_like_their_parts() {
    let Some(mut scene) = scene_of(joined_tubes) else {
        return;
    };
    let unlit = MaterialSettings {
        lighting: Lighting::Unlit,
        ..Default::default()
    };
    // A mask with an alpha of one has no holes: the same colour, but a
    // shader of its own.
    let mask = MaterialSettings {
        alpha_mode: AlphaMode::Mask,
        ..unlit
    };
    let joined = scene.engine.output_key(&scene.instance, "joined").unwrap();
    let second = scene.engine.output_key(&scene.instance, "second").unwrap();
    let program = scene.engine.programs().get(scene.instance.program());
    let words = program
        .slot(program.outputs[program.output_index("joined").unwrap()].slot)
        .ty
        .words;
    let (store, _) = scene.engine.parts_mut();
    let (joined, second) = (store.get(joined).unwrap(), store.get(second).unwrap());
    let split = (second.offset - joined.offset) / words;
    assert!(split > 0);
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        // Apart, as a reference.
        renderer.stage.clear();
        scene.look(&mut renderer, &view);
        for (index, (output, color)) in ["a", "b"].iter().zip(["red", "green"]).enumerate() {
            scene.material_at(&mut renderer, index, color, "one", unlit);
            scene.prepare_at(&mut renderer, index, output, (SIZE, SIZE), view);
        }
        renderer.stage.wait_for_pipelines();
        for (index, output) in ["a", "b"].iter().enumerate() {
            scene.prepare_at(&mut renderer, index, output, (SIZE, SIZE), view);
        }
        let apart = picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
        let count = |pixels: &[[u8; 4]], color: [u8; 4]| {
            pixels.iter().filter(|pixel| **pixel == color).count()
        };
        assert!(count(&apart, [255, 0, 0, 255]) > 300, "{name}");
        assert!(count(&apart, [0, 255, 0, 255]) > 100, "{name}");

        for (second_settings, draws) in [(unlit, 2), (mask, 2)] {
            let red = scene.material_of("red", "one", unlit);
            let green = scene.material_of("green", "one", second_settings);
            fn constants(
                of: &[(wgpu::Buffer, oneiroi_core::store::Location)],
            ) -> Vec<(&wgpu::Buffer, oneiroi_core::store::Location)> {
                of.iter()
                    .map(|(page, location)| (page, *location))
                    .collect()
            }
            let (red_constants, green_constants) = (constants(&red.1), constants(&green.1));
            let slices = [
                ViewSlice {
                    first: 0,
                    material: Some(ViewMaterial {
                        wgsl: &red.0.wgsl,
                        structure: red.0.structure,
                        settings: unlit,
                        constants: &red_constants,
                        images: &[],
                    }),
                },
                ViewSlice {
                    first: split,
                    material: Some(ViewMaterial {
                        wgsl: &green.0.wgsl,
                        structure: green.0.structure,
                        settings: second_settings,
                        constants: &green_constants,
                        images: &[],
                    }),
                },
            ];
            renderer.stage.clear();
            renderer.stage.use_slices(0, &slices);
            scene.prepare_at(&mut renderer, 0, "joined", (SIZE, SIZE), view);
            renderer.stage.wait_for_pipelines();
            scene.prepare_at(&mut renderer, 0, "joined", (SIZE, SIZE), view);
            let together = picture(&scene.device, &scene.queue, |encoder, target| {
                renderer.render_all(encoder, target, None)
            });
            assert_eq!(different(&together, &apart), 0, "{name}: {draws} draws");
            assert_eq!(renderer.stage.draws(0), draws, "{name}");
        }

        // Both slices of the same material: one draw, all of it red.
        let (red, constants) = scene.material_of("red", "one", unlit);
        let constants: Vec<_> = constants.iter().map(|(page, at)| (page, *at)).collect();
        let material = ViewMaterial {
            wgsl: &red.wgsl,
            structure: red.structure,
            settings: unlit,
            constants: &constants,
            images: &[],
        };
        let slices = [
            ViewSlice {
                first: 0,
                material: Some(material),
            },
            ViewSlice {
                first: split,
                material: Some(material),
            },
        ];
        renderer.stage.clear();
        renderer.stage.use_slices(0, &slices);
        scene.prepare_at(&mut renderer, 0, "joined", (SIZE, SIZE), view);
        let red_only = picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
        assert_eq!(renderer.stage.draws(0), 1, "{name}");
        assert_eq!(
            count(&red_only, [255, 0, 0, 255]),
            count(&apart, [255, 0, 0, 255]) + count(&apart, [0, 255, 0, 255]),
            "{name}"
        );
    }
}

/// Instances and copies are coloured by their material all the same.
#[test]
fn a_material_colours_instances() {
    let red = [255, 0, 0, 255];
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        for view in [scene.view(8, 8), scene.auto(0.25, LodColors::Shaded)] {
            let plain = [
                scene.instances(&mut renderer, view, 0.0),
                scene.output(&mut renderer, "copies", view),
            ];
            scene.material(&mut renderer, "red", Faces::Front);
            // Each type compiles the material for itself.
            scene.instances(&mut renderer, view, 0.0);
            scene.output(&mut renderer, "copies", view);
            renderer.stage.wait_for_pipelines();
            let colored = [
                scene.instances(&mut renderer, view, 0.0),
                scene.output(&mut renderer, "copies", view),
            ];
            renderer.stage.use_material(0, None);
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            for (plain, colored) in plain.iter().zip(&colored) {
                assert!(covered(plain) > 300, "{name}");
                let wrong = colored
                    .iter()
                    .zip(plain)
                    .filter(|(pixel, plain)| match **plain == BACKGROUND {
                        true => **pixel != BACKGROUND,
                        false => **pixel != red,
                    })
                    .count();
                assert_eq!(wrong, 0, "{name}");
            }
        }
    }
}

/// The constants of a standard material of `base`, `tint` and `layer`
/// over what faces up, with a mask of `mask`.
fn standard(base: &'static str, tint: &'static str, mask: &'static str) -> [&'static str; 15] {
    standard_at(base, tint, mask, "nil")
}

/// [`standard`] with the threshold of the mask the output `threshold`.
fn standard_at(
    base: &'static str,
    tint: &'static str,
    mask: &'static str,
    threshold: &'static str,
) -> [&'static str; 15] {
    [
        base, "one", "one", "nil", "one", "nil", "zero", "one", tint, "green", "nil", "one", mask,
        threshold, "soft",
    ]
}

/// The second layer of a standard material covers what faces up, and
/// nothing without a mask.
#[test]
fn a_standard_layer_covers_what_faces_up() {
    let (red, green) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let count = |renderer: &mut Renderer, scene: &mut Scene, mask| {
            scene.standard_at(renderer, 0, standard("red", "zero", mask));
            scene.drawn(renderer, view);
            renderer.stage.wait_for_pipelines();
            let pixels = scene.drawn(renderer, view);
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            let of = |color| pixels.iter().filter(|pixel| **pixel == color).count();
            (of(red), of(green), covered(&pixels))
        };
        let (red_up, green_up, covered_up) = count(&mut renderer, &mut scene, "facing");
        assert!(
            red_up > 150 && green_up > 150,
            "{name}: {red_up} red, {green_up} green"
        );
        // Only the soft edge of the layer is neither.
        assert!(red_up + green_up > covered_up * 9 / 10, "{name}");
        // The layer is where the normal points up, or the surface is above
        // nothing, and the base where not: the green of a picture of the
        // normals, or of the positions.
        for (mask, input) in [
            ("facing", ShadedInput::Normal),
            ("height", ShadedInput::WorldPosition),
        ] {
            scene.standard_at(&mut renderer, 0, standard("red", "zero", mask));
            scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            let layered = scene.drawn(&mut renderer, view);
            scene.shown(&mut renderer, input);
            scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            let shown = scene.drawn(&mut renderer, view);
            let misplaced = layered
                .iter()
                .zip(&shown)
                .filter(|(layered, shown)| {
                    (**layered == green && shown[1] < 20) || (**layered == red && shown[1] > 60)
                })
                .count();
            let green = layered.iter().filter(|pixel| **pixel == green).count();
            assert!(green > 150, "{name}: {mask}");
            assert!(misplaced < 10, "{name}: {mask} {misplaced}");
        }
        // The part of a tube is 0 everywhere.
        for (threshold, layer) in [("nil", true), ("one", false)] {
            scene.standard_at(
                &mut renderer,
                0,
                standard_at("red", "zero", "part", threshold),
            );
            scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            let pixels = scene.drawn(&mut renderer, view);
            let all = pixels
                .iter()
                .filter(|pixel| **pixel == [green, red][usize::from(!layer)]);
            assert_eq!(all.count(), covered(&pixels), "{name}: part {threshold}");
        }
        let (red_none, green_none, covered_none) = count(&mut renderer, &mut scene, "unmasked");
        assert_eq!((red_none, green_none), (covered_none, 0), "{name}");
    }
}

/// A material compiled up front draws from the first frame on: nothing
/// waits for it.
#[test]
fn a_material_compiled_up_front_draws_at_once() {
    let red = [255, 0, 0, 255];
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let shader = standard_material(&settings);
        let drawables: Vec<_> = scene.registry.drawables().copied().collect();
        renderer.stage.compile_materials_in_background(
            &scene.device,
            &drawables,
            &[SharedMaterial::new(&shader, settings)],
        );
        // The shaders of the types, which compile_in_background makes.
        scene.drawn(&mut renderer, view);
        renderer.stage.wait_for_pipelines();
        assert!(!renderer.stage.compiling(), "{name}");
        scene.standard_at(&mut renderer, 0, standard("red", "zero", "unmasked"));
        let first = scene.drawn(&mut renderer, view);
        assert!(
            !renderer.stage.compiling(),
            "{name}: nothing left to compile"
        );
        assert!(covered(&first) > 500, "{name}");
        assert_eq!(
            first.iter().filter(|pixel| **pixel == red).count(),
            covered(&first),
            "{name}"
        );
    }
}

/// The material of what is on screen is compiled along with the shaders of its
/// type: asked for only once those are there, it would wait for all of them first,
/// which are half a minute on DX12.
#[test]
fn a_material_does_not_wait_for_the_shaders_of_its_type() {
    let red = [255, 0, 0, 255];
    let Some(mut scene) = scene(true) else {
        return;
    };
    for mesh_shaders in [true, false] {
        // Its own pipelines, so that no other test compiled them already.
        let mut renderer = Renderer::new(&scene.device, FORMAT);
        if !mesh_shaders {
            renderer = without_mesh_shaders(renderer);
        }
        let tube = scene
            .registry
            .drawable(&<TubePatch as oneiroi_core::types::DataType>::INFO)
            .unwrap();
        renderer.stage.compile_in_background(&scene.device, [tube]);
        let view = scene.auto(0.25, LodColors::Shaded);
        scene.standard_at(&mut renderer, 0, standard("red", "zero", "unmasked"));
        scene.drawn(&mut renderer, view);
        renderer.stage.wait_for_pipelines();
        let second = scene.drawn(&mut renderer, view);
        assert!(
            !renderer.stage.compiling(),
            "mesh shaders {mesh_shaders}: the first frame asked for everything"
        );
        assert!(covered(&second) > 500, "mesh shaders {mesh_shaders}");
        let reds = second.iter().filter(|pixel| **pixel == red).count();
        assert_eq!(reds, covered(&second), "mesh shaders {mesh_shaders}");
    }
}

/// While the shader which picks the detail compiles, the surface is there with
/// fixed steps, as large as it will be: with one step around a tube it had no
/// width, and nothing was seen.
#[test]
fn fixed_steps_stand_in_for_the_detail() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let mut renderer = Renderer::new(&scene.device, FORMAT);
    let tube = scene
        .registry
        .drawable(&<TubePatch as oneiroi_core::types::DataType>::INFO)
        .unwrap();
    // The thread which compiles stops after each shader until a frame is drawn
    // with it. Else the last one can be there before the frame which is to go
    // without it.
    let (compiled, wait_compiled) = std::sync::mpsc::channel();
    let (go, wait_go) = std::sync::mpsc::channel::<()>();
    let wait_go = std::sync::Mutex::new(wait_go);
    renderer.stage.wake_when_compiled(move || {
        let _ = compiled.send(());
        let _ = wait_go.lock().unwrap().recv();
    });
    renderer.stage.compile_in_background(&scene.device, [tube]);
    let view = scene.auto(0.25, LodColors::Shaded);
    let stand_in = loop {
        wait_compiled.recv().expect("it never showed up");
        let picture = scene.drawn(&mut renderer, view);
        if renderer.stage.has_prepared() {
            break picture;
        }
        go.send(()).unwrap();
    };
    assert!(renderer.stage.compiling());
    drop(go);
    renderer.stage.wait_for_pipelines();
    let picked = scene.drawn(&mut renderer, view);
    assert_ne!(stand_in, picked, "nothing stood in");
    let (few, all) = (covered(&stand_in), covered(&picked));
    assert!(all > 500);
    assert!(
        few * 100 > all * 95 && few * 95 < all * 100,
        "{few} of {all}"
    );
}

/// Copies of a standard material with a tint stray from its colour, each
/// by its own amount, and without a tint have exactly it.
#[test]
fn a_standard_tint_varies_the_colour_of_copies() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.view(8, 8);
        let colors = |renderer: &mut Renderer, scene: &mut Scene, tint| {
            scene.standard_at(renderer, 0, standard("red", tint, "unmasked"));
            scene.instances(renderer, view, 0.0);
            renderer.stage.wait_for_pipelines();
            let pixels = scene.instances(renderer, view, 0.0);
            let mut colors: Vec<[u8; 4]> = pixels
                .into_iter()
                .filter(|pixel| *pixel != BACKGROUND)
                .collect();
            colors.sort_unstable();
            colors.dedup();
            colors
        };
        assert_eq!(
            colors(&mut renderer, &mut scene, "zero"),
            [[255, 0, 0, 255]],
            "{name}"
        );
        // Into hue, saturation and value and back is the same colour.
        // Red, green and blue highest each once.
        for base in ["orange", "teal", "violet"] {
            let plain = |renderer: &mut Renderer, scene: &mut Scene, tint| {
                scene.standard_at(renderer, 0, standard(base, tint, "unmasked"));
                scene.instances(renderer, view, 0.0);
                renderer.stage.wait_for_pipelines();
                scene.instances(renderer, view, 0.0)
            };
            let untinted = plain(&mut renderer, &mut scene, "zero");
            let faint = plain(&mut renderer, &mut scene, "faint");
            assert!(covered(&untinted) > 300, "{name}");
            let off = untinted
                .iter()
                .zip(&faint)
                .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1))
                .count();
            assert_eq!(off, 0, "{name}: {base}");
        }
        let tinted = colors(&mut renderer, &mut scene, "hue");
        // Three copies, each fully saturated and bright in a hue of its own.
        assert_eq!(tinted.len(), 3, "{name}: {tinted:?}");
        for color in &tinted {
            assert_eq!(color.iter().take(3).max(), Some(&255), "{name}: {tinted:?}");
            assert_eq!(color.iter().take(3).min(), Some(&0), "{name}: {tinted:?}");
        }
    }
}

/// Reads the first `words` of `buffer` back, waiting for them.
fn read_back(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer) -> Vec<f32> {
    let size = buffer.size();
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::cast_slice(&staging.get_mapped_range(..).unwrap()).to_vec()
}

/// The diffuse light of an environment: the same light from everywhere is
/// only its constant harmonic, `L·√(4π)`, and a sky brighter above than
/// below leans up, along the harmonic of y.
#[test]
fn the_light_from_around_is_projected_onto_harmonics() {
    let Some((device, queue)) = device() else {
        return;
    };
    let light = Vec3::new(0.5, 0.25, 1.0);
    let uniform = Environment::new(&device, &queue, &Sky::uniform(light));
    let sh = read_back(&device, &queue, uniform.sh());
    let constant = light * (4.0 * std::f32::consts::PI).sqrt();
    for channel in 0..3 {
        assert!((sh[channel] - constant[channel]).abs() < 1e-3, "{sh:?}");
    }
    for (k, coefficient) in sh.chunks(4).enumerate().skip(1) {
        assert!(
            coefficient[..3].iter().all(|c| c.abs() < 1e-3),
            "{k}: {sh:?}"
        );
    }

    let above = Sky {
        ground: Vec3::ZERO,
        ..Sky::uniform(light)
    };
    let sh = read_back(
        &device,
        &queue,
        Environment::new(&device, &queue, &above).sh(),
    );
    // y is the second harmonic, x the fourth.
    assert!(sh[4] > 0.1 && sh[12].abs() < 1e-3, "{sh:?}");
}

/// A white surface which only scatters, under the same light from
/// everywhere, sends exactly that light back: the furnace test. In sRGB,
/// 0.5 is 188.
#[test]
fn a_white_surface_in_a_furnace_is_as_bright_as_the_furnace() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let environment =
            Environment::new(&scene.device, &scene.queue, &Sky::uniform(Vec3::splat(0.5)));
        renderer.use_environment(environment);
        for view in [scene.view(8, 8), scene.auto(0.25, LodColors::Shaded)] {
            scene.material_lit(&mut renderer, "white", Faces::Front, Lighting::Lit);
            scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            let lit = scene.drawn(&mut renderer, view);
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            let surface: Vec<_> = lit.iter().filter(|pixel| **pixel != BACKGROUND).collect();
            assert!(surface.len() > 500, "{name}");
            let off = surface
                .iter()
                .filter(|pixel| pixel[..3].iter().any(|c| c.abs_diff(188) > 2))
                .count();
            assert_eq!(off, 0, "{name}: {:?}", surface.first());
        }
    }
}

/// The sun lights what faces it: from behind the camera everything which
/// can be seen, from behind the surface nothing which can.
#[test]
fn the_sun_lights_what_faces_it() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let toward_camera = (scene.camera.position() - scene.camera.target()).normalize();
        let mut brightness = Vec::new();
        for sun_direction in [toward_camera, -toward_camera] {
            let sky = Sky {
                sun_direction,
                sun_illuminance: std::f32::consts::PI,
                sun_color: Vec3::ONE,
                ..Sky::uniform(Vec3::ZERO)
            };
            renderer.use_environment(Environment::new(&scene.device, &scene.queue, &sky));
            scene.material_lit(&mut renderer, "white", Faces::Front, Lighting::Lit);
            scene.drawn(&mut renderer, view);
            renderer.stage.wait_for_pipelines();
            let lit = scene.drawn(&mut renderer, view);
            let surface: Vec<_> = lit.iter().filter(|pixel| **pixel != BACKGROUND).collect();
            assert!(surface.len() > 500, "{name}");
            let mean =
                surface.iter().map(|pixel| u32::from(pixel[1])).sum::<u32>() / surface.len() as u32;
            brightness.push(mean);
        }
        assert!(
            brightness[0] > 120 && brightness[1] < 3,
            "{name}: {brightness:?}"
        );
    }
}

/// The view of the sun's shadow map of `shadow`, as fine as `scene`'s
/// views.
fn shadow_view(shadow: &SunShadow) -> DrawView {
    let size = SHADOW_SIZE as f32;
    DrawView {
        view_projection: shadow.view_projection,
        world: Affine3A::IDENTITY,
        light: Vec3::Y,
        color: Vec3::ONE,
        rings: 1,
        sides: 1,
        auto: Some(AutoDetail {
            error: 0.25,
            max_level: 6,
            viewport: (size, size),
            colors: LodColors::Shaded,
            count: false,
        }),
    }
}

/// Lit only by a sun of `sun_direction` whose light makes white white.
fn sun_only(sun_direction: Vec3) -> Sky {
    Sky {
        sun_direction,
        sun_illuminance: std::f32::consts::PI,
        sun_color: Vec3::ONE,
        ..Sky::uniform(Vec3::ZERO)
    }
}

/// The white surface of `receiver` lit by `sky`, and how many of its
/// pixels are lit. Its sun casts shadows if `itself` or `occluder` cast
/// them: view 1 is `receiver`'s view of the shadow map, view 2 the one of
/// `occluder`, which is only seen in the shadow map, with the material
/// of view 2.
fn shadowed(
    receiver: &mut Scene,
    renderer: &mut Renderer,
    sky: &Sky,
    itself: bool,
    mut occluder: Option<&mut Scene>,
) -> (Vec<[u8; 4]>, usize) {
    let view = receiver.auto(0.25, LodColors::Shaded);
    renderer.use_environment(Environment::new(&receiver.device, &receiver.queue, sky));
    receiver.material_lit(renderer, "white", Faces::Front, Lighting::Lit);
    let shadow = SunShadow::around(sky, Vec3::new(0.0, 0.5, 0.0), 4.0);
    let casting = itself || occluder.is_some();
    let seen = view.view_projection;
    let (device, queue) = (&receiver.device, &receiver.queue);
    renderer.look_from(device, queue, (SIZE, SIZE), seen, casting.then_some(shadow));
    renderer.stage.shadow_view(1, true);
    renderer.stage.shadow_view(2, true);
    let shadow_size = (SHADOW_SIZE, SHADOW_SIZE);
    let mut pixels = Vec::new();
    for _ in 0..2 {
        renderer.stage.clear();
        receiver.prepare_at(renderer, 0, "surface", (SIZE, SIZE), view);
        if itself {
            receiver.prepare_at(renderer, 1, "surface", shadow_size, shadow_view(&shadow));
        }
        if let Some(occluder) = occluder.as_deref_mut() {
            occluder.prepare_at(renderer, 2, "surface", shadow_size, shadow_view(&shadow));
        }
        renderer.stage.wait_for_pipelines();
        pixels = picture(&receiver.device, &receiver.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
    }
    let surface = pixels.iter().filter(|pixel| **pixel != BACKGROUND).count();
    assert!(surface > 500, "{surface}");
    let lit = pixels
        .iter()
        .filter(|pixel| **pixel != BACKGROUND && pixel[1] > 60)
        .count();
    (pixels, lit)
}

/// A straight tube high above the bent one, along it.
const ABOVE: [[f32; 4]; 4] = [
    [-3., 3., 0.3, 1.],
    [-1., 3., 0.3, 1.],
    [1., 3., 0.3, 1.],
    [3., 3., 0.3, 1.],
];

/// The tube along [`ABOVE`], wide enough to shadow all of the one below.
fn above() -> Option<Scene> {
    above_of(true)
}

/// [`above`], round or square.
fn above_of(circle: bool) -> Option<Scene> {
    scene_scaled(
        circle,
        &ABOVE,
        &[Vec3::new(0.0, 4.0, 0.0), Vec3::new(1.0, 4.0, 0.0)],
    )
}

/// A surface in the sun does not shadow what the sun sees of it: with
/// the sun behind the camera, it looks the same with its own shadows as
/// without them.
#[test]
fn a_surface_does_not_shadow_what_the_sun_sees_of_it() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let toward_camera = (scene.camera.position() - scene.camera.target()).normalize();
    let sky = sun_only(toward_camera);
    for (name, mut renderer) in renderers(&scene) {
        let (without, lit) = shadowed(&mut scene, &mut renderer, &sky, false, None);
        assert!(lit > 500, "{name}: {lit}");
        let (with, _) = shadowed(&mut scene, &mut renderer, &sky, true, None);
        let off = different(&without, &with);
        assert!(off < 10, "{name}: {off} pixels differ");
    }
}

/// What is in the way of the sun shadows what is behind it, also where
/// it can not be seen itself: a tube high above, only in the shadow map,
/// darkens the top of the one below.
#[test]
fn what_is_in_the_way_of_the_sun_shadows_what_is_behind_it() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let Some(mut above) = above() else {
        return;
    };
    let sky = sun_only(Vec3::Y);
    for (name, mut renderer) in renderers(&scene) {
        renderer.stage.use_material(2, None);
        let (_, lit) = shadowed(&mut scene, &mut renderer, &sky, true, None);
        let (_, under) = shadowed(&mut scene, &mut renderer, &sky, true, Some(&mut above));
        assert!(lit > 300, "{name}: {lit}");
        assert!(under * 50 < lit, "{name}: {under} of {lit} still lit");
    }
}

/// A frame of `receiver` in the shadows of `shadow`, cast by `itself` and by
/// `occluder`, prepared only if the shadow map of `values` is not there
/// yet. Returns whether it was, the picture, and how many pixels are lit.
fn kept_frame(
    receiver: &mut Scene,
    itself: bool,
    occluder: Option<&mut Scene>,
    renderer: &mut Renderer,
    shadow: SunShadow,
    values: u64,
) -> (bool, Vec<[u8; 4]>, usize) {
    let view = receiver.auto(0.25, LodColors::Shaded);
    let shadow_size = (SHADOW_SIZE, SHADOW_SIZE);
    renderer.stage.clear();
    let seen = view.view_projection;
    let (device, queue) = (&receiver.device, &receiver.queue);
    renderer.look_from(device, queue, (SIZE, SIZE), seen, Some(shadow));
    let kept = renderer.keep_shadows(values);
    receiver.prepare_at(renderer, 0, "surface", (SIZE, SIZE), view);
    if !kept && itself {
        receiver.prepare_at(renderer, 1, "surface", shadow_size, shadow_view(&shadow));
    }
    if !kept && let Some(occluder) = occluder {
        occluder.prepare_at(renderer, 2, "surface", shadow_size, shadow_view(&shadow));
    }
    // Prepared without the shaders which are not there yet, drawn with all.
    renderer.stage.wait_for_pipelines();
    let pixels = picture(&receiver.device, &receiver.queue, |encoder, target| {
        renderer.render_all(encoder, target, None)
    });
    let lit = pixels
        .iter()
        .filter(|pixel| **pixel != BACKGROUND && pixel[1] > 60)
        .count();
    (kept, pixels, lit)
}

/// A stage which draws `receiver` white, lit by `sky`, with views 1 and 2 in
/// the shadow map.
fn casting_renderer(receiver: &mut Scene, renderer: &mut Renderer, sky: &Sky) {
    renderer.use_environment(Environment::new(&receiver.device, &receiver.queue, sky));
    // Made later, images would have the map drawn anew themselves.
    renderer.stage.images(&receiver.device, &receiver.queue);
    receiver.material_lit(renderer, "white", Faces::Front, Lighting::Lit);
    renderer.stage.shadow_view(1, true);
    renderer.stage.shadow_view(2, true);
}

/// The shadow map stays while its values do, wherever the camera goes: with
/// none of its views prepared, the shadows are where they would be drawn.
/// It is not kept from a frame which lacked the shader of the material.
#[test]
fn a_shadow_map_is_kept_while_its_values_stay() {
    let (Some(mut scene), Some(mut above)) = (scene(true), above()) else {
        return;
    };
    let sky = sun_only(Vec3::Y);
    let shadow = SunShadow::around(&sky, Vec3::new(0.0, 0.5, 0.0), 4.0);
    let camera = scene.camera;
    for (name, mut renderer) in renderers(&scene) {
        scene.camera = camera;
        casting_renderer(&mut scene, &mut renderer, &sky);
        let mut frame = |scene: &mut Scene, renderer: &mut Renderer| {
            kept_frame(scene, true, Some(&mut above), renderer, shadow, 1)
        };
        frame(&mut scene, &mut renderer);
        let (kept, ..) = frame(&mut scene, &mut renderer);
        assert!(!kept, "{name}: kept without all shaders");
        for turn in 0..3 {
            scene.camera.yaw_pitch_delta(0.3 * turn as f32, 0.0);
            let (kept, with, _) = frame(&mut scene, &mut renderer);
            assert!(kept, "{name}: turn {turn}");
            // The same drawn anew, by a stage which has kept nothing.
            let (mut fresh, mut anew) = (shared_renderer(&scene.device), Vec::new());
            if !renderer.stage.uses_mesh_shaders() {
                fresh = without_mesh_shaders(fresh);
            }
            casting_renderer(&mut scene, &mut fresh, &sky);
            for _ in 0..2 {
                let (kept, pixels, _) = frame(&mut scene, &mut fresh);
                assert!(!kept);
                anew = pixels;
            }
            let off = different(&with, &anew);
            assert!(off < 10, "{name}: turn {turn}: {off} pixels differ");
            // Without the tube above it looks different, so it is seen.
            let (_, alone, _) = kept_frame(&mut scene, true, None, &mut fresh, shadow, 2);
            assert!(different(&with, &alone) > 100, "{name}: turn {turn}");
        }
    }
    scene.camera = camera;
}

/// What is in the way of the sun but has no shader yet is missing in the
/// shadow map, which is not kept then: once the shader is there, so is the
/// shadow.
#[test]
fn a_shadow_map_which_lacks_a_shader_is_not_kept() {
    // Square, so of another type than the round one below.
    let (Some(mut scene), Some(mut above)) = (scene(true), above_of(false)) else {
        return;
    };
    let sky = sun_only(Vec3::Y);
    let shadow = SunShadow::around(&sky, Vec3::new(0.0, 0.5, 0.0), 4.0);
    // Shares no pipelines, which other tests may have made already.
    let mut renderer = without_mesh_shaders(Renderer::new(&scene.device, FORMAT));
    casting_renderer(&mut scene, &mut renderer, &sky);
    let mut lit = 0;
    let settled = (0..4).any(|_| {
        let (kept, _, now) = kept_frame(&mut scene, false, None, &mut renderer, shadow, 1);
        lit = now;
        kept
    });
    assert!(settled && lit > 300, "{lit}");

    let square = scene
        .registry
        .drawable(&<SweptPatch as oneiroi_core::types::DataType>::INFO)
        .unwrap();
    renderer
        .stage
        .compile_in_background(&scene.device, [square]);
    let mut frame = || {
        kept_frame(
            &mut scene,
            false,
            Some(&mut above),
            &mut renderer,
            shadow,
            2,
        )
    };
    frame();
    assert!(!frame().0, "kept without the shader");
    let under = (0..4).find_map(|_| {
        let (kept, _, lit) = frame();
        kept.then_some(lit)
    });
    let under = under.expect("it is kept at last");
    assert!(under * 50 < lit, "{under} of {lit} still lit");
}

/// The shadow map is drawn anew when anything in it changes: its values, the
/// sun, the environment it belongs to, or an image a mask may read.
#[test]
fn a_shadow_map_is_drawn_anew_when_something_in_it_changes() {
    let (Some(mut scene), Some(mut above)) = (scene(true), above()) else {
        return;
    };
    let sky = sun_only(Vec3::Y);
    let shadow = SunShadow::around(&sky, Vec3::new(0.0, 0.5, 0.0), 4.0);
    for (name, mut renderer) in renderers(&scene) {
        casting_renderer(&mut scene, &mut renderer, &sky);
        // Frames until the map is kept; how many it was drawn in first, and
        // the pixels which are lit.
        let mut settle =
            |scene: &mut Scene, renderer: &mut Renderer, shadow, occluded: bool, values| {
                (0..4)
                    .find_map(|drawn| {
                        let above = occluded.then_some(&mut above);
                        let (kept, _, lit) =
                            kept_frame(scene, true, above, renderer, shadow, values);
                        kept.then_some((drawn, lit))
                    })
                    .expect("it is kept at last")
            };
        let (_, dark) = settle(&mut scene, &mut renderer, shadow, true, 1);
        let (drawn, lit) = settle(&mut scene, &mut renderer, shadow, false, 2);
        assert_eq!(drawn, 1, "{name}: other values");
        assert!(lit > 300 && dark * 50 < lit, "{name}: {dark} of {lit}");
        // There is one map: what it held before is gone.
        let (drawn, again) = settle(&mut scene, &mut renderer, shadow, true, 1);
        assert_eq!((drawn, again), (1, dark), "{name}: the first values");

        let wider = SunShadow::around(&sky, Vec3::new(0.0, 0.5, 0.0), 5.0);
        let (drawn, _) = settle(&mut scene, &mut renderer, wider, true, 1);
        assert_eq!(drawn, 1, "{name}: another view of the sun");

        renderer.use_environment(Environment::new(&scene.device, &scene.queue, &sky));
        let (drawn, again) = settle(&mut scene, &mut renderer, wider, true, 1);
        assert_eq!(drawn, 1, "{name}: another environment");
        assert!(again * 50 < lit, "{name}: {again} of {lit}");

        let images = renderer.stage.images(&scene.device, &scene.queue);
        images.add(&scene.device, &scene.queue, &Image::checker());
        let (drawn, _) = settle(&mut scene, &mut renderer, wider, true, 1);
        assert_eq!(drawn, 1, "{name}: another image");

        // A frame which does not ask for it leaves nothing to keep.
        let seen = scene.camera.view_projection(1.0);
        let (device, queue) = (&scene.device, &scene.queue);
        renderer.look_from(device, queue, (SIZE, SIZE), seen, Some(wider));
        picture(&scene.device, &scene.queue, |encoder, target| {
            renderer.render_all(encoder, target, None)
        });
        let (drawn, _) = settle(&mut scene, &mut renderer, wider, true, 1);
        assert_eq!(drawn, 1, "{name}: drawn without being kept");
    }
}

/// A mask casts the shadow of what it keeps: the same tube above as all
/// holes shadows nothing, and kept whole as much as without a material.
#[test]
fn a_mask_casts_no_shadow_where_it_has_holes() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    let Some(mut above) = above() else {
        return;
    };
    let sky = sun_only(Vec3::Y);
    let mask = MaterialSettings {
        alpha_mode: AlphaMode::Mask,
        ..Default::default()
    };
    for (name, mut renderer) in renderers(&scene) {
        let mut lit = Vec::new();
        for alpha in ["one", "nil"] {
            above.material_at(&mut renderer, 2, "white", alpha, mask);
            let (_, count) = shadowed(&mut scene, &mut renderer, &sky, false, Some(&mut above));
            lit.push(count);
        }
        let (_, unshadowed) = shadowed(&mut scene, &mut renderer, &sky, false, None);
        assert!(lit[0] * 50 < unshadowed, "{name}: {lit:?} of {unshadowed}");
        assert_eq!(lit[1], unshadowed, "{name}");
    }
}

/// The tonemapper shows what the table of Tony McMapface says. Light of
/// `k / (47 - k)` falls right onto texel `k` of the table.
#[test]
fn the_tonemapper_shows_what_its_table_says() {
    let Some((device, queue)) = device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut tonemapper = Tonemapper::new(&device, &queue, format);
    for k in [0u32, 6, 20, 40] {
        let light = k as f64 / (47 - k) as f64;
        let hdr = tonemapper.hdr(&device, (SIZE, SIZE));
        let pixels = picture_in(
            &device,
            &queue,
            format,
            wgpu::Color::BLACK,
            |encoder, target| {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &hdr,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: light,
                                g: light,
                                b: light,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    ..Default::default()
                });
                tonemapper.resolve(encoder, target, None);
            },
        );
        let expected = tonemapped_at_texel([k; 3]).map(|c| (c * 255.0).round() as u8);
        let off = pixels.iter().filter(|pixel| {
            pixel[..3]
                .iter()
                .zip(expected)
                .any(|(a, b)| a.abs_diff(b) > 1)
        });
        assert_eq!(off.count(), 0, "{k}: {:?} for {expected:?}", pixels[0]);
        assert!(k == 0 || expected[0] > 0, "{k}");
    }
}

/// The sky behind what is drawn is the light of the environment, from
/// where it comes: the cube map is laid out the way it is read.
#[test]
fn the_sky_is_drawn_where_its_light_comes_from() {
    let Some((device, queue)) = device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut tonemapper = Tonemapper::new(&device, &queue, format);
    let sky = Sky::uniform(Vec3::splat(10.0 / 37.0));
    let environment = Environment::new(&device, &queue, &sky);
    let mut camera = OrbitCamera::default();
    camera.frame(Vec3::ZERO, 7.0);
    tonemapper.hdr(&device, (SIZE, SIZE));
    tonemapper.prepare_sky(&device, &queue, &environment, camera.view_projection(1.0));
    let pixels = picture_in(
        &device,
        &queue,
        format,
        wgpu::Color::BLACK,
        |encoder, target| {
            tonemapper.draw_sky(encoder);
            tonemapper.resolve(encoder, target, None);
        },
    );
    let expected = tonemapped_at_texel([10; 3]).map(|c| (c * 255.0).round() as u8);
    let off = pixels.iter().filter(|pixel| {
        pixel[..3]
            .iter()
            .zip(expected)
            .any(|(a, b)| a.abs_diff(b) > 1)
    });
    assert_eq!(off.count(), 0, "{:?} for {expected:?}", pixels[0]);

    // Looking level, the sky is above and the ground below.
    let above = Sky {
        ground: Vec3::ZERO,
        ..Sky::uniform(Vec3::ONE)
    };
    let environment = Environment::new(&device, &queue, &above);
    tonemapper.prepare_sky(&device, &queue, &environment, camera.view_projection(1.0));
    let pixels = picture_in(
        &device,
        &queue,
        format,
        wgpu::Color::BLACK,
        |encoder, target| {
            tonemapper.draw_sky(encoder);
            tonemapper.resolve(encoder, target, None);
        },
    );
    let row = |y: u32| pixels[(y * SIZE) as usize..((y + 1) * SIZE) as usize].to_vec();
    assert!(row(0).iter().all(|pixel| pixel[1] > 100), "{:?}", row(0)[0]);
    assert!(
        row(SIZE - 1).iter().all(|pixel| pixel[1] < 3),
        "{:?}",
        row(SIZE - 1)[0]
    );
    // Straight up, all of it is sky, straight down all ground. The camera
    // pitches the other way round.
    for (pitch, sky) in [(1.5, true), (-1.5, false)] {
        let mut looking = camera;
        looking.yaw_pitch_delta(0.4, pitch);
        tonemapper.prepare_sky(&device, &queue, &environment, looking.view_projection(1.0));
        let pixels = picture_in(
            &device,
            &queue,
            format,
            wgpu::Color::BLACK,
            |encoder, target| {
                tonemapper.draw_sky(encoder);
                tonemapper.resolve(encoder, target, None);
            },
        );
        let bright = pixels.iter().filter(|pixel| pixel[1] > 100).count();
        assert_eq!(bright, if sky { pixels.len() } else { 0 }, "{pitch}");
    }

    // Every way it looks, the glow around the sun is where the sun is: in
    // the middle when the camera looks right at it.
    for sun in [
        Vec3::new(0.3, 0.5, -0.8),
        Vec3::new(-0.9, 0.2, 0.3),
        Vec3::new(0.1, 0.95, 0.2),
        Vec3::new(-0.4, 0.1, -0.9),
        // One on each face of the cube which can have the sun.
        Vec3::new(0.8, 0.3, 0.5),
        Vec3::new(-0.5, 0.35, 0.8),
    ] {
        let sun = sun.normalize();
        let glowing = Sky {
            sun_direction: sun,
            sun_color: Vec3::ONE,
            glow: 1.0,
            ..Sky::uniform(Vec3::ZERO)
        };
        let environment = Environment::new(&device, &queue, &glowing);
        // The camera is on the other side of what it looks at.
        let mut camera = OrbitCamera::default();
        camera.frame(Vec3::ZERO, 7.0);
        camera.yaw_pitch_delta((-sun.x).atan2(-sun.z), sun.y.asin());
        tonemapper.prepare_sky(&device, &queue, &environment, camera.view_projection(1.0));
        let pixels = picture_in(
            &device,
            &queue,
            format,
            wgpu::Color::BLACK,
            |encoder, target| {
                tonemapper.draw_sky(encoder);
                tonemapper.resolve(encoder, target, None);
            },
        );
        let at = |x: u32, y: u32| pixels[(y * SIZE + x) as usize][1];
        let middle = at(SIZE / 2, SIZE / 2);
        let corners = [
            at(0, 0),
            at(SIZE - 1, 0),
            at(0, SIZE - 1),
            at(SIZE - 1, SIZE - 1),
        ];
        assert!(
            corners.iter().all(|corner| *corner + 20 < middle),
            "{sun}: {middle} {corners:?}"
        );
    }
}

/// Turning the brightness of an image of light up gives what making it
/// that bright gives, for clones made before too, and a sun too bright for
/// half floats stays a sun instead of infinite light everywhere.
#[test]
fn an_image_of_light_is_made_brighter_without_making_it_again() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut image = Equirect {
        width: 128,
        height: 64,
        texels: vec![[0.2, 0.4, 0.6]; 128 * 64],
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut tonemapper = Tonemapper::new(&device, &queue, format);
    tonemapper.hdr(&device, (SIZE, SIZE));
    let mut camera = OrbitCamera::default();
    camera.frame(Vec3::ZERO, 7.0);
    let mut middle = |environment: &Environment| {
        tonemapper.prepare_sky(&device, &queue, environment, camera.view_projection(1.0));
        let pixels = picture_in(
            &device,
            &queue,
            format,
            wgpu::Color::BLACK,
            |encoder, target| {
                tonemapper.draw_sky(encoder);
                tonemapper.resolve(encoder, target, None);
            },
        );
        pixels[(SIZE / 2 * SIZE + SIZE / 2) as usize]
    };
    let exposed = 1.0 / Sky::default().exposure();
    let dim = Environment::from_equirect(&device, &queue, &image, 0.25 * exposed);
    let bright = Environment::from_equirect(&device, &queue, &image, exposed);
    let mut turned = dim.clone();
    turned.set_intensity(exposed);
    let (dim, turned) = (middle(&dim), middle(&turned));
    assert_eq!(turned, middle(&bright));
    assert!(turned[1] > dim[1] + 30, "{turned:?} {dim:?}");

    image.texels[20 * 128 + 40] = [1e6; 3];
    let sunny = Environment::from_equirect(&device, &queue, &image, exposed);
    let sh = read_back(&device, &queue, sunny.sh());
    assert!(sh.iter().all(|value| value.is_finite()), "{sh:?}");
}

/// An image of the light around, read from a `.hdr` file, lights like a
/// sky: light only from above leans the harmonics up and is half of the
/// light from everywhere, and a bright spot in it is where its sun is
/// taken to be and where the sky behind shows it.
#[test]
fn an_image_of_the_light_around_lights_like_a_sky() {
    let Some((device, queue)) = device() else {
        return;
    };
    let (width, height) = (128u32, 64u32);
    let image = |spot: Option<(u32, u32)>| {
        let mut file =
            format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n").into_bytes();
        for y in 0..height {
            for x in 0..width {
                let light = match spot {
                    // Brightest in its middle.
                    Some(spot) => match (x.abs_diff(spot.0), y.abs_diff(spot.1)) {
                        (0, 0) => [60.0; 3],
                        (0..=2, 0..=2) => [50.0; 3],
                        _ => [0.0; 3],
                    },
                    None => [if y < height / 2 { 1.0 } else { 0.0 }; 3],
                };
                file.extend(to_rgbe(light));
            }
        }
        read_hdr(&file).unwrap()
    };

    let above: Equirect = image(None);
    let environment = Environment::from_equirect(&device, &queue, &above, 1.0);
    let sh = read_back(&device, &queue, environment.sh());
    // Half of the constant of light 1 from everywhere, `√(4π) / 2`.
    let half = (4.0 * std::f32::consts::PI).sqrt() / 2.0;
    assert!((sh[0] - half).abs() < 0.02 * half, "{sh:?}");
    assert!(sh[4] > 0.5 && sh[12].abs() < 0.02, "{sh:?}");

    // A large image is read through its smaller mips where samples are
    // far apart: they keep all of its light.
    let everywhere = Equirect {
        width: 1024,
        height: 512,
        texels: vec![[1.0; 3]; 1024 * 512],
    };
    let sh = read_back(
        &device,
        &queue,
        Environment::from_equirect(&device, &queue, &everywhere, 1.0).sh(),
    );
    assert!((sh[0] - 2.0 * half).abs() < 0.01 * half, "{sh:?}");

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut tonemapper = Tonemapper::new(&device, &queue, format);
    tonemapper.hdr(&device, (SIZE, SIZE));
    for spot in [(20, 20), (90, 28), (60, 12)] {
        // As bright as it is stored, after the exposure.
        let intensity = 1.0 / Sky::default().exposure();
        let environment =
            Environment::from_equirect(&device, &queue, &image(Some(spot)), intensity);
        let sun = environment.sky().sun_direction;
        let mut camera = OrbitCamera::default();
        camera.frame(Vec3::ZERO, 7.0);
        camera.yaw_pitch_delta((-sun.x).atan2(-sun.z), sun.y.asin());
        tonemapper.prepare_sky(&device, &queue, &environment, camera.view_projection(1.0));
        let pixels = picture_in(
            &device,
            &queue,
            format,
            wgpu::Color::BLACK,
            |encoder, target| {
                tonemapper.draw_sky(encoder);
                tonemapper.resolve(encoder, target, None);
            },
        );
        let at = |x: u32, y: u32| pixels[(y * SIZE + x) as usize][1];
        let middle = at(SIZE / 2, SIZE / 2);
        let corners = [
            at(0, 0),
            at(SIZE - 1, 0),
            at(0, SIZE - 1),
            at(SIZE - 1, SIZE - 1),
        ];
        assert!(
            middle > 100 && corners.iter().all(|corner| *corner < 20),
            "{spot:?} {sun}: {middle} {corners:?}"
        );
    }
}

/// Pieces which face away are kept for a material seen from both sides,
/// and only for that.
#[test]
fn a_material_seen_from_both_sides_turns_nothing_away() {
    let Some(mut scene) = scene(true) else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let (drawn, away) = counted_with(&mut scene, &mut renderer, 4096.0, LodColors::Shaded);
        assert!(away > 0, "{name}");
        for (faces, expected) in [(Faces::Front, (drawn, away)), (Faces::Both, (32, 0))] {
            scene.material(&mut renderer, "red", faces);
            let counted = counted_with(&mut scene, &mut renderer, 4096.0, LodColors::Shaded);
            assert_eq!(counted, expected, "{name} {faces:?}");
        }
    }
}

/// From inside a sphere all there is to see is its back, which is only
/// drawn for a material seen from both sides, or to show which way
/// surfaces face. As coarse as it gets it is a single piece, which is too
/// bent to be left out as a whole.
#[test]
fn the_back_of_a_sphere_is_not_drawn() {
    let Some(mut scene) = primitive_scene(&oneiroi_nodes::primitive::dim3::SPHERE) else {
        return;
    };
    scene.camera.frame(Vec3::ZERO, 0.1);
    let all = (SIZE * SIZE) as usize;
    for (name, mut renderer) in renderers(&scene) {
        let shaded = scene.auto(4096.0, LodColors::Shaded);
        let (drawn, _) = counted_with(&mut scene, &mut renderer, 4096.0, LodColors::Shaded);
        assert!(drawn > 0, "{name}: nothing was left to cull");
        assert_eq!(covered(&scene.drawn(&mut renderer, shaded)), 0, "{name}");
        let facing = scene.auto(4096.0, LodColors::Facing);
        assert_eq!(covered(&scene.drawn(&mut renderer, facing)), all, "{name}");
        for (faces, expected) in [(Faces::Front, 0), (Faces::Both, all)] {
            scene.material(&mut renderer, "red", faces);
            scene.drawn(&mut renderer, shaded);
            renderer.stage.wait_for_pipelines();
            let drawn = covered(&scene.drawn(&mut renderer, shaded));
            assert_eq!(drawn, expected, "{name} {faces:?}");
        }
        assert!(
            renderer.stage.errors().is_empty(),
            "{name}: {:?}",
            renderer.stage.errors()
        );
    }
}

/// Shaders compiled ahead of time on another thread are the ones a stage
/// would build itself, and while they compile a frame still goes through.
#[test]
fn shaders_compiled_in_the_background_draw_alike() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut built) in renderers(&scene) {
        // Its own pipelines, so that it compiles them in the background.
        let mut early = Renderer::new(&scene.device, FORMAT);
        if !built.stage.uses_mesh_shaders() {
            early = without_mesh_shaders(early);
        }
        early
            .stage
            .compile_in_background(&scene.device, scene.registry.drawables());
        let view = scene.auto(0.25, LodColors::Shaded);
        // Drawn with fixed steps or not at all yet, depending on how far
        // the other thread got. Neither waits for it.
        scene.instances(&mut early, view, 0.0);
        early.stage.wait_for_pipelines();
        assert!(!early.stage.compiling(), "{name}");
        assert!(
            early.stage.errors().is_empty(),
            "{name}: {:?}",
            early.stage.errors()
        );

        let (instances, copies) = (
            scene.instances(&mut early, view, 0.0),
            scene.output(&mut early, "copies", view),
        );
        assert!(covered(&copies) > 300, "{name}");
        assert_eq!(
            instances,
            scene.instances(&mut built, view, 0.0),
            "{name}: instances"
        );
        assert_eq!(
            copies,
            scene.output(&mut built, "copies", view),
            "{name}: copies"
        );
    }
}

/// The node alone with its defaults, as a surface and as its mesh.
fn primitive_scene(node: &'static oneiroi_core::node::NodeDef) -> Option<Scene> {
    primitive_scene_of(node, &[])
}

/// A scene of `node` with its defaults, but for the inputs named in `sizes`.
fn primitive_scene_of(
    node: &'static oneiroi_core::node::NodeDef,
    sizes: &[(&str, f32)],
) -> Option<Scene> {
    let (device, queue) = device()?;
    let registry = registry();
    let mut b = ProgramBuilder::new(node.id);
    let inputs: Vec<_> = node
        .inputs
        .iter()
        .map(
            |port| match sizes.iter().find(|(name, _)| *name == port.name) {
                Some((_, size)) => b.constant(&[*size]),
                None => b.constant_words(port.ty, port.default.words()),
            },
        )
        .collect();
    let surface = b.node(node, &inputs).unwrap()[0];
    let tolerance = b.constant::<f32>(&[TOLERANCE]);
    let mesh = surface::mesh(&mut b, &registry, surface, tolerance).unwrap();
    b.output("surface", surface);
    for (name, slot) in mesh {
        b.output(name, slot);
    }
    material_constants(&mut b);
    let mut engine = Engine::new(GpuExecutor::new(device.clone(), queue.clone()));
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);

    let mut camera = OrbitCamera::default();
    camera.yaw_pitch_delta(0.5, -0.4);
    camera.frame(Vec3::new(0.0, 0.3, 0.0), 3.0);
    Some(Scene {
        device,
        queue,
        engine,
        registry,
        instance,
        camera,
    })
}

#[test]
fn primitives_drawn_as_fine_as_they_appear_look_like_their_mesh() {
    use oneiroi_nodes::primitive::dim3::{CONE, CYLINDER, DISK, PLANE, SPHERE, TORUS};
    for node in [&SPHERE, &TORUS, &CYLINDER, &CONE, &DISK, &PLANE] {
        let Some(mut scene) = primitive_scene(node) else {
            return;
        };
        let meshed = scene.meshed();
        let lit = covered(&meshed);
        assert!(lit > 500, "{}: {lit}", node.id);
        for (method, mut renderer) in renderers(&scene) {
            let drawn = scene.drawn(&mut renderer, scene.auto(0.25, LodColors::Shaded));
            assert!(
                renderer.stage.errors().is_empty(),
                "{:?}",
                renderer.stage.errors()
            );
            // A single patch has to get as fine inside as it is on screen:
            // a sphere whose edges are its poles is not a sliver.
            let off = different(&drawn, &meshed);
            eprintln!("{} {method}: {off} of {lit} pixels differ", node.id);
            assert!(
                off * 30 < lit,
                "{} {method}: {off} of {lit} pixels differ",
                node.id
            );
        }
    }
}

/// Meters reach every pixel: on a plane 3 wide and 2 deep, stripes half a
/// meter apart in meters are the ones in its surface UV stretched to its
/// size, and not the ones of its surface UV, which a surface without
/// meters would give.
#[test]
fn a_plane_is_as_many_meters_as_it_is_large() {
    use oneiroi_nodes::primitive::dim3::PLANE;
    let Some(mut scene) = primitive_scene_of(&PLANE, &[("width", 3.0), ("depth", 2.0)]) else {
        return;
    };
    const STRIPES: &str = "
fn stripes(at: vec3<f32>) -> vec3<f32> {
    return fract(at * 2.0);
}
fn stretched(uv: vec3<f32>) -> vec3<f32> {
    return stripes(vec3<f32>(uv.y * 3.0, uv.x * 2.0, 0.0));
}
fn swapped(uv: vec3<f32>) -> vec3<f32> {
    return stripes(vec3<f32>(uv.y, uv.x, 0.0));
}";
    let painted = |name: &'static str, input| {
        vec![
            Expr::Input(input),
            Expr::Call {
                name,
                library: &[STRIPES],
                args: [0].into(),
                fineness: Fineness::unknown,
                cost: cheap,
            },
        ]
    };
    for (method, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let mut picture = |renderer: &mut Renderer, exprs| {
            scene.colored_by(renderer, exprs, &[], 1, &[]);
            scene.drawn(renderer, view);
            renderer.stage.wait_for_pipelines();
            let picture = scene.drawn(renderer, view);
            assert!(
                renderer.stage.errors().is_empty(),
                "{method}: {:?}",
                renderer.stage.errors()
            );
            picture
        };
        let meters = picture(&mut renderer, painted("stripes", ShadedInput::UvMeters));
        let stretched = picture(&mut renderer, painted("stretched", ShadedInput::SurfaceUv));
        let swapped = picture(&mut renderer, painted("swapped", ShadedInput::SurfaceUv));
        let lit = covered(&meters);
        assert!(lit > 500, "{method}: {lit}");
        // Where a stripe wraps, neighbouring pixels may land either side.
        let off = different(&meters, &stretched);
        assert!(off * 20 < lit, "{method}: {off} of {lit} pixels differ");
        let off = different(&meters, &swapped);
        assert!(off * 3 > lit, "{method}: only {off} of {lit} pixels differ");
    }
}

/// A material of its surface UV baked looks like it does live, an image
/// it reads included, on both ways images are bound; one with no room in
/// the budget is not baked, and one which reads more of the pixel never.
#[test]
fn a_baked_material_looks_like_it_does_live() {
    use oneiroi_nodes::primitive::dim3::PLANE;
    let Some(mut scene) = primitive_scene_of(&PLANE, &[("width", 3.0), ("depth", 2.0)]) else {
        return;
    };
    const SMOOTH: &str = "
fn smooth_colour(uv: vec3<f32>, image: vec4<f32>) -> vec3<f32> {
    return vec3<f32>(uv.x, 0.5 + 0.5 * sin(uv.y * 6.0), 0.25) * 0.6 + image.rgb * 0.4;
}";
    let exprs = |input| {
        vec![
            Expr::Input(input),
            Expr::Texture {
                texture: TextureDecl {
                    path: "halves.png".into(),
                    color: ColorSpace::Linear,
                },
                sampler: sampler(TextureWrap::Clamp, TextureFilter::Linear),
                uv: 0,
            },
            Expr::Call {
                name: "smooth_colour",
                library: &[SMOOTH],
                args: [0, 1].into(),
                fineness: Fineness::unknown,
                cost: cheap,
            },
        ]
    };
    let (device, queue) = (scene.device.clone(), scene.queue.clone());
    for access in [Access::Bindless, Access::Slots] {
        if access == Access::Bindless && image_access(&device) != Access::Bindless {
            continue;
        }
        for (method, mut renderer) in renderers(&scene) {
            renderer
                .stage
                .use_images(Images::with_access(&device, &queue, access));
            let images = renderer.stage.images(&device, &queue);
            let image = images.add(
                &device,
                &queue,
                &halves([200, 40, 40, 255], [40, 40, 200, 255]),
            );
            let view = scene.auto(0.25, LodColors::Shaded);
            let picture = |scene: &mut Scene, renderer: &mut Renderer| {
                scene.drawn(renderer, view);
                renderer.stage.wait_for_pipelines();
                let picture = scene.drawn(renderer, view);
                assert!(
                    renderer.stage.errors().is_empty(),
                    "{method}: {:?}",
                    renderer.stage.errors()
                );
                picture
            };
            scene.colored_by(
                &mut renderer,
                exprs(ShadedInput::SurfaceUv),
                &[],
                2,
                &[image],
            );
            let live = picture(&mut scene, &mut renderer);
            // Made up front, like the editor does: with its images.
            let settings = MaterialSettings {
                lighting: Lighting::Unlit,
                ..Default::default()
            };
            let shared = baked_material(&settings, BakeDomain::SurfaceUv);
            let drawables: Vec<_> = scene.registry.drawables().copied().collect();
            renderer.stage.compile_materials_in_background(
                &device,
                &drawables,
                &[SharedMaterial::new(&shared, settings)],
            );
            let mut baker = Baker::new(&device);
            assert!(scene.baked_by(
                &mut renderer,
                &mut baker,
                exprs(ShadedInput::SurfaceUv),
                &[],
                2,
                &[image],
            ));
            let baked = picture(&mut scene, &mut renderer);
            let lit = covered(&live);
            assert!(lit > 500, "{method}: {lit}");
            let off = different(&live, &baked);
            assert!(
                off * 100 < lit,
                "{access:?} {method}: {off} of {lit} pixels differ"
            );
            // Something to tell apart: the image is on both.
            scene.colored_by(
                &mut renderer,
                exprs(ShadedInput::SurfaceUv),
                &[],
                0,
                &[image],
            );
            let uv = picture(&mut scene, &mut renderer);
            assert!(different(&uv, &baked) * 2 > lit, "{method}");

            let mut tight = oneiroi_wgpu::bake::Baker::with_budget(&device, 1 << 20);
            assert!(!scene.baked_by(
                &mut renderer,
                &mut tight,
                exprs(ShadedInput::SurfaceUv),
                &[],
                2,
                &[image],
            ));
            assert!(!scene.baked_by(
                &mut renderer,
                &mut baker,
                exprs(ShadedInput::WorldPosition),
                &[],
                2,
                &[image],
            ));
        }
    }
}

/// A bake the graph asks for has room however full the budget is, and
/// takes none of it; automatic bakes share what there is.
#[test]
fn a_bake_the_graph_asks_for_has_room_outside_the_budget() {
    use oneiroi_nodes::primitive::dim3::PLANE;
    let Some(scene) = primitive_scene_of(&PLANE, &[]) else {
        return;
    };
    let (device, queue) = (scene.device.clone(), scene.queue.clone());
    let Some((_, mut renderer)) = renderers(&scene).into_iter().next() else {
        return;
    };
    let images = renderer.stage.images(&device, &queue);
    let plan = |size: u32, forced: bool| BakePlan {
        sizes: [size, 1, 1],
        cost: PixelWork::instructions(10_000),
        domain: BakeDomain::SurfaceUv,
        period: 1.0,
        forced,
    };
    let small = plan(64, false);
    let mut baker = Baker::with_budget(&device, small.bytes());
    let large = plan(4096, false);
    let wanted = [(1, large), (2, plan(4096, true)), (3, small)];
    assert_eq!(baker.admit(images, &wanted), [false, true, true]);
    assert_eq!(baker.used(), small.bytes());
    // Without the forced one, the automatic ones are as before.
    assert_eq!(
        baker.admit(images, &[(1, large), (3, small)]),
        [false, true]
    );
    assert_eq!(baker.used(), small.bytes());
}

/// Twice the UV in meters, whole steps of it: an image which repeats
/// read there repeats every half meter.
fn doubled(args: &[Fineness]) -> Fineness {
    Fineness {
        rate: 2.0 * args[0].rate,
        step: 2.0 * args[0].step,
        ..args[0]
    }
}

/// As fine as what it reads, and repeating with it.
fn as_it_reads(args: &[Fineness]) -> Fineness {
    args[0]
}

/// A material of an image which repeats, read at the UV in meters, is
/// baked as one tile of its repeat and drawn repeating, and looks like it
/// does live; without the repeat it is not baked.
#[test]
fn a_baked_tile_looks_like_it_does_live() {
    use oneiroi_nodes::primitive::dim3::PLANE;
    let Some(mut scene) = primitive_scene_of(&PLANE, &[("width", 3.0), ("depth", 2.0)]) else {
        return;
    };
    const TILE: &str = "
fn tile_double(meters: vec3<f32>) -> vec3<f32> {
    return meters * 2.0;
}
fn tile_tint(image: vec4<f32>) -> vec3<f32> {
    return image.rgb * vec3<f32>(0.9, 0.7, 1.0) + vec3<f32>(0.05);
}";
    let exprs = |wrap| {
        vec![
            Expr::Input(ShadedInput::UvMeters),
            Expr::Call {
                name: "tile_double",
                library: &[TILE],
                args: [0].into(),
                fineness: doubled,
                cost: cheap,
            },
            Expr::Texture {
                texture: TextureDecl {
                    path: "halves.png".into(),
                    color: ColorSpace::Linear,
                },
                sampler: sampler(wrap, TextureFilter::Linear),
                uv: 1,
            },
            Expr::Call {
                name: "tile_tint",
                library: &[TILE],
                args: [2].into(),
                fineness: as_it_reads,
                cost: cheap,
            },
        ]
    };
    let (device, queue) = (scene.device.clone(), scene.queue.clone());
    let mut planned = exprs(TextureWrap::Repeat);
    planned.push(Expr::Constant(ConstantKind::F32));
    let plan = bake_plan(&planned, &[3, 4, 4, 4, 4, 4, 4, 4], |_| None);
    let plan = plan.expect("an image which repeats is baked");
    assert_eq!((plan.domain, plan.period), (BakeDomain::Meters, 0.5));
    for (method, mut renderer) in renderers(&scene) {
        let images = renderer.stage.images(&device, &queue);
        let image = images.add(
            &device,
            &queue,
            &halves([200, 40, 40, 255], [40, 40, 200, 255]),
        );
        let view = scene.auto(0.25, LodColors::Shaded);
        let picture = |scene: &mut Scene, renderer: &mut Renderer| {
            scene.drawn(renderer, view);
            renderer.stage.wait_for_pipelines();
            let picture = scene.drawn(renderer, view);
            assert!(
                renderer.stage.errors().is_empty(),
                "{method}: {:?}",
                renderer.stage.errors()
            );
            picture
        };
        scene.colored_by(&mut renderer, exprs(TextureWrap::Repeat), &[], 3, &[image]);
        let live = picture(&mut scene, &mut renderer);
        // Made up front, like the editor does: with its period and images.
        let settings = MaterialSettings {
            lighting: Lighting::Unlit,
            ..Default::default()
        };
        let drawables: Vec<_> = scene.registry.drawables().copied().collect();
        renderer.stage.compile_materials_in_background(
            &device,
            &drawables,
            &[SharedMaterial::new(
                &baked_material(&settings, BakeDomain::Meters),
                settings,
            )],
        );
        let mut baker = Baker::new(&device);
        assert!(scene.baked_by(
            &mut renderer,
            &mut baker,
            exprs(TextureWrap::Repeat),
            &[],
            3,
            &[image],
        ));
        let baked = picture(&mut scene, &mut renderer);
        let lit = covered(&live);
        assert!(lit > 500, "{method}: {lit}");
        let off = different(&live, &baked);
        // Far away the bake is smoother than the image of two texels read
        // live: its mips are of the whole pattern, so a few far pixels
        // differ.
        assert!(off * 20 < lit, "{method}: {off} of {lit} pixels differ");
        // Something to tell apart: the tile stretched over the whole
        // plane once is another picture.
        scene.colored_by(&mut renderer, exprs(TextureWrap::Clamp), &[], 3, &[image]);
        let once = picture(&mut scene, &mut renderer);
        assert!(different(&once, &baked) * 4 > lit, "{method}");
        assert!(!scene.baked_by(
            &mut renderer,
            &mut baker,
            exprs(TextureWrap::Clamp),
            &[],
            3,
            &[image],
        ));
    }
}

#[test]
fn primitives_close_up_are_cut_into_as_many_pieces_as_they_need() {
    use oneiroi_nodes::primitive::dim3::{CYLINDER, SPHERE};
    // The sphere from just outside, filling the picture, and the top of
    // the cylinder where it meets the side.
    let cases = [(&SPHERE, 1, Vec3::ZERO, 1.3), (&CYLINDER, 3, Vec3::Y, 0.6)];
    for (node, patches, target, distance) in cases {
        let Some(mut scene) = primitive_scene(node) else {
            return;
        };
        scene.camera.frame(target, distance);
        let meshed = scene.meshed();
        assert_eq!(
            open_in_the_middle(&meshed),
            0,
            "{}: covers the middle",
            node.id
        );
        for (method, mut renderer) in renderers(&scene) {
            // More triangles than all its patches can have whole, at the
            // finest the view asks for: they were cut.
            let level = scene.auto(0.02, LodColors::Shaded).auto.unwrap().max_level;
            let whole = (patches * 2) << (2 * level);
            let cut = counted(&mut scene, &mut renderer, 0.02);
            assert!(
                cut > whole,
                "{} {method}: {cut} of at most {whole} whole",
                node.id
            );

            // Without a gap between the pieces, nor between the cap and
            // the side which are cut alike.
            for error in [0.02, 0.1, 0.5, 2.0] {
                let drawn = scene.drawn(&mut renderer, scene.auto(error, LodColors::Detail));
                assert_eq!(holes(&drawn, &meshed), 0, "{} {method} {error}", node.id);
            }
            assert!(
                renderer.stage.errors().is_empty(),
                "{:?}",
                renderer.stage.errors()
            );
        }
    }
}

/// Lit pixels outside the screen rectangle of the CPU mesh's bounds,
/// grown by `margin` pixels.
fn outside_bounds(scene: &mut Scene, drawn: &[[u8; 4]], margin: f32) -> usize {
    let positions = scene
        .engine
        .fetch::<Vec3>(&scene.instance, "positions")
        .unwrap()
        .to_vec();
    let (min, max) = positions.iter().fold(
        (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
        |(a, b), p| (a.min(*p), b.max(*p)),
    );
    let (min, max) = (min - TOLERANCE, max + TOLERANCE);
    let view_projection = scene.view(0, 0).view_projection;
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for i in 0..8 {
        let corner = Vec3::select(
            glam::BVec3::new(i & 1 != 0, i & 2 != 0, i & 4 != 0),
            max,
            min,
        );
        let clip = view_projection * corner.extend(1.0);
        assert!(clip.w > 0.0);
        let ndc = clip.truncate().truncate() / clip.w;
        let pixel = Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * SIZE as f32;
        (lo, hi) = (lo.min(pixel), hi.max(pixel));
    }
    let (lo, hi) = (lo - margin, hi + margin);
    let size = SIZE as usize;
    (0..size * size)
        .filter(|&i| {
            let (x, y) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
            drawn[i] != BACKGROUND && (x < lo.x || x > hi.x || y < lo.y || y > hi.y)
        })
        .count()
}

/// Every patch stays inside the bounds of the surface, at every detail:
/// a vertex which is not where it belongs shows up as a spike outside.
#[test]
fn nothing_is_drawn_outside_the_bounds_of_the_surface() {
    for circle in [true, false] {
        let Some(mut scene) = scene(circle) else {
            return;
        };
        for (name, mut renderer) in renderers(&scene) {
            for error in [0.1, 0.25, 2.0, 20.0] {
                let drawn = scene.drawn(&mut renderer, scene.auto(error, LodColors::Shaded));
                assert!(covered(&drawn) > 300, "{name} at {error}");
                let outside = outside_bounds(&mut scene, &drawn, 1.0);
                assert_eq!(outside, 0, "{name} at {error}: lit outside the bounds");
            }
        }
    }
}

/// An image of two colours, the left one and the right one.
fn halves(left: [u8; 4], right: [u8; 4]) -> Image {
    Image {
        width: 2,
        height: 1,
        pixels: [left, right].concat(),
        color: ColorSpace::Linear,
    }
}

/// A material reads its image where it says, both from the array of all
/// images and from a binding of its own, and shows a new version of the
/// image as soon as it replaces the old one.
#[test]
fn a_material_reads_its_images() {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let Some(mut scene) = scene(true) else {
        return;
    };
    let mut ways = vec![Access::Slots];
    match image_access(&scene.device) {
        Access::Bindless => ways.push(Access::Bindless),
        Access::Slots => common::unchecked_without(
            common::Feature::BindingArrays,
            "no binding arrays of textures, only images bound with every draw were checked",
        ),
    }
    for access in ways {
        // The way is decided before any material is asked for.
        for (name, mut renderer) in renderers(&scene) {
            let view = scene.auto(0.25, LodColors::Shaded);
            let (device, queue) = (scene.device.clone(), scene.queue.clone());
            let mut images = Images::with_access(&device, &queue, access);
            // Another image first, so that reading the wrong one shows.
            images.add(
                &device,
                &queue,
                &halves([255, 255, 0, 255], [255, 255, 0, 255]),
            );
            let id = images.add(&device, &queue, &halves(red, green));
            renderer.stage.use_images(images);
            let draw = |renderer: &mut Renderer, scene: &mut Scene| {
                scene.drawn(renderer, view);
                renderer.stage.wait_for_pipelines();
                let pixels = scene.drawn(renderer, view);
                assert!(
                    renderer.stage.errors().is_empty(),
                    "{name}: {:?}",
                    renderer.stage.errors()
                );
                pixels
            };
            scene.textured(&mut renderer, &[id]);
            let pixels = draw(&mut renderer, &mut scene);
            scene.shown(&mut renderer, ShadedInput::SurfaceUv);
            let uv = draw(&mut renderer, &mut scene);

            let of = |pixels: &[[u8; 4]], color| pixels.iter().filter(|p| **p == color).count();
            let (reds, greens) = (of(&pixels, red), of(&pixels, green));
            assert!(
                reds > 150 && greens > 150,
                "{name} {access:?}: {reds} red, {greens} green"
            );
            assert_eq!(reds + greens, covered(&pixels), "{name} {access:?}");
            // Red where u is below a half, green where above.
            let misplaced = pixels
                .iter()
                .zip(&uv)
                .filter(|(pixel, uv)| {
                    (**pixel == red && uv[0] > 200) || (**pixel == green && uv[0] < 100)
                })
                .count();
            assert!(misplaced < 10, "{name} {access:?}: {misplaced}");

            // Saved again with the colours the other way around.
            renderer.stage.images(&device, &queue).replace(
                &device,
                &queue,
                id,
                &halves(green, red),
            );
            scene.textured(&mut renderer, &[id]);
            let swapped = draw(&mut renderer, &mut scene);
            let turned = pixels
                .iter()
                .zip(&swapped)
                .filter(|(before, after)| {
                    (**before == red && **after == green) || (**before == green && **after == red)
                })
                .count();
            assert_eq!(turned, reds + greens, "{name} {access:?}");
        }
    }
}

/// The normal of the shape as its material was set turns with the shape:
/// it is the normal in the world where nothing turned the shape, and
/// another one where instances turned it.
#[test]
fn the_rest_normal_turns_with_the_shape() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let mut pictures = |input| {
            scene.shown(&mut renderer, input);
            scene.instances(&mut renderer, view, 0.0);
            scene.output(&mut renderer, "copies", view);
            renderer.stage.wait_for_pipelines();
            let pictures = [
                scene.instances(&mut renderer, view, 0.0),
                scene.output(&mut renderer, "copies", view),
            ];
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            pictures
        };
        let [instances, copies] = pictures(ShadedInput::Normal);
        let [rest_instances, rest_copies] = pictures(ShadedInput::RestNormal);
        assert!(covered(&copies) > 300, "{name}");
        assert_eq!(different(&copies, &rest_copies), 0, "{name}");
        assert!(
            different(&instances, &rest_instances) > covered(&instances) / 4,
            "{name}"
        );
    }
}

/// Copies with a material draw with it on a device of no more than the
/// limits the editor asks for, where a stage has 8 storage buffers.
#[test]
fn instances_with_a_material_fit_the_limits_of_the_editor() {
    let Some(mut scene) = editor_device().and_then(instances_scene_on) else {
        common::unchecked("no device of the default limits");
        return;
    };
    // The limits are checked by wgpu when a layout is made, the same on
    // every backend. WARP compiles every pipeline of this second device
    // anew, for minutes: the job of DX12 leaves it to the others.
    if scene.device.adapter_info().backend == wgpu::Backend::Dx12 {
        eprintln!("limits of the editor are checked on the other backends");
        return;
    }
    // Pipelines of its own: those shared by the other tests are of another
    // device.
    let mut renderers = vec![(
        "vertex pulling",
        without_mesh_shaders(Renderer::new(&scene.device, FORMAT)),
    )];
    let renderer = Renderer::new(&scene.device, FORMAT);
    if renderer.stage.uses_mesh_shaders() {
        renderers.push(("mesh shaders", renderer));
    }
    for (name, mut renderer) in renderers {
        let view = scene.auto(0.25, LodColors::Shaded);
        scene.shown(&mut renderer, ShadedInput::Normal);
        scene.instances(&mut renderer, view, 0.0);
        renderer.stage.wait_for_pipelines();
        let picture = scene.instances(&mut renderer, view, 0.0);
        assert!(
            renderer.stage.errors().is_empty(),
            "{name}: {:?}",
            renderer.stage.errors()
        );
        assert!(covered(&picture) > 300, "{name}");
    }
}

/// A triplanar texture blends three reads of its image to one: an image of
/// one colour is that colour everywhere. In the space of the shape copies
/// of it look alike, and only the copies made from instances are turned.
#[test]
fn a_triplanar_texture_is_laid_on_from_three_sides() {
    let Some(mut scene) = instances_scene() else {
        return;
    };
    let (device, queue) = (scene.device.clone(), scene.queue.clone());
    for (name, mut renderer) in renderers(&scene) {
        let view = scene.auto(0.25, LodColors::Shaded);
        let images = renderer.stage.images(&device, &queue);
        let even = images.add(
            &device,
            &queue,
            &halves([96, 160, 32, 255], [96, 160, 32, 255]),
        );
        let halved = images.add(&device, &queue, &halves([255, 0, 0, 255], [0, 255, 0, 255]));
        let drawn = |scene: &mut Scene, renderer: &mut Renderer, image, space| {
            scene.triplanar(renderer, &[image], space);
            scene.instances(renderer, view, 0.0);
            scene.output(renderer, "copies", view);
            renderer.stage.wait_for_pipelines();
            let pictures = [
                scene.instances(renderer, view, 0.0),
                scene.output(renderer, "copies", view),
            ];
            assert!(
                renderer.stage.errors().is_empty(),
                "{name}: {:?}",
                renderer.stage.errors()
            );
            pictures
        };
        // The colour of the image read once, at the surface UV.
        scene.textured(&mut renderer, &[even]);
        scene.instances(&mut renderer, view, 0.0);
        renderer.stage.wait_for_pipelines();
        let once = scene.instances(&mut renderer, view, 0.0);
        let colour = *once.iter().find(|pixel| **pixel != BACKGROUND).unwrap();
        assert_eq!(
            once.iter().filter(|pixel| **pixel == colour).count(),
            covered(&once),
            "{name}"
        );
        for space in [0, 1] {
            for picture in drawn(&mut scene, &mut renderer, even, space) {
                assert!(covered(&picture) > 300, "{name}");
                let off = picture
                    .iter()
                    .filter(|pixel| **pixel != BACKGROUND && **pixel != colour)
                    .count();
                assert_eq!(off, 0, "{name}: space {space}");
            }
        }

        let [world_copies, world_realized] = drawn(&mut scene, &mut renderer, halved, 0);
        let [rest_copies, rest_realized] = drawn(&mut scene, &mut renderer, halved, 1);
        assert_eq!(different(&world_realized, &rest_realized), 0, "{name}");
        assert!(different(&world_copies, &rest_copies) > 100, "{name}");
    }
}
