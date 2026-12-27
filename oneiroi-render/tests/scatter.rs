//! References to a shape on points spread over a surface are made by every
//! view for itself, where they are drawn: the points the CPU spreads, as
//! many as can be seen and its room allows, and none out of view.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

#[path = "../../oneiroi-wgpu/tests/common/mod.rs"]
mod common;

use glam::{Affine3A, Vec3};
use oneiroi_core::{
    material::{Lighting, MaterialSettings},
    node::{Drawable, NodeRegistry},
    store::Location,
    types::{DataType, ReferenceRow},
};
use oneiroi_nodes::{
    distribute::{
        Distributed, Domain, Scattered as ScatteredElement, Settings, Spacing, Strategy,
        distribute, pcg, plan_all, scattered_type,
    },
    primitive::dim3::{Plane, Sphere},
    reference::{Align, Shape, Variation, aligned},
};
use oneiroi_render::{Renderer, light::our_light, orbit::OrbitCamera};
use oneiroi_shaders::{LodColors, SCATTER_TILES, SCATTER_WANTED};
use oneiroi_wgpu::{
    AutoDetail, DrawSource, DrawStage, DrawView, Prototype, Scattered, ViewMaterial,
};
use wgpu::util::DeviceExt;

const SIZE: u32 = 128;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        common::unchecked("no graphics adapter, nothing was checked");
        return None;
    };
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & oneiroi_wgpu::FEATURES,
        required_limits: adapter.limits(),
        ..Default::default()
    };
    let device = pollster::block_on(adapter.request_device(&descriptor));
    if device.is_err() {
        common::unchecked("no device of the adapter, nothing was checked");
    }
    device.ok()
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

/// Spheres put on points spread over planes, and where it is all drawn.
struct Scene {
    device: wgpu::Device,
    queue: wgpu::Queue,
    registry: NodeRegistry,
    planes: Vec<Plane>,
    groups: Vec<std::ops::Range<usize>>,
    settings: Settings,
    /// The planes with their recipes, the spheres and their offsets.
    elements: wgpu::Buffer,
    elements_len: u32,
    shape: wgpu::Buffer,
    shape_len: u32,
    offsets: wgpu::Buffer,
    offsets_len: u32,
    spheres: Vec<[f32; 4]>,
    slots: u32,
    /// Whether the smallest references are a single quad each.
    quads: bool,
    /// Around all planes.
    center: Vec3,
    radius: f32,
}

const SCALE: f32 = 0.05;

fn scene() -> Option<Scene> {
    let (planes, offsets) = Plane::examples().remove(0);
    scene_of(planes, offsets, 2000.0)
}

/// Spheres on about `points` points spread over `planes` in groups which
/// start at `plane_offsets`, all alike.
fn scene_of(planes: Vec<Plane>, plane_offsets: Vec<u32>, points: f32) -> Option<Scene> {
    let alike = Variation {
        scale: 0.0,
        turn: 0.0,
        seed: 0,
    };
    scene_varied(planes, plane_offsets, points, Align::Position, alike)
}

