//! Instances too small for more than one step are drawn without looking at
//! their patches. That has to give the same picture and the same triangles
//! as looking at all of them.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

mod common;

use glam::{Mat3, Mat4, Quat, Vec3};
use oneiroi_core::{
    material::{Faces, Lighting, MaterialSettings},
    node::{Drawable, NodeRegistry},
    shader::LodColors,
    store::Handle,
    types::{InstanceRow, Similarity},
};
use oneiroi_nodes::{
    instance::{Placeable, Placement, Shape},
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Plane, Sphere, Torus},
};
use oneiroi_wgpu::{AutoDetail, DrawStage, DrawView, Instanced, ViewMaterial};
use wgpu::util::DeviceExt;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const WIDTH: u32 = 384;
const HEIGHT: u32 = 256;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        common::unchecked("no graphics adapter, nothing was checked");
        return None;
    };
    let device = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()));
    if device.is_err() {
        common::unchecked("no device of the adapter, nothing was checked");
    }
    device.ok()
}

/// A colour for every way a surface faces.
const MATERIAL: &str = "
fn material(input: MaterialInput) -> MaterialSurface {
    let color = input.normal * 0.5 + 0.5;
    return MaterialSurface(color, 1.0, 0.5, 0.0, 1.0, 0.0, vec3<f32>(0.0), 1.0);
}
";

/// What a view drew: its pixels, and what the prepass counted.
struct Drawn {
    pixels: Vec<[u8; 4]>,
    triangles: u32,
    looked_at: u32,
}

struct Scene<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    drawable: &'a Drawable,
    rows: wgpu::Buffer,
    rows_len: u32,
    shape: Vec<u32>,
    shape_page: wgpu::Buffer,
    faces: Faces,
}

impl<'a> Scene<'a> {
    fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        drawable: &'a Drawable,
        rows: &[InstanceRow],
        shape: Vec<u32>,
    ) -> Self {
        let rows: Vec<u32> = bytemuck::pod_collect_to_vec(rows);
        let storage = |words: &[u32]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(words),
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        Self {
            device,
            queue,
            drawable,
            rows: storage(&rows),
            rows_len: rows.len() as u32,
            shape_page: storage(&shape),
            shape,
            faces: Faces::Both,
        }
    }

    fn draw(&self, view_projection: Mat4, longest_line: Option<f32>) -> Drawn {
        let mut stage = DrawStage::new(self.device, FORMAT);
        let view = DrawView {
            view_projection,
            light: Vec3::new(0.3, 1.0, 0.5),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                pixels: 8.0,
                max_level: 6,
                viewport: (WIDTH as f32, HEIGHT as f32),
                colors: LodColors::Shaded,
                count: true,
            }),
        };
        let handle = |len| Handle {
            page: 0,
            offset: 0,
            len,
        };
        let (center, radius) = (self.drawable.bounds)(&self.shape).unwrap();
        let elements = self.shape.len() as u32 / self.drawable.ty.prototype.unwrap().words;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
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
        let target = texture.create_view(&Default::default());
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (WIDTH * HEIGHT * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        // The patches are seen from both sides, like leaves: where they are
        // not, whether they face away has to be looked for.
        stage.use_material(
            0,
            Some(ViewMaterial {
                wgsl: &MATERIAL.into(),
                structure: 1,
                settings: MaterialSettings {
                    faces: self.faces,
                    lighting: Lighting::Unlit,
                    ..Default::default()
                },
                constants: &[],
                images: &[],
            }),
        );
        stage.prepare_instances_view(
            0,
            self.device,
            self.queue,
            (WIDTH, HEIGHT),
            self.drawable,
            &self.shape_page,
            handle(self.shape.len() as u32),
            Instanced {
                rows: (&self.rows, handle(self.rows_len)),
                groups: (&self.rows, handle(0)),
                spheres: &[center.extend(radius).to_array()],
                longest_line,
                elements,
                slots: elements,
                min_pixels: 0.0,
            },
            &view,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                resolve_target: None,
                ops: Default::default(),
                depth_slice: None,
            })],
            ..Default::default()
        });
        stage.render(&mut encoder, &target, None);
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH * 4),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        while stage.counting() {
            stage.receive_counts();
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        assert!(stage.errors().is_empty(), "{:?}", stage.errors());
        Drawn {
            pixels: bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap()),
            triangles: stage.triangles(0).unwrap(),
            looked_at: stage.looked_at(0).unwrap(),
        }
    }
}

/// Sheets of all sizes all over a box, turned every way, the same each time.
fn sheets() -> Vec<InstanceRow> {
    let mut state = 1u32;
    let mut random = || {
        state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    (0..2000)
        .map(|_| {
            let mut place = || Vec3::new(random(), random(), random()) * 2.0 - 1.0;
            let (offset, turn) = (place(), place());
            let mut row: InstanceRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity {
                rotation: Quat::from_scaled_axis(turn * 3.0).into(),
                offset: offset * Vec3::new(6.0, 4.0, 6.0),
                scale: 0.01 + 0.2 * random().powi(4),
            };
            row
        })
        .collect()
}

#[test]
fn small_instances_are_drawn_as_if_looked_at() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let (patches, offsets) = NurbsPatch::examples().remove(0);
    let patches = &patches[..offsets[1] as usize];
    // The curved patches bend too much to ever be known to face away.
    compare::<NurbsPatch>(&device, &queue, &registry, patches, false);
    compare::<Plane>(&device, &queue, &registry, &[Plane::new(2.0, 1.5)], true);
}