fn scene_varied(
    planes: Vec<Plane>,
    plane_offsets: Vec<u32>,
    points: f32,
    align: Align,
    varied: Variation,
) -> Option<Scene> {
    let (device, queue) = device()?;
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);

    let groups: Vec<_> = match plane_offsets.is_empty() {
        true => vec![0..planes.len()],
        false => plane_offsets
            .windows(2)
            .map(|pair| pair[0] as usize..pair[1] as usize)
            .collect(),
    };
    let area: f32 = planes
        .iter()
        .map(|plane| oneiroi_nodes::distribute::measure(plane, Domain::Outline, 2).size)
        .sum();
    let settings = Settings {
        domain: Domain::Outline,
        strategy: Strategy::Random,
        spacing: Spacing::Even,
        density: points / area,
        seed: 5,
        jitter: 1.0,
    };
    let elements: Vec<_> = plan_all(&planes, &groups, &settings)
        .into_iter()
        .zip(&planes)
        .map(|(recipe, plane)| ScatteredElement {
            points: Distributed {
                source: *plane,
                recipe,
            },
            scale: SCALE,
            align: align as u32,
            random_scale: varied.scale,
            random_turn: varied.turn,
            seed: varied.seed,
        })
        .collect();

    // A sphere around the origin, so that every reference is around its point,
    // and a second group of a smaller one, so that every point has two rows.
    let spheres = vec![Sphere::new(Vec3::splat(1.0)), Sphere::new(Vec3::splat(0.5))];
    let offsets = vec![0, 1, 2];
    let drawable = registry.drawable(&Sphere::INFO).unwrap();
    let sphere_words = Sphere::INFO.words as usize;
    let shape_words = words(&spheres);
    let ranges: Vec<_> = match offsets.is_empty() {
        true => vec![0..spheres.len()],
        false => offsets
            .windows(2)
            .map(|pair| pair[0] as usize..pair[1] as usize)
            .collect(),
    };
    let bounds: Vec<[f32; 4]> = ranges
        .iter()
        .map(|range| {
            let (center, radius) = (drawable.bounds)(
                &shape_words[range.start * sphere_words..range.end * sphere_words],
            )
            .unwrap();
            center.extend(radius).to_array()
        })
        .collect();
    let slots = ranges.iter().map(|range| range.len() as u32).max().unwrap();

    let plane_drawable = registry.drawable(&Plane::INFO).unwrap();
    let (center, radius) = (plane_drawable.bounds)(&words(&planes)).unwrap();

    let storage = |label, contents: &[u32]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            // Never empty, so it can be bound.
            contents: bytemuck::cast_slice(if contents.is_empty() {
                &[0u32]
            } else {
                contents
            }),
            usage: wgpu::BufferUsages::STORAGE,
        })
    };
    let element_words = words(&elements);
    Some(Scene {
        elements: storage("elements", &element_words),
        elements_len: element_words.len() as u32,
        shape: storage("shape", &shape_words),
        shape_len: shape_words.len() as u32,
        offsets: storage("offsets", &offsets),
        offsets_len: offsets.len() as u32,
        spheres: bounds,
        slots,
        quads: false,
        center,
        radius,
        planes,
        groups,
        settings,
        registry,
        device,
        queue,
    })
}

/// What a view made: the rows, and how many points wanted to be made.
struct Made {
    rows: Vec<ReferenceRow>,
    wanted: u32,
    /// How many pixels were drawn.
    drawn: usize,
    /// What was drawn, row by row.
    pixels: Vec<[u8; 4]>,
    /// How many tiles of cells were looked at.
    tiles: u32,
}

fn without_mesh_shaders(device: &wgpu::Device) -> Renderer {
    let stage = DrawStage::new(device, FORMAT).without_mesh_shaders();
    Renderer::with_stage(stage, our_light(device))
}

impl Scene {
    fn groups(&self) -> u32 {
        self.spheres.len() as u32
    }

    /// Looking down on the planes at an angle: from their side, the
    /// references would lie in one line.
    fn camera(&self) -> OrbitCamera {
        let mut camera = OrbitCamera::new(self.center, self.radius * 3.0);
        camera.yaw_pitch_delta(0.3, -0.9);
        camera
    }

    /// Draws the references from `camera` with `room` rows and `fade`, and
    /// what the view made of them.
    fn draw(&self, renderer: &mut Renderer, camera: &OrbitCamera, room: u32, fade: f32) -> Made {
        let view = DrawView {
            view_projection: camera.view_projection(1.0),
            world: Affine3A::IDENTITY,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                error: 0.25,
                max_detail_level: 6,
                viewport: (SIZE as f32, SIZE as f32),
                colors: LodColors::Shaded,
                count: false,
            }),
        };
        let source: &Drawable = self.registry.drawable(&Plane::INFO).unwrap();
        let instances = self
            .registry
            .drawable(&scattered_type::<Plane, Sphere>())
            .unwrap();
        let sphere = self.registry.drawable(&Sphere::INFO).unwrap();
        let shape = words(&[Sphere::new(Vec3::splat(1.0))]);
        let detail = (sphere.detail)(&shape).filter(|_| self.quads);
        let quad = (sphere.quad)(&shape).filter(|_| self.quads);
        let scattered = Scattered {
            source,
            elements: (
                &self.elements,
                Location {
                    page: 0,
                    offset: 0,
                    len: self.elements_len,
                },
            ),
            shape: Prototype {
                elements: (
                    &self.shape,
                    Location {
                        page: 0,
                        offset: 0,
                        len: self.shape_len,
                    },
                ),
                groups: (
                    &self.offsets,
                    Location {
                        page: 0,
                        offset: 0,
                        len: self.offsets_len,
                    },
                ),
                spheres: &self.spheres,
                detail,
                quad: quad.as_ref(),
                slots: self.slots,
            },
            room,
            fade,
            min_pixels: 0.0,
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
            instances,
            DrawSource::Scattered(scattered),
            &view,
        );
        let pixels = self.render(renderer);
        let drawn = pixels
            .iter()
            .filter(|pixel| pixel[..3] != [0, 0, 0])
            .count();

        let [rows, visible, work] = renderer
            .stage
            .scattered_buffers(0)
            .expect("the view made references");
        let visible = self.read(&visible, 4);
        let work = self.read(&work, (SCATTER_WANTED + 1) * 4);
        let count = visible[0] as u64;
        let rows = match count {
            0 => Vec::new(),
            _ => {
                bytemuck::cast_slice(&self.read(&rows, count * ReferenceRow::INFO.words as u64 * 4))
                    .to_vec()
            }
        };
        Made {
            rows,
            wanted: work[SCATTER_WANTED as usize],
            tiles: work[SCATTER_TILES as usize],
            drawn,
            pixels,
        }
    }

    /// Draws what was prepared, on black.
    fn render(&self, renderer: &Renderer) -> Vec<[u8; 4]> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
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
        renderer.render_all(&mut encoder, &target, None);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (SIZE * SIZE * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let pixels: Vec<[u8; 4]> =
            bytemuck::cast_slice(&staging.get_mapped_range(..).unwrap()).to_vec();
        if let Ok(directory) = std::env::var("ONEIROI_TEST_IMAGES") {
            let mut image = format!("P6 {SIZE} {SIZE} 255\n").into_bytes();
            image.extend(pixels.iter().flat_map(|pixel| &pixel[..3]));
            let name = std::thread::current()
                .name()
                .unwrap_or("scatter")
                .to_owned();
            std::fs::write(format!("{directory}/{name}.ppm"), image).unwrap();
        }
        pixels
    }

    /// The first `bytes` of `buffer`, as words.
    fn read(&self, buffer: &wgpu::Buffer, bytes: u64) -> Vec<u32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, bytes);
        self.queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        bytemuck::cast_slice(&staging.get_mapped_range(..).unwrap()).to_vec()
    }

    /// Every point the CPU spreads.
    fn baseline(&self) -> Vec<Vec3> {
        distribute(&self.planes, &self.groups, &self.settings)
            .iter()
            .map(|point| point.pose.position)
            .collect()
    }
}

/// Where the points of what a view made are, each once.
fn points(scene: &Scene, made: &Made) -> Vec<Vec3> {
    let groups = scene.groups();
    assert_eq!(made.rows.len() as u32 % groups, 0, "a row for every group");
    made.rows
        .chunks(groups as usize)
        .map(|rows| {
            for (group, row) in rows.iter().enumerate() {
                assert_eq!(row.group, group as u32, "the groups of a point in order");
                assert_eq!(
                    row.transform, rows[0].transform,
                    "every group on the same point"
                );
            }
            rows[0].transform.offset
        })
        .collect()
}

/// How many of `found` are none of `among`, as near as `tolerance`.
fn missing(found: &[Vec3], among: &[Vec3], tolerance: f32) -> usize {
    found
        .iter()
        .filter(|point| {
            !among
                .iter()
                .any(|other| other.distance(**point) <= tolerance)
        })
        .count()
}

/// Where every point can be seen and nothing fades, a view makes every
/// point the CPU spreads, with the scale and turn of its reference.
#[test]
fn a_view_makes_the_points_the_cpu_spreads() {
    let Some(scene) = scene() else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let made = scene.draw(&mut renderer, &scene.camera(), 1 << 16, 1e-4);
    let baseline = scene.baseline();
    let points = points(&scene, &made);
    assert!(baseline.len() > 500, "{} points", baseline.len());

    let tolerance = scene.radius * 1e-4;
    let (extra, lost) = (
        missing(&points, &baseline, tolerance),
        missing(&baseline, &points, tolerance),
    );
    // Whether a candidate is kept compares numbers the GPU computes a
    // little differently, so a few on the edge may differ.
    assert!(
        (extra + lost) * 200 <= baseline.len(),
        "{extra} made but not spread, {lost} spread but not made, of {}",
        baseline.len()
    );
    assert_eq!(made.wanted as usize, points.len(), "all there was room for");
    // The references are a few pixels across, as coarse as spheres get: with a
    // single step from pole to pole they would cover nothing.
    assert!(
        made.drawn > 100,
        "the references are drawn: {} pixels",
        made.drawn
    );
    for row in &made.rows {
        assert_eq!(row.transform.scale, SCALE, "grown in completely");
        assert_eq!(row.transform.rotation, [0.0, 0.0, 0.0, 1.0], "not turned");
    }
}