/// Draws sheets of `patches` from several views with and without knowing
/// how long their longest line is. `flat` ones can face away.
fn compare<S: Shape>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    registry: &NodeRegistry,
    patches: &[S],
    flat: bool,
) {
    let drawable = registry.drawable(&S::INSTANCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(patches);
    let longest_line = (drawable.longest_line)(&shape);
    assert!(longest_line.is_some(), "no patch goes around anything");
    let mut scene = Scene::new(device, queue, drawable, &sheets(), shape);
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let perspective = |eye, target| {
        Mat4::perspective_infinite_reverse_rh(0.9, aspect, 0.01)
            * Mat4::look_at_rh(eye, target, Vec3::Y)
    };
    // As the shadow map sees it, without perspective.
    let sun = Mat4::orthographic_rh(-7.0, 7.0, -5.0, 5.0, 40.0, 0.1)
        * Mat4::look_at_rh(Vec3::new(8.0, 14.0, 6.0), Vec3::ZERO, Vec3::Y);
    let name_of = S::NAME;
    let views = [
        // From among them, with some on the rim of what is seen and close
        // to the camera.
        ("among", perspective(Vec3::ZERO, Vec3::new(1.0, 0.1, 0.4))),
        ("beside", perspective(Vec3::new(9.0, 2.0, 7.0), Vec3::ZERO)),
        ("far", perspective(Vec3::new(30.0, 20.0, 40.0), Vec3::ZERO)),
        ("sun", sun),
    ];
    for (name, view) in views {
        scene.faces = Faces::Both;
        let all = scene.draw(view, None);
        let some = scene.draw(view, longest_line);
        let covered = all.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
        eprintln!(
            "{name_of} {name}: looked at {} of {}, {} triangles, {covered} pixels",
            some.looked_at, all.looked_at, all.triangles
        );
        assert!(covered > 300, "{name}: little was drawn, {covered}");
        assert!(
            all.triangles > 2 * all.looked_at || name == "far",
            "{name}: nothing took more than one step"
        );
        assert!(
            some.looked_at < all.looked_at * 3 / 4,
            "{name}: looked at {} of {}",
            some.looked_at,
            all.looked_at
        );
        assert_eq!(some.triangles, all.triangles, "{name}");
        assert!(some.pixels == all.pixels, "{name}: another picture");

        // Seen from one side only, what faces away has to be found.
        scene.faces = Faces::Front;
        let front = scene.draw(view, longest_line);
        assert_eq!(front.looked_at, all.looked_at, "{name}");
        assert_eq!(front.triangles < all.triangles, flat, "{name}");
    }
}

/// Small patches of an instance which is itself large: some can be far
/// beside what is seen while others are in view, and are left out then.
#[test]
fn small_patches_of_a_large_instance_are_still_left_out() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let (patches, _) = NurbsPatch::examples().remove(0);
    let spread: Vec<NurbsPatch> = sheets()
        .iter()
        .map(|row| {
            patches[0].placed(&Placement {
                rotation: Mat3::from_quat(Quat::from_array(row.transform.rotation)),
                scale: row.transform.scale * 0.2,
                offset: row.transform.offset,
            })
        })
        .collect();
    let drawable = registry.drawable(&NurbsPatch::INSTANCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&spread);
    let longest_line = (drawable.longest_line)(&shape);
    let mut row: InstanceRow = bytemuck::Zeroable::zeroed();
    row.transform = Similarity {
        rotation: Quat::IDENTITY.into(),
        offset: Vec3::ZERO,
        scale: 5.0,
    };
    let scene = Scene::new(&device, &queue, drawable, &[row], shape);
    let from = |target: Vec3, distance: f32| {
        Mat4::perspective_infinite_reverse_rh(0.1, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(target + Vec3::Z * distance, target, Vec3::Y)
    };
    // All of it in view.
    let all = scene.draw(from(Vec3::ZERO, 800.0), None);
    let some = scene.draw(from(Vec3::ZERO, 800.0), longest_line);
    assert_eq!(some.looked_at, 0);
    assert_eq!(some.triangles, all.triangles);
    // Only one end of it.
    let aside = from(Vec3::X * 40.0, 400.0);
    let end = scene.draw(aside, None);
    let known = scene.draw(aside, longest_line);
    assert!(0 < end.triangles && end.triangles < all.triangles);
    assert_eq!(known.triangles, end.triangles);
}

/// How long the longest line of a shape is, and that shapes which go around
/// something or from point to point have none.
#[test]
fn only_open_patches_have_a_longest_line() {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let longest = |shape: &oneiroi_core::types::TypeInfo, words: &[u32]| {
        (registry.drawable(shape).unwrap().longest_line)(words)
    };
    let planes = [Plane::new(1.0, 0.5), Plane::new(3.0, 2.0)];
    let found = longest(&Plane::INSTANCES, bytemuck::cast_slice(&planes)).unwrap();
    assert!((found - 3.0).abs() < 1e-5, "{found}");
    let sphere = [Sphere::new(Vec3::ONE)];
    assert_eq!(
        longest(&Sphere::INSTANCES, bytemuck::cast_slice(&sphere)),
        None
    );
    let (tori, _) = Torus::examples().remove(0);
    assert_eq!(
        longest(&Torus::INSTANCES, bytemuck::cast_slice(&tori)),
        None
    );
}