/// The reference on a point has a size and a turn of its own, the ones the hash
/// of the point says, on the GPU as on the CPU. Put onto the poses of the
/// ground, its `x` still goes up from there.
#[test]
fn references_vary_by_the_hash_of_their_point() {
    let varied = Variation {
        scale: 0.5,
        turn: 180.0,
        seed: 9,
    };
    let (planes, offsets) = Plane::examples().remove(0);
    let align = Align::Pose;
    let Some(scene) = scene_varied(planes, offsets, 300.0, align, varied) else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let made = scene.draw(&mut renderer, &scene.camera(), 1 << 16, 1e-4);
    let baseline = distribute(&scene.planes, &scene.groups, &scene.settings);
    let mut sizes = Vec::new();
    for point in &baseline {
        let straight = aligned(&point.pose, SCALE, align);
        let hash = pcg(point.id.hash(scene.settings.seed) ^ varied.seed);
        let expected = varied.of(straight, align, hash);
        let Some(row) = made.rows.iter().find(|row| {
            row.group == 0 && row.transform.offset.distance(expected.offset) < scene.radius * 1e-4
        }) else {
            continue;
        };
        assert!((row.transform.scale - expected.scale).abs() < SCALE * 1e-4);
        let (turned, wanted) = (row.transform.rotation(), expected.rotation());
        assert!(turned.dot(wanted).abs() > 0.9999, "{turned} {wanted}");
        let normal = point.pose.normal;
        assert!((turned * Vec3::X).distance(normal) < 1e-3, "{normal}");
        sizes.push(row.transform.scale / SCALE);
    }
    assert!(sizes.len() * 10 > baseline.len() * 9, "{}", sizes.len());
    assert!(sizes.iter().all(|size| (0.5..=1.0).contains(size)));
    let below = sizes.iter().filter(|size| **size < 0.75).count();
    let share = below as f32 / sizes.len() as f32;
    assert!(
        (0.35..0.65).contains(&share),
        "as many small as large: {share}"
    );
}

/// With less room than there are points to see, a view fades out its
/// finest tiers until the rest fits: it never makes more than the
/// room, and soon no more are wanted either. What it keeps are points
/// the CPU spreads, the same from frame to frame.
#[test]
fn a_view_keeps_to_its_budget() {
    let Some(scene) = scene() else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let baseline = scene.baseline();
    let groups = scene.groups();
    let room = (baseline.len() as u32 / 8) * groups;
    let camera = scene.camera();
    let mut last = Vec::new();
    let mut settled = None;
    for frame in 0..40 {
        let made = scene.draw(&mut renderer, &camera, room, 1.0);
        assert!(made.rows.len() as u32 <= room, "frame {frame}");
        let now = points(&scene, &made);
        if made.wanted * groups <= room && now.len() == last.len() && missing(&now, &last, 0.0) == 0
        {
            settled = Some((frame, now));
            break;
        }
        last = now;
    }
    let Some((frame, kept)) = settled else {
        panic!("the view never settled within its room");
    };
    eprintln!(
        "settled after {frame} frames with {} of {} points",
        kept.len(),
        baseline.len()
    );
    assert!(kept.len() * 32 >= baseline.len() / 8, "{} kept", kept.len());
    let tolerance = scene.radius * 1e-4;
    assert!(
        missing(&kept, &baseline, tolerance) * 200 <= kept.len().max(200),
        "kept points the CPU does not spread"
    );
}

/// The smallest references are quads, which are worked out from the ones made for the same
/// picture: there is none before the first, and after the camera moved they are others.
#[test]
fn quads_are_of_the_points_of_the_same_picture() {
    let (planes, offsets) = Plane::examples().remove(0);
    let Some(mut scene) = scene_of(planes, offsets, 20_000.0) else {
        return;
    };
    // Only what is of a single group is drawn as quads.
    scene.spheres.truncate(1);
    scene.shape_len = Sphere::INFO.words;
    scene.offsets_len = 2;
    let mut renderer = without_mesh_shaders(&scene.device);
    let mut camera = scene.camera();
    for turned in [0.0, 1.5] {
        camera.yaw_pitch_delta(turned, 0.0);
        // Nothing is kept from a picture before.
        let mut fresh = without_mesh_shaders(&scene.device);
        scene.quads = false;
        let all = scene.draw(&mut fresh, &camera, 1 << 16, 1e-4);
        scene.quads = true;
        let made = scene.draw(&mut renderer, &camera, 1 << 16, 1e-4);
        assert_eq!(made.rows.len(), 0, "all of them are small");
        assert!(all.drawn > 2000, "{}", all.drawn);
        let covered = |made: &Made, at: usize| made.pixels[at][..3] != [0; 3];
        let differ = (0..all.pixels.len())
            .filter(|&at| covered(&made, at) != covered(&all, at))
            .count();
        assert!(differ < all.drawn / 5, "{differ} of {}", all.drawn);
    }
}

/// Points nobody can see are not made.
#[test]
fn nothing_is_made_out_of_view() {
    let Some(scene) = scene() else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let mut camera = scene.camera();
    camera.frame(
        scene.center + Vec3::new(0.0, scene.radius * 50.0, 0.0),
        scene.radius,
    );
    let made = scene.draw(&mut renderer, &camera, 1 << 16, 1e-4);
    assert_eq!((made.rows.len(), made.wanted, made.drawn), (0, 0, 0));
}

/// Further away, the finest tiers fade out: fewer points are made, and
/// they are the ones made from closer, so nothing jumps around while the
/// camera moves away. The references to the last tier grow in rather than
/// pop.
#[test]
fn further_away_fewer_of_the_same_points_are_made() {
    let Some(scene) = scene() else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let mut camera = scene.camera();
    let mut closer: Option<Vec<Vec3>> = None;
    let mut grown_in = 0;
    for distance in [3.0, 6.0, 12.0, 24.0] {
        camera.frame(scene.center, scene.radius * distance);
        let made = scene.draw(&mut renderer, &camera, 1 << 16, 2.0);
        let now = points(&scene, &made);
        grown_in += made
            .rows
            .iter()
            .filter(|row| row.transform.scale > 0.0 && row.transform.scale < SCALE)
            .count();
        eprintln!("{distance}: {} points", now.len());
        if let Some(closer) = &closer {
            assert!(now.len() < closer.len(), "{distance}: {} points", now.len());
            assert_eq!(missing(&now, closer, 0.0), 0, "{distance}: points moved");
        }
        assert!(!now.is_empty(), "{distance}");
        closer = Some(now);
    }
    assert!(grown_in > 0, "no reference was growing in");
}

/// A cell of a large ground with many points is cut into parts, each seen
/// or not and as fine as it is seen on its own: from close by, only the
/// parts in view are looked at, and what is made is still what the CPU
/// spreads.
#[test]
fn the_parts_of_a_large_cell_are_seen_on_their_own() {
    let Some(scene) = scene_of(vec![Plane::new(64.0, 64.0)], vec![0, 1], 100_000.0) else {
        return;
    };
    let recipes = plan_all(&scene.planes, &scene.groups, &scene.settings);
    assert!(recipes[0].deepest > 6, "a tree deep enough to be cut");
    let mut renderer = without_mesh_shaders(&scene.device);
    let mut camera = OrbitCamera::new(Vec3::new(20.0, 0.0, 20.0), 3.0);
    camera.yaw_pitch_delta(0.3, -0.4);
    let made = scene.draw(&mut renderer, &camera, 1 << 16, 2.0);
    let points = points(&scene, &made);
    let baseline = scene.baseline();
    assert!(points.len() > 100, "{} points", points.len());
    assert_eq!(
        missing(&points, &baseline, scene.radius * 1e-4),
        0,
        "every point made is one the CPU spreads"
    );
    let mut distinct: Vec<_> = points
        .iter()
        .map(|point| point.to_array().map(f32::to_bits))
        .collect();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), points.len(), "every point made once");
    // A tile for every 64 cells of every tier, out to the finest, would
    // be over 87 thousand; this view needs about 1200, and 3700 if parts
    // out of view were not left out.
    assert!(made.tiles < 2000, "{} tiles", made.tiles);
}

/// Colours every instance by its number, and nothing black.
const NUMBER_WGSL: &str = "fn material(input: MaterialInput) -> MaterialSurface {
    let bits = input.reference * 2654435769u;
    var surface: MaterialSurface;
    surface.base_color = vec3<f32>(vec3<u32>(bits >> 24u, bits >> 16u, bits >> 8u) & vec3<u32>(255u)) / 255.0;
    surface.base_color.x = 0.5 + 0.5 * surface.base_color.x;
    surface.alpha = 1.0;
    surface.alpha_cutoff = 0.5;
    surface.perceptual_roughness = 0.5;
    surface.occlusion = 1.0;
    return surface;
}
";

/// The number of an instance belongs to its point. Which other points a
/// view sees changes the order in which the references are made, and none of
/// their colours, or a meadow would flicker while the camera moves.
#[test]
fn a_reference_keeps_its_number_while_the_view_moves() {
    let (planes, offsets) = Plane::examples().remove(0);
    let Some(scene) = scene_of(planes, offsets, 80.0) else {
        return;
    };
    let mut renderer = without_mesh_shaders(&scene.device);
    let wgsl = NUMBER_WGSL.into();
    renderer.stage.use_material(
        0,
        Some(ViewMaterial {
            wgsl: &wgsl,
            structure: 1,
            settings: MaterialSettings {
                lighting: Lighting::Unlit,
                ..Default::default()
            },
            values: &[],
            images: &[],
        }),
    );
    // Near enough for references to some pixels, the second to the side of the
    // first: many points are in both, and many in one only.
    let [first, second] = [0.0, 0.3].map(|aside| {
        let target = scene.center + Vec3::X * scene.radius * aside;
        let mut camera = OrbitCamera::new(target, scene.radius);
        camera.yaw_pitch_delta(0.3, -0.9);
        camera
    });

    // The colour of each reference where its larger sphere is and the smaller
    // one is not, by where its point is. References near each other cover each
    // other, so only those on their own in the picture count.
    let mut colors = |camera: &OrbitCamera| -> Vec<(Vec3, [u8; 4])> {
        scene.draw(&mut renderer, camera, 1 << 16, 1e-4);
        renderer.stage.wait_for_pipelines();
        let made = scene.draw(&mut renderer, camera, 1 << 16, 1e-4);
        assert!(
            renderer.stage.errors().is_empty(),
            "{:?}",
            renderer.stage.errors()
        );
        let mut numbers: Vec<_> = made.rows.iter().map(|row| row.first).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), made.rows.len(), "one for every group too");
        let view_projection = camera.view_projection(1.0);
        let to_pixels = |point: Vec3| {
            let ndc = view_projection.project_point3(point);
            (ndc.truncate() * glam::Vec2::new(0.5, -0.5) + 0.5) * SIZE as f32
        };
        let forward = (camera.target() - camera.position()).normalize();
        let aside = forward.any_orthonormal_vector() * SCALE;
        let points = points(&scene, &made);
        let alone = points.iter().filter_map(|point| {
            let (center, edge) = (to_pixels(*point), to_pixels(*point + aside));
            let near = center.distance(edge) * 2.2;
            let covered = points
                .iter()
                .any(|other| other != point && to_pixels(*other).distance(center) < near);
            // Outside of the smaller one, and inside of the larger one even
            // where it is so small that it is drawn with four corners.
            let at = center.lerp(edge, 0.65).floor().as_ivec2();
            let inside = at.cmpge(glam::IVec2::ZERO).all()
                && at.cmplt(glam::IVec2::splat(SIZE as i32)).all();
            (inside && !covered)
                .then(|| (*point, made.pixels[(at.y * SIZE as i32 + at.x) as usize]))
        });
        alone.filter(|(_, color)| color[..3] != [0, 0, 0]).collect()
    };
    let (first, second) = (colors(&first), colors(&second));

    let mut seen: Vec<_> = first.iter().map(|(_, color)| *color).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen.len(),
        first.len(),
        "every reference has a number of its own"
    );
    let both: Vec<_> = second
        .iter()
        .filter_map(|(point, color)| {
            let (_, before) = first.iter().find(|(other, _)| other == point)?;
            Some((before, color))
        })
        .collect();
    assert!(both.len() > 5, "{} references in both views", both.len());
    let changed = both
        .iter()
        .filter(|(before, after)| before != after)
        .count();
    assert_eq!(changed, 0, "of {} references in both views", both.len());
}
