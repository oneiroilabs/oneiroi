//! Small instances are drawn with the same steps for all of their patches,
//! without looking at any. That has to be as close to the shape as looking at
//! all of them.
//!
//! This needs a graphics adapter. A software one is enough. Without any it
//! passes without having checked anything, unless `ONEIROI_REQUIRE_GPU=1`.

#[path = "../../oneiroi-wgpu/tests/common/mod.rs"]
mod common;

use glam::{Affine3A, Mat3, Mat4, Quat, Vec2, Vec3, Vec4};
use oneiroi_core::{
    key::ContentKey,
    material::{Faces, Lighting, MaterialSettings, ShaderOp},
    node::{Drawable, NodeRegistry, PatchDetail, SingleStep},
    store::Location,
    types::{DataType, ReferenceRow, ReferenceTable, ReferenceTotal, Similarity},
};
use oneiroi_nodes::{
    curve::{PatchKind, SweepSpan, TubePatch, nurbs::CurveSegment},
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Plane, PrimitivePose, Sphere, Torus},
    reference::{Placement, Shape},
    surface::Surface,
};
use oneiroi_render::Renderer;
use oneiroi_shaders::{LodColors, PLACE_WORDS, Place, PlacedValue};
use oneiroi_wgpu::{AutoDetail, DrawSource, DrawView, Places, Prototype, References, ViewMaterial};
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

/// The first reference is blue, and all others are red.
const FIRST_IS_BLUE: &str = "
fn material(input: MaterialInput) -> MaterialSurface {
    let color = select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), input.reference != 0u);
    return MaterialSurface(color, 1.0, 0.5, 0.0, 1.0, 0.0, vec3<f32>(0.0), 1.0);
}
";

/// A colour for every place along a patch, like an image.
const LAID: &str = "
fn material(input: MaterialInput) -> MaterialSurface {
    let color = vec3<f32>(input.surface_uv.xy, 0.5);
    return MaterialSurface(color, 1.0, 0.5, 0.0, 1.0, 0.0, vec3<f32>(0.0), 1.0);
}
";

/// What a view drew: its pixels, and what the prepass counted.
struct Drawn {
    pixels: Vec<[u8; 4]>,
    triangles: u32,
    looked_at: u32,
    /// About how many triangles were hidden the last time that was counted.
    hidden: Option<u64>,
}

struct Scene<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    drawable: &'a Drawable,
    rows: wgpu::Buffer,
    rows_len: u32,
    shape: Vec<u32>,
    shape_page: wgpu::Buffer,
    /// Where each group of the shape starts, and where the last one ends.
    offsets: Vec<u32>,
    faces: Faces,
    /// Where each row is a value of its own instead, see [`Scene::place`].
    places: Option<wgpu::Buffer>,
    /// See [`AutoDetail::error`].
    error: f32,
    /// See [`References::key`]: with it, clusters of the references are looked at first.
    known: bool,
    /// See [`References::places`].
    in_places: u32,
    /// See [`References::outer`].
    in_outer: u32,
    material: String,
    /// Whether the smallest references are a single quad each.
    quads: bool,
    /// How many times as many pixels the picture has each way.
    finer: u32,
    /// See [`AutoDetail::area`].
    scale: f32,
    /// The shape once more in a view of its own, in front of the others.
    wall: Option<ReferenceRow>,
}

impl<'a> Scene<'a> {
    fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        drawable: &'a Drawable,
        rows: &[ReferenceRow],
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
            offsets: vec![0, shape.len() as u32 / drawable.ty.prototype.unwrap().words],
            shape,
            faces: Faces::Both,
            places: None,
            error: 1.0,
            known: false,
            in_places: 0,
            in_outer: 0,
            material: MATERIAL.into(),
            quads: false,
            finer: 1,
            scale: 1.0,
            wall: None,
        }
    }

    /// Draws the shape once at each of `worlds` instead of its references.
    fn place(&mut self, worlds: &[Affine3A]) {
        let places: Vec<Place> = worlds
            .iter()
            .map(|world| Place {
                world: Mat4::from(*world).transpose().to_cols_array_2d()[..3]
                    .try_into()
                    .unwrap(),
                growth: growth(world),
                value: 0,
            })
            .collect();
        let value = PlacedValue {
            rows: PlacedValue::NO_ROWS,
            count: 1,
            groups: 0,
        };
        let mut table: Vec<u32> = bytemuck::pod_collect_to_vec(&places);
        table.extend_from_slice(bytemuck::cast_slice(&[value]));
        // All of the shape, in words.
        table.extend([0, self.shape.len() as u32]);
        self.places = Some(
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(&table),
                    usage: wgpu::BufferUsages::STORAGE,
                }),
        );
        self.rows_len = (places.len() * PLACE_WORDS) as u32;
    }

    fn draw(&self, view_projection: Mat4, detail: Option<PatchDetail>) -> Drawn {
        let mut frames = self.draw_frames(&[view_projection], detail, None);
        frames.pop().unwrap()
    }

    /// Frame after frame with the same renderer, each as one of `cameras` sees it. With
    /// occlusion culling from so many hidden triangles on, or without.
    fn draw_frames(
        &self,
        cameras: &[Mat4],
        detail: Option<PatchDetail>,
        occlusion_pays: Option<u64>,
    ) -> Vec<Drawn> {
        let (width, height) = (WIDTH * self.finer, HEIGHT * self.finer);
        let mut renderer = Renderer::new(self.device, FORMAT);
        renderer.use_occlusion_culling(occlusion_pays.is_some());
        let mut view = DrawView {
            view_projection: cameras[0],
            world: Affine3A::IDENTITY,
            light: Vec3::new(0.3, 1.0, 0.5),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: 1,
            sides: 1,
            auto: Some(AutoDetail {
                error: self.error,
                max_detail_level: 6,
                viewport: AutoDetail::area((width as f32, height as f32), self.scale),
                colors: LodColors::Shaded,
                count: true,
            }),
        };
        let location = |len| Location {
            page: 0,
            offset: 0,
            len,
        };
        let words = self.drawable.ty.prototype.unwrap().words;
        let groups = || self.offsets.windows(2).map(|ends| ends[0]..ends[1]);
        let spheres: Vec<[f32; 4]> = groups()
            .map(|group| {
                let words = (group.start * words) as usize..(group.end * words) as usize;
                let (center, radius) = (self.drawable.bounds)(&self.shape[words]).unwrap();
                center.extend(radius).to_array()
            })
            .collect();
        let groups_page = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&self.offsets),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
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
            size: (width * height * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        // The patches are seen from both sides, like leaves: where they are
        // not, whether they face away has to be looked for.
        for index in 0..2 {
            renderer.stage.use_material(
                index,
                Some(ViewMaterial {
                    wgsl: &self.material.as_str().into(),
                    structure: 1,
                    settings: MaterialSettings {
                        faces: self.faces,
                        lighting: Lighting::Unlit,
                        ..Default::default()
                    },
                    values: &[],
                    images: &[],
                }),
            );
        }
        // The first time only asks for the pipeline of the material.
        renderer.look_from(
            self.device,
            self.queue,
            (width, height),
            view.view_projection,
            None,
        );
        let quad = (self.drawable.quad)(&self.shape).filter(|_| self.quads);
        let shape = Prototype {
            elements: (&self.shape_page, location(self.shape.len() as u32)),
            groups: (&groups_page, location(self.offsets.len() as u32)),
            spheres: &spheres,
            detail,
            quad: quad.as_ref(),
            slots: groups().map(|group| group.end - group.start).max().unwrap(),
        };
        let (drawable, source) = match &self.places {
            None => {
                let rows = (&self.rows, location(self.rows_len));
                let references = References {
                    places: self.in_places,
                    outer: self.in_outer,
                    rows,
                    shape,
                    min_pixels: 0.0,
                    key: self.known.then(|| {
                        let key = |words: &[u32]| ContentKey::of_data(&ReferenceRow::INFO, words);
                        (
                            key(&[self.rows_len]),
                            (key(&self.shape), key(&self.offsets)),
                        )
                    }),
                };
                (*self.drawable, DrawSource::References(references))
            }
            Some(table) => {
                let places = Places {
                    elements: &self.shape_page,
                    rows: None,
                    rows_each: 1,
                    table,
                    places: location(self.rows_len),
                    values: Location {
                        offset: self.rows_len,
                        ..location(0)
                    },
                    count: 1,
                    spheres: &spheres,
                    elements_in_groups: shape.slots,
                    detail,
                    slots: shape.slots,
                    min_pixels: 0.0,
                    own_values: &[],
                    images: &[],
                };
                (self.drawable.placed(), DrawSource::Places(places))
            }
        };
        let wall = self.wall.map(|row| {
            let words: Vec<u32> = bytemuck::pod_collect_to_vec(&[row]);
            let buffer = (self.device).create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::STORAGE,
            });
            (buffer, words.len() as u32)
        });
        let mut drawn = Vec::new();
        for camera in cameras {
            view.view_projection = *camera;
            renderer.look_from(
                self.device,
                self.queue,
                (width, height),
                view.view_projection,
                None,
            );
            if let Some(triangles) = occlusion_pays {
                renderer.stage.occlusion_pays_from(triangles);
            }
            for _ in 0..2 {
                renderer.stage.clear();
                renderer.stage.prepare_view(
                    0,
                    self.device,
                    self.queue,
                    (width, height),
                    &drawable,
                    source,
                    &view,
                );
                if let Some((rows, len)) = &wall {
                    let wall = References {
                        places: 0,
                        outer: 0,
                        rows: (rows, location(*len)),
                        shape,
                        min_pixels: 0.0,
                        key: None,
                    };
                    renderer.stage.prepare_view(
                        1,
                        self.device,
                        self.queue,
                        (width, height),
                        self.drawable,
                        DrawSource::References(wall),
                        &view,
                    );
                }
                renderer.stage.wait_for_pipelines();
            }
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
            renderer.render_all(&mut encoder, &target, None);
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: None,
                    },
                },
                texture.size(),
            );
            self.queue.submit([encoder.finish()]);
            staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
            while renderer.stage.counting() {
                renderer.stage.receive_counts();
                self.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .unwrap();
            }
            assert!(
                renderer.stage.errors().is_empty(),
                "{:?}",
                renderer.stage.errors()
            );
            let pixels = bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap());
            staging.unmap();
            drawn.push(Drawn {
                pixels,
                triangles: renderer.stage.triangles(0).unwrap(),
                looked_at: renderer.stage.looked_at(0).unwrap(),
                hidden: renderer.stage.hidden_triangles(),
            });
        }
        drawn
    }
}

/// See [`Place::growth`].
fn growth(world: &Affine3A) -> f32 {
    let axes = world.matrix3;
    axes.x_axis
        .length()
        .max(axes.y_axis.length())
        .max(axes.z_axis.length())
}

/// Sheets of all sizes all over a box, turned every way, the same each time.
fn sheets() -> Vec<ReferenceRow> {
    let mut state = 1u32;
    let mut random = || {
        state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    (0..2000)
        .map(|_| {
            let mut place = || Vec3::new(random(), random(), random()) * 2.0 - 1.0;
            let (offset, turn) = (place(), place());
            let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity {
                rotation: Quat::from_scaled_axis(turn * 3.0).into(),
                offset: offset * Vec3::new(6.0, 4.0, 6.0),
                scale: 0.01 + 0.2 * random().powi(4),
            };
            row
        })
        .collect()
}

/// A leaf of two halves, each pointed at both ends: with a single step nothing
/// would be left of it.
fn leaf() -> [NurbsPatch; 2] {
    let side = |x: f32| {
        [
            Vec3::ZERO,
            Vec3::new(x, 0.2, 0.4),
            Vec3::new(x * 1.15, 0.2, 1.2),
            Vec3::new(0.0, -0.2, 2.0),
        ]
    };
    let rib = [0.0, 0.7, 1.4, 2.0].map(|z| Vec3::new(0.0, if z == 2.0 { -0.2 } else { 0.0 }, z));
    let between = |a: [Vec3; 4], b: [Vec3; 4]| -> [[Vec4; 4]; 4] {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| a[i].lerp(b[i], j as f32 / 3.0).extend(1.0))
        })
    };
    [
        NurbsPatch::new(between(side(0.65), rib), [0.0, 1.0], [0.0, 0.5]),
        NurbsPatch::new(between(rib, side(-0.65)), [0.0, 1.0], [0.5, 1.0]),
    ]
}

/// A square of four fans around its middle, like a cap: each is flat, but far from a
/// parallelogram.
fn fans() -> [NurbsPatch; 4] {
    fans_around(Vec3::ZERO)
}

fn fans_around(middle: Vec3) -> [NurbsPatch; 4] {
    let corners = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)]
        .map(|(x, y): (f32, f32)| Vec3::new(x, y, 0.0));
    std::array::from_fn(|side| {
        let (from, to) = (corners[side], corners[(side + 1) % 4]);
        let points = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                (middle + from.lerp(to, j as f32 / 3.0) * (i as f32 / 3.0)).extend(1.0)
            })
        });
        NurbsPatch::new(points, [0.0, 1.0], [0.0, 1.0])
    })
}

/// A flat patch takes two triangles however it is twisted within its plane, unless
/// something is laid along it: caps once took sixteen, so a brick 192.
#[test]
fn flat_patches_take_no_steps_for_what_nobody_sees() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&NurbsPatch::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&fans());
    let detail = (drawable.detail)(&shape);
    assert!(detail.unwrap().laid_twist > 0.1, "{detail:?}");

    let mut rows = sheets();
    rows.iter_mut().for_each(|row| row.transform.scale *= 4.0);
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
    let view = Mat4::perspective_infinite_reverse_rh(0.8, WIDTH as f32 / HEIGHT as f32, 0.1)
        * Mat4::look_at_rh(Vec3::new(0.0, 0.0, 30.0), Vec3::ZERO, Vec3::Y);
    let plain = scene.draw(view, detail);
    assert_eq!(plain.looked_at, 0);
    assert_eq!(plain.triangles, rows.len() as u32 * 4 * 2);
    // The same picture as with as many steps as looking at each patch gives it.
    let looked_at = scene.draw(view, None);
    assert!(looked_at.triangles > plain.triangles);
    let off = plain.pixels.iter().zip(&looked_at.pixels);
    let off = off.filter(|(a, b)| a != b).count();
    let covered = plain.pixels.iter().filter(|pixel| pixel[3] > 0).count();
    assert!(covered > 2000 && off * 100 < covered, "{off} of {covered}");

    scene.material = LAID.into();
    assert!(scene.draw(view, detail).triangles > plain.triangles);
}

/// A bent rod with caps, and with patches among its own which are not there, the
/// way a sweep leaves the ones it has no use for.
fn rod() -> Vec<TubePatch> {
    let (patches, offsets) = TubePatch::examples().remove(0);
    let mut rod = patches[..offsets[1] as usize].to_vec();
    let (curves, _) = CurveSegment::examples().remove(0);
    let not_there = SweepSpan {
        scale: [0.0; 4],
        ..SweepSpan::whole(curves[0], [0.5; 2], PatchKind::None, [[0.0; 4]; 2])
    };
    rod.extend([TubePatch::of(&not_there, 0.25); 2]);
    rod
}

#[test]
fn small_instances_are_as_close_to_the_shape_as_if_looked_at() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let (patches, offsets) = NurbsPatch::examples().remove(0);
    let patches = &patches[..offsets[1] as usize];
    let (tori, _) = Torus::examples().remove(0);
    compare::<NurbsPatch>(&device, &queue, &registry, patches);
    compare::<NurbsPatch>(&device, &queue, &registry, &leaf());
    compare::<Plane>(&device, &queue, &registry, &[Plane::new(2.0, 1.5)]);
    compare::<Sphere>(&device, &queue, &registry, &[Sphere::new(Vec3::ONE)]);
    compare::<Torus>(&device, &queue, &registry, &tori[..1]);
    compare::<TubePatch>(&device, &queue, &registry, &rod());
}

/// Draws references to `patches` from several views with and without knowing how
/// fine all of its patches have to be, and holds both against a picture which is
/// far finer than either.
fn compare<S: Shape>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    registry: &NodeRegistry,
    patches: &[S],
) {
    let drawable = registry.drawable(&S::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(patches);
    let detail = (drawable.detail)(&shape);
    assert!(detail.is_some());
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
        // Seen in a mirror, where triangles go around the other way.
        (
            "mirrored",
            Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))
                * perspective(Vec3::new(9.0, 2.0, 7.0), Vec3::ZERO),
        ),
    ];
    for (name, view) in views {
        for faces in [Faces::Both, Faces::Front] {
            scene.faces = faces;
            let name = format!("{name_of} {name} {faces:?}");
            scene.error = 0.1;
            let exact = scene.draw(view, None);
            scene.error = 1.0;
            let all = scene.draw(view, None);
            let some = scene.draw(view, detail);
            let covered = exact.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
            // Pixels with something else in them, not only a bit of another shade.
            let off = |drawn: &Drawn| {
                let pixels = drawn.pixels.iter().zip(&exact.pixels);
                pixels
                    .filter(|(a, b)| (0..3).any(|at| a[at].abs_diff(b[at]) > 32))
                    .count()
            };
            let (off_some, off_all) = (off(&some), off(&all));
            eprintln!(
                "{name}: looked at {} of {}, {} and {} triangles, {off_some} and {off_all} of \
                 {covered} pixels off",
                some.looked_at, all.looked_at, some.triangles, all.triangles
            );
            assert!(covered > 50, "{name}: little was drawn, {covered}");
            assert!(
                some.looked_at * 5 < all.looked_at,
                "{name}: looked at {} of {}",
                some.looked_at,
                all.looked_at
            );
            assert!(
                off_some <= off_all + covered / 500,
                "{name}: {off_some} pixels off instead of {off_all} of {covered}"
            );
        }
    }
}

/// A bowl as deep as it is wide: from most sides its rim hides a part of its inside.
fn bowl() -> [NurbsPatch; 4] {
    let ring = |angle: f32, radius: f32, height: f32| {
        Vec3::new(angle.cos() * radius, height, angle.sin() * radius)
    };
    std::array::from_fn(|side| {
        let points = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                let angle = (side as f32 + i as f32 / 3.0) * std::f32::consts::FRAC_PI_2;
                let (radius, height) = [(0.05, 0.0), (0.7, 0.0), (1.0, 0.5), (1.0, 1.6)][j];
                ring(angle, radius, height).extend(1.0)
            })
        });
        NurbsPatch::new(points, [0.0, 1.0], [0.0, 1.0])
    })
}

/// Together, references which are a quad each cover as much as the shape and have its
/// colours, against a picture with 16 times as many pixels.
#[test]
fn quads_look_like_the_shape_from_afar() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    look_from_afar(&device, &queue, &registry, "leaf", &leaf());
    look_from_afar(&device, &queue, &registry, "bowl", &bowl());
    look_from_afar(&device, &queue, &registry, "rod", &rod());
    let torus = Torus::at(PrimitivePose::IDENTITY, 1.0, 0.4);
    look_from_afar(&device, &queue, &registry, "torus", &[torus]);
}

fn look_from_afar<S: Shape>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    registry: &NodeRegistry,
    name: &str,
    shape: &[S],
) {
    let drawable = registry.drawable(&S::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(shape);
    let detail = (drawable.detail)(&shape);
    let (_, radius) = (drawable.bounds)(&shape).unwrap();
    // Below 12 pixels large from 60 away, but hardly any so small that it is thinned
    // out. All turned about the same way: colours which belong to another side of the
    // shape would show.
    let mut rows = sheets();
    let count = rows.len();
    for (index, row) in rows.iter_mut().enumerate() {
        let transform = &mut row.transform;
        transform.scale = (0.65 + 0.25 * index as f32 / count as f32) / radius;
        transform.offset *= Vec3::new(4.0, 4.0, 2.0);
        let turn = Vec3::from_slice(&transform.rotation[..3]) * 0.4;
        transform.rotation = Quat::from_scaled_axis(turn).into();
    }
    // Few references are never quads: many more are behind the camera.
    let mut behind = rows[0];
    behind.transform.offset = Vec3::Z * 1e4;
    rows.resize(count + (1 << 13), behind);
    let mut scene = Scene::new(device, queue, drawable, &rows, shape);
    let light = |scene: &Scene, view: Mat4| {
        let drawn = scene.draw(view, detail.filter(|_| scene.finer == 1));
        let linear = |byte: u8| ((f32::from(byte) / 255.0 + 0.055) / 1.055).powf(2.4);
        let colors = drawn.pixels.iter().filter(|pixel| pixel[..3] != [0; 3]);
        let sum = colors.fold(Vec4::ZERO, |sum, pixel| {
            sum + Vec4::new(linear(pixel[0]), linear(pixel[1]), linear(pixel[2]), 1.0)
        });
        // The part of the picture which is covered, and the colour there.
        let covered = sum.w / drawn.pixels.len() as f32;
        (covered, sum.truncate() / sum.w, drawn)
    };
    for eye in [Vec3::Z, Vec3::new(1.0, 0.3, 1.0), Vec3::new(0.2, 1.0, 0.3)] {
        let eye = eye.normalize() * 60.0;
        let view = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        (scene.finer, scene.quads, scene.error) = (4, false, 0.2);
        let (covered, color, _) = light(&scene, view);
        (scene.finer, scene.error) = (1, 0.5);
        scene.quads = true;
        let (quads, quads_color, drawn) = light(&scene, view);
        let ratio = quads / covered;
        eprintln!(
            "{name} from {eye:.0}: covers {covered:.4}, as quads {ratio:.3} times that, in \
             {quads_color:.3} instead of {color:.3}",
        );
        assert!(covered > 0.03, "{name}: little was drawn");
        // Some are close enough for more, and a few are thinned out.
        let each = drawn.triangles as f32 / count as f32;
        assert!((1.5..3.0).contains(&each), "{name}: {each} triangles each");
        assert!((0.93..1.15).contains(&ratio), "{name}: covers {ratio}");
        let off = (quads_color - color).abs().max_element();
        assert!(off < 0.1, "{name}: {quads_color} instead of {color}");
    }
}

/// References set into something, like bricks into mortar: a quad through the middle of each
/// would be half behind it from the side.
#[test]
fn quads_are_not_behind_what_their_shape_is_set_into() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape = [Plane::new(1.0, 0.4)];
    let detail = (drawable.detail)(bytemuck::cast_slice(&shape));
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&shape);
    // Tiles which face `z` in front of one which is a wall, a tenth of their width off it.
    let upright = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let tile = |offset: Vec3, scale: f32| {
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity::new(upright, scale, offset);
        row
    };
    let mut rows = vec![tile(Vec3::ZERO, 400.0)];
    rows.extend((0..100 * 100).map(|index| {
        let at = Vec2::new((index % 100) as f32, (index / 100) as f32) - 49.5;
        tile(Vec3::new(at.x * 1.2, at.y * 0.5, 0.04), 1.0)
    }));
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
    scene.material = FIRST_IS_BLUE.into();
    let red = |scene: &Scene, view: Mat4| {
        let drawn = scene.draw(view, detail.filter(|_| scene.finer == 1));
        let red = drawn.pixels.iter().filter(|pixel| pixel[0] > 128).count();
        (red as f32 / drawn.pixels.len() as f32, drawn.triangles)
    };
    for eye in [Vec3::Z, Vec3::new(1.0, 0.0, 1.0), Vec3::new(1.5, 0.6, 1.0)] {
        let view = Mat4::perspective_infinite_reverse_rh(0.7, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(eye.normalize() * 40.0, Vec3::ZERO, Vec3::Y);
        (scene.finer, scene.quads) = (4, false);
        let (covered, _) = red(&scene, view);
        (scene.finer, scene.quads) = (1, true);
        let (quads, _) = red(&scene, view);
        eprintln!("from {eye}: tiles cover {covered:.3}, as quads {quads:.3}");
        assert!(covered > 0.3, "{covered}");
        assert!(
            (0.9..1.1).contains(&(quads / covered)),
            "{quads} instead of {covered}"
        );
    }
}

/// A quad always faces the camera, so nothing but what it is worked out from can tell that only
/// the back of its shape is seen. And in a mirror, its triangles go around the other way.
#[test]
fn quads_are_only_there_from_the_front() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape = [Plane::new(1.0, 0.4)];
    let detail = (drawable.detail)(bytemuck::cast_slice(&shape));
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&shape);
    // All facing `z`, none in front of another.
    let upright = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let rows: Vec<ReferenceRow> = (0..100 * 100)
        .map(|index| {
            let at = Vec2::new((index % 100) as f32, (index / 100) as f32) - 49.5;
            let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity::new(upright, 1.0, Vec3::new(at.x * 1.2, at.y * 0.5, 0.0));
            row
        })
        .collect();
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
    scene.quads = true;
    let from = |eye: Vec3| {
        Mat4::perspective_infinite_reverse_rh(0.7, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(eye.normalize() * 40.0, Vec3::ZERO, Vec3::Y)
    };
    let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
    let (front, back) = (Vec3::new(0.5, 0.2, 1.0), Vec3::new(0.5, 0.2, -1.0));
    let mut draw = |faces: Faces, view: Mat4| {
        scene.faces = faces;
        let drawn = scene.draw(view, detail);
        // Two for each which the camera sees, or some would not be quads.
        assert!(drawn.triangles <= 2 * rows.len() as u32);
        covered(&drawn)
    };
    let seen = draw(Faces::Front, from(front));
    assert!(seen > 10_000, "{seen}");
    assert_eq!(draw(Faces::Front, from(back)), 0, "from behind");
    // The middle of a pixel right on an edge may be on either side of it.
    let same = |what: &str, drawn: usize| {
        let off = drawn.abs_diff(seen);
        assert!(off < seen / 50, "{what}: {drawn} instead of {seen}");
    };
    same("in a mirror", draw(Faces::Front, mirror * from(front)));
    assert_eq!(draw(Faces::Front, mirror * from(back)), 0, "behind it");
    same("both sides", draw(Faces::Both, from(back)));
}

/// Floors inside of a house: each is far larger than it is thick, so a quad in front of
/// all of it would be in front of the wall as well.
#[test]
fn quads_of_flat_shapes_are_hidden_by_what_is_in_front_of_them() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape = [Plane::new(1.0, 1.0)];
    let detail = (drawable.detail)(bytemuck::cast_slice(&shape));
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&shape);
    let reference = |rotation: Quat, scale: f32, offset: Vec3| {
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity::new(rotation, scale, offset);
        row
    };
    // Level ones from right behind the wall, or behind where it would be.
    let draw = |wall: f32| {
        let upright = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let mut rows = vec![reference(upright, wall, Vec3::ZERO)];
        rows.extend((0..100 * 100).map(|index| {
            let at = Vec2::new((index % 100) as f32, (index / 100) as f32) - 49.5;
            reference(
                Quat::IDENTITY,
                1.0,
                Vec3::new(at.x * 1.2, at.y * 0.5, -0.52),
            )
        }));
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape.clone());
        scene.material = FIRST_IS_BLUE.into();
        scene.quads = true;
        let view = Mat4::perspective_infinite_reverse_rh(0.7, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(
                Vec3::new(0.5, 0.6, 1.0).normalize() * 40.0,
                Vec3::ZERO,
                Vec3::Y,
            );
        let drawn = scene.draw(view, detail);
        let red = drawn.pixels.iter().filter(|pixel| pixel[0] > 128).count();
        red as f32 / drawn.pixels.len() as f32
    };
    let (open, hidden) = (draw(0.001), draw(400.0));
    eprintln!("floors cover {open:.3}, behind a wall {hidden:.3}");
    assert!(open > 0.3, "{open}");
    // Corners of a quad reach a little beyond those of its shape.
    assert!(hidden < 0.1 * open, "{hidden} of {open}");
}

/// Bricks a little behind a pane of glass: the ones which are enlarged once came out in
/// front of it, by as much as they are thick, and covered the windows of far houses.
#[test]
fn enlarged_references_do_not_come_through_what_is_in_front_of_them() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&NurbsPatch::REFERENCES).unwrap();
    let half = Vec3::new(1.0, 0.3, 0.45);
    let shape: Vec<NurbsPatch> = [Vec3::X, Vec3::Y, Vec3::Z]
        .into_iter()
        .flat_map(|normal| [normal, -normal])
        .map(|normal| {
            let (x, y) = normal.any_orthonormal_pair();
            let points = std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    let at = Vec2::new(i as f32, j as f32) / 1.5 - 1.0;
                    ((normal + x * at.x + y * at.y) * half).extend(1.0)
                })
            });
            NurbsPatch::new(points, [0.0, 1.0], [0.0, 1.0])
        })
        .collect();
    let detail = (drawable.detail)(bytemuck::cast_slice(&shape));
    let reference = |scale: f32, offset: Vec3| {
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity::new(Quat::IDENTITY, scale, offset);
        row
    };
    let draw = |pane: f32| {
        // The front of the pane is a tenth in front of those of the others.
        let mut rows = vec![reference(pane, Vec3::Z * (0.1 - half.z * pane))];
        rows.extend((0..200 * 200).map(|index| {
            let at = Vec2::new((index % 200) as f32, (index / 200) as f32) - 99.5;
            reference(1.0, Vec3::new(at.x * 2.1, at.y * 0.7, -half.z))
        }));
        let shape = bytemuck::pod_collect_to_vec(&shape);
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
        scene.material = FIRST_IS_BLUE.into();
        scene.quads = true;
        let eye = Vec3::new(0.7, 0.4, 1.0).normalize() * 330.0;
        let view = Mat4::perspective_infinite_reverse_rh(0.7, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        let drawn = scene.draw(view, detail);
        let red = drawn.pixels.iter().filter(|pixel| pixel[0] > 128).count();
        (red as f32 / drawn.pixels.len() as f32, drawn.triangles)
    };
    let ((open, drawn), (hidden, _)) = (draw(0.001), draw(1000.0));
    eprintln!("bricks cover {open:.3} in {drawn} triangles, behind a pane {hidden:.3}");
    assert!(drawn < 200 * 200, "only some are drawn, enlarged: {drawn}");
    assert!(open > 0.2, "{open}");
    // A quad faces the camera and the pane does not, so some corners still reach through.
    assert!(hidden < 0.5 * open, "{hidden} of {open}");
}

/// A reference which is enlarged to stand for others stays where it is, however far its
/// shape is from its origin. Chimneys once rose above their houses.
#[test]
fn enlarged_references_stay_where_they_are() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&NurbsPatch::REFERENCES).unwrap();
    let away = Vec3::new(3.0, 12.0, -5.0);
    // The same squares in the same places, around their origin and far from it.
    let draw = |middle: Vec3, quads: bool, distance: f32| {
        let shape = fans_around(middle);
        let detail = (drawable.detail)(bytemuck::cast_slice(&shape));
        let rows: Vec<ReferenceRow> = (0..120 * 120)
            .map(|index| {
                let at = Vec2::new((index % 120) as f32, (index / 120) as f32) - 59.5;
                let rotation = Quat::from_rotation_z(index as f32);
                let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
                let offset = (at * 5.0).extend(0.0) - rotation * middle;
                row.transform = Similarity::new(rotation, 1.0, offset);
                row
            })
            .collect();
        let shape = bytemuck::pod_collect_to_vec(&shape);
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
        scene.quads = quads;
        let view = Mat4::perspective_infinite_reverse_rh(0.7, WIDTH as f32 / HEIGHT as f32, 0.01)
            * Mat4::look_at_rh(Vec3::Z * distance, Vec3::ZERO, Vec3::Y);
        scene.draw(view, detail)
    };
    for (quads, distance) in [(true, 900.0), (false, 900.0), (true, 3000.0)] {
        let [near, far] = [Vec3::ZERO, away].map(|middle| draw(middle, quads, distance));
        let drawn = near.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
        let pairs = near.pixels.iter().zip(&far.pixels);
        let off = pairs
            .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 8))
            .count();
        eprintln!("quads {quads}, {distance} away: {off} of {drawn} pixels differ");
        assert!(near.triangles < 120 * 120 * 4, "{}", near.triangles);
        assert!(drawn > 500, "{drawn}");
        assert!(off * 50 < drawn, "{off} of {drawn}");
    }
}

/// More patches than a view could look at, whose records alone would not fit into
/// what a device binds: everything is drawn all the same. Every patch is there
/// many times in the same place, so the picture is the one of a single time.
#[test]
fn more_patches_than_can_be_looked_at_are_all_drawn() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    // Next to each other, and one of a negative size, which mirrors it.
    let planes = [
        Plane::at(PrimitivePose::IDENTITY, Vec2::new(2.0, 1.5)),
        Plane::at(PrimitivePose::IDENTITY, Vec2::new(-1.0, 0.5)),
    ];
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&planes[..]);
    let detail = (drawable.detail)(&shape);
    let rows = sheets();
    let limit = device.limits().max_storage_buffer_binding_size;
    let record = 4 * oneiroi_shaders::LOD_RECORD_WORDS;
    let patches = limit / record + 1;
    let times = patches.div_ceil((rows.len() * planes.len()) as u64) as usize;
    let many: Vec<u32> = shape.repeat(times);
    let view = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH as f32 / HEIGHT as f32, 0.01)
        * Mat4::look_at_rh(Vec3::new(9.0, 2.0, 7.0), Vec3::ZERO, Vec3::Y);
    for faces in [Faces::Both, Faces::Front] {
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape.clone());
        scene.faces = faces;
        let once = scene.draw(view, detail);
        let mut scene = Scene::new(&device, &queue, drawable, &rows, many.clone());
        scene.faces = faces;
        let many = scene.draw(view, detail);
        eprintln!(
            "{faces:?}: {} and {} triangles, looked at {} and {}",
            once.triangles, many.triangles, once.looked_at, many.looked_at
        );
        let covered = once.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
        assert!(covered > 300, "{faces:?}: little was drawn, {covered}");
        assert!(many.pixels == once.pixels, "{faces:?}: another picture");
        match faces {
            Faces::Both => assert_eq!(many.triangles, once.triangles * times as u32),
            // The small ones which face away are left to the rasterizer.
            Faces::Front => assert!(many.triangles > once.triangles * times as u32),
        }
    }
}

/// Every reference is drawn with places for as many patches as the longest group has.
/// The ones a shorter group leaves empty show nothing, and not what is behind it.
#[test]
fn groups_of_different_lengths_show_only_their_own_patches() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    // The one behind the second group is far larger than those in front of it.
    let planes = [0.5, 0.7, 1.0, 9.0, 9.0].map(|size| Plane::new(size, size));
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&planes[..]);
    let detail = (drawable.detail)(&shape);
    let mut rows = sheets();
    for (index, row) in rows.iter_mut().enumerate() {
        row.group = index as u32 % 2;
    }
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
    scene.offsets = vec![0, 2, 3, 5];
    let view = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH as f32 / HEIGHT as f32, 0.01)
        * Mat4::look_at_rh(Vec3::new(9.0, 2.0, 7.0), Vec3::ZERO, Vec3::Y);
    let all = scene.draw(view, None);
    let some = scene.draw(view, detail);
    assert!(all.looked_at > 1000 && some.looked_at < 50);
    let covered = all.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
    assert!(covered > 300, "little was drawn, {covered}");
    assert!(some.pixels == all.pixels, "another picture");
}

/// Something mirrored shows the same side as it does where its patches are looked at,
/// and those which are not mirrored as well.
#[test]
fn small_mirrored_values_show_their_front() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(2.0, 1.5)]);
    let detail = (drawable.detail)(&shape);
    let rows = sheets();
    let worlds: Vec<Affine3A> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let size = row.transform.scale * Vec3::new(1.0, 1.5, 0.6);
            let mirror = Vec3::new(if index % 2 == 0 { -1.0 } else { 1.0 }, 1.0, 1.0);
            let rotation = Quat::from_array(row.transform.rotation);
            Affine3A::from_scale_rotation_translation(size * mirror, rotation, row.transform.offset)
        })
        .collect();
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
    scene.faces = Faces::Front;
    scene.place(&worlds);
    let view = Mat4::perspective_infinite_reverse_rh(0.9, WIDTH as f32 / HEIGHT as f32, 0.01)
        * Mat4::look_at_rh(Vec3::new(9.0, 2.0, 7.0), Vec3::ZERO, Vec3::Y);
    let all = scene.draw(view, None);
    let some = scene.draw(view, detail);
    assert!(all.looked_at > 1000 && some.looked_at < 50);
    let covered = all.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
    assert!(covered > 300, "little was drawn, {covered}");
    assert!(some.pixels == all.pixels, "another picture");
}

/// References whose patches there is no room to look at are drawn with the finest grid
/// instead of not at all.
#[test]
fn references_beyond_the_room_to_look_at_are_drawn_all_the_same() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&NurbsPatch::REFERENCES).unwrap();
    // Two leaves far beside what is seen, though the sphere around both is not: all
    // of these references are looked at, and then nothing of them is drawn.
    let shape: Vec<NurbsPatch> = [Vec3::new(10.0, -15.0, 0.0), Vec3::new(30.0, 15.0, 0.0)]
        .iter()
        .flat_map(|&offset| {
            leaf().map(|half| {
                half.placed(&Placement {
                    rotation: Mat3::IDENTITY,
                    scale: 1.0,
                    offset,
                })
            })
        })
        .collect();
    let patches = shape.len() as u32;
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&shape);
    let detail = (drawable.detail)(&shape);
    let view = Mat4::orthographic_rh(-6.0, 6.0, -4.0, 4.0, 40.0, 0.1)
        * Mat4::look_at_rh(Vec3::Z * 20.0, Vec3::ZERO, Vec3::Y);
    let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
    row.transform = Similarity {
        rotation: Quat::IDENTITY.into(),
        offset: Vec3::ZERO,
        scale: 1.0,
    };
    // There is room for the records of a million pieces, less than 7% of them kept
    // for those which are cut.
    let beyond = 1000;
    let drawn = |rows: u32| {
        let rows = vec![row; rows as usize];
        Scene::new(&device, &queue, drawable, &rows, shape.clone()).draw(view, detail)
    };
    let most = drawn((1 << 20) / patches + beyond);
    assert!(most.looked_at < 1 << 20 && most.looked_at > (1 << 20) * 9 / 10);
    let left = (1 << 20) / patches + beyond - most.looked_at / patches;
    assert!(left >= beyond);
    let each = most.triangles / left;
    assert_eq!(most.triangles, each * left);
    // Finer than the two steps a leaf has at least.
    assert!(each > patches * 4, "{each} triangles");
    let room = drawn(most.looked_at / patches);
    assert_eq!((room.triangles, room.looked_at), (0, most.looked_at));
}

/// Far away only some of many references are drawn, larger: together they cover as
/// much of the picture as all of them would, from any distance.
#[test]
fn far_references_are_fewer_and_cover_as_much() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    // Squares which face the camera, spread out so that few are in front of
    // others, over much more than is seen.
    let side = 0.1f32;
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(side, side)]);
    let detail = (drawable.detail)(&shape);
    const ACROSS: usize = 160;
    let apart = 0.4f32;
    let rows: Vec<ReferenceRow> = (0..ACROSS * ACROSS)
        .map(|index| {
            let at = Vec2::new((index % ACROSS) as f32, (index / ACROSS) as f32);
            let at = (at - ACROSS as f32 / 2.0) * apart;
            let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity {
                rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).into(),
                offset: at.extend(0.0),
                scale: 1.0,
            };
            row
        })
        .collect();
    let scene = Scene::new(&device, &queue, drawable, &rows, shape.clone());
    // One in four, too few to leave any out.
    let few: Vec<ReferenceRow> = rows.iter().step_by(4).copied().collect();
    let few_scene = Scene::new(&device, &queue, drawable, &few, shape);
    let mut drawn = Vec::new();
    // How many pixels across the sphere around each is, and what it draws.
    for pixels in [8.0f32, 4.0, 3.0, 1.5] {
        // As wide as `pixels` for the diagonal of a square.
        let height = side * 2.0f32.sqrt() * HEIGHT as f32 / pixels;
        let width = height * WIDTH as f32 / HEIGHT as f32;
        let view = Mat4::orthographic_rh(
            -width / 2.0,
            width / 2.0,
            -height / 2.0,
            height / 2.0,
            40.0,
            0.1,
        ) * Mat4::look_at_rh(Vec3::Z * 9.0, Vec3::ZERO, Vec3::Y);
        let picture = scene.draw(view, detail);
        let covered = picture.pixels.iter().filter(|p| p[..3] != [0; 3]).count();
        let part = covered as f32 / picture.pixels.len() as f32;
        let seen = (width / apart) * (height / apart);
        let references = picture.triangles as f32 / 2.0 / seen;
        eprintln!("{pixels} pixels: {part} covered, {references} of the references");
        let expected = (side / apart).powi(2);
        assert!(
            (part / expected - 1.0).abs() < 0.12,
            "{pixels} pixels: {part} covered instead of {expected}"
        );
        drawn.push(references);
        let all = few_scene.draw(view, detail).triangles as f32 / 2.0;
        assert!(
            (all / (seen / 4.0) - 1.0).abs() < 0.15,
            "{all} of {} drawn, though there are few",
            seen / 4.0
        );
    }
    // All of them close up, then fewer and fewer.
    assert!((drawn[0] - 1.0).abs() < 0.1, "{drawn:?}");
    assert!(drawn.is_sorted_by(|a, b| a > b), "{drawn:?}");
    assert!(drawn[3] < 0.15, "{drawn:?}");
}

/// The colour of a reference is as likely to be any other one after far ones are thinned out:
/// which ones stay has nothing to do with the random number a material gives them.
#[test]
fn far_references_keep_their_mix_of_colours() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.2, 0.3)]);
    let detail = (drawable.detail)(&shape);
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let view = Mat4::perspective_infinite_reverse_rh(0.8, aspect, 0.1)
        * Mat4::look_at_rh(Vec3::new(90.0, 40.0, 60.0), Vec3::ZERO, Vec3::Y);
    let (table, _) = placed_twice(100, 700, 1.0);
    for (rows, in_places, seed) in [
        (twigs(70_000), 0, 0),
        (twigs(70_000), 0, 1),
        (table, 100, 0),
    ] {
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape.clone());
        scene.in_places = in_places;
        scene.material = random_material(&registry, seed);
        let drawn = scene.draw(view, detail);
        let references = drawn.triangles / 2;
        assert!(
            references < 20_000,
            "{references} of 70000 references are drawn"
        );
        // Only what a reference covers all of: the others are mixed with what is behind.
        let colours = drawn.pixels.iter().filter(|p| p[2] == 255);
        let numbers: Vec<f32> = colours.map(|p| (p[0] as f32 / 255.0).powf(2.2)).collect();
        assert!(numbers.len() > 5_000, "{} pixels", numbers.len());
        let mean = numbers.iter().sum::<f32>() / numbers.len() as f32;
        assert!(
            (mean - 0.5).abs() < 0.03,
            "seed {seed}, {in_places} places: {mean} on average"
        );
    }
}

/// A material whose red is a number of each reference.
fn random_material(registry: &NodeRegistry, seed: u32) -> String {
    let Some(ShaderOp::Function { library, .. }) =
        registry.shader(&oneiroi_nodes::material::RANDOM)
    else {
        panic!("not a function");
    };
    format!(
        "{}
fn material(input: MaterialInput) -> MaterialSurface {{
    let color = vec3<f32>(material_random(input.reference, {seed}u), 0.0, 1.0);
    return MaterialSurface(color, 1.0, 0.5, 0.0, 1.0, 0.0, vec3<f32>(0.0), 1.0);
}}
",
        library.concat()
    )
}

/// A screen with twice the pixels on the same size, whose windows are scaled by two,
/// shows everything with the same steps, as the same quads and with as much thinned out.
/// Without the scale it takes more triangles for what nobody can see.
#[test]
fn a_finer_screen_of_the_same_size_shows_the_same() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let perspective = Mat4::perspective_infinite_reverse_rh(0.8, WIDTH as f32 / HEIGHT as f32, 0.1);
    let ball: Vec<u32> = bytemuck::pod_collect_to_vec(&[Sphere::new(Vec3::ONE)]);
    let leaf: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.6, 0.9)]);
    let mut middle: ReferenceRow = bytemuck::Zeroable::zeroed();
    middle.transform = Similarity {
        rotation: Quat::IDENTITY.into(),
        offset: Vec3::ZERO,
        scale: 1.0,
    };
    // 810 leaves in 90 places, which are culled as a whole first.
    let mut trees: Vec<ReferenceRow> = twigs(90 * 50).into_iter().step_by(50).collect();
    trees.extend(twigs(810).into_iter().map(|mut row| {
        row.transform.offset *= 0.15;
        row
    }));
    // From close by to so far that they are thinned out.
    for (drawable, shape, rows, in_places, eyes) in [
        (&Sphere::REFERENCES, ball, vec![middle], 0, &[3.0, 12.0][..]),
        (
            &Plane::REFERENCES,
            leaf.clone(),
            twigs(70_000),
            0,
            &[32.0, 150.0],
        ),
        (&Plane::REFERENCES, leaf, trees, 90, &[32.0, 150.0]),
    ] {
        let drawable = registry.drawable(drawable).unwrap();
        let detail = (drawable.detail)(&shape);
        let mut scene = Scene::new(&device, &queue, drawable, &rows, shape);
        (scene.quads, scene.in_places) = (true, in_places);
        for eye in eyes {
            let view = Mat4::look_at_rh(Vec3::new(0.7, 0.3, 0.6) * eye, Vec3::ZERO, Vec3::Y);
            let mut triangles = |finer, scale| {
                (scene.finer, scene.scale) = (finer, scale);
                scene.draw(perspective * view, detail).triangles
            };
            let (usual, scaled, unscaled) =
                (triangles(1, 1.0), triangles(2, 2.0), triangles(2, 1.0));
            assert!(usual > 0);
            assert_eq!(scaled, usual, "from {eye}");
            assert!(
                unscaled > usual,
                "from {eye}: {unscaled} instead of {usual}"
            );
        }
    }
}

/// `count` leaves, in twigs all around the origin.
fn twigs(count: usize) -> Vec<ReferenceRow> {
    let random = |index: usize, salt: u32| {
        let hash = (index as u32 ^ salt).wrapping_mul(0x9e37_79b1);
        let hash = (hash ^ hash >> 15).wrapping_mul(0x85eb_ca77);
        (hash ^ hash >> 13) as f32 / u32::MAX as f32
    };
    (0..count)
        .map(|index| {
            // Not as many as in a cluster, so that some have parts of two.
            let twig = index / 50;
            let near = |salt| random(index, salt) - 0.5;
            let at = Vec3::new(
                random(twig, 1) - 0.5,
                random(twig, 2) - 0.5,
                random(twig, 3) - 0.5,
            );
            let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
            row.transform = Similarity {
                rotation: Quat::from_euler(
                    glam::EulerRot::XYZ,
                    near(4) * 6.0,
                    near(5) * 6.0,
                    near(6) * 6.0,
                )
                .into(),
                offset: at * Vec3::new(60.0, 20.0, 60.0) + Vec3::new(near(7), near(8), near(9)),
                scale: 0.5 + random(index, 10),
            };
            row
        })
        .collect()
}

/// A test for a whole cluster leaves out no reference which its own test would not:
/// the same is drawn, wherever the camera is.
#[test]
fn clusters_leave_out_only_what_is_not_drawn() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.2, 0.3)]);
    let detail = (drawable.detail)(&shape);
    // The last cluster is not full.
    let mut scene = Scene::new(&device, &queue, drawable, &twigs(70_005), shape);
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let perspective = Mat4::perspective_infinite_reverse_rh(0.8, aspect, 0.1);
    let from_above = Mat4::orthographic_rh(-20.0, 20.0, -15.0, 15.0, 100.0, 0.1);
    let mut left_out = 0;
    for (projection, eye, to) in [
        // Amid them, from the edge, and from far away.
        (
            perspective,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(5.0, 0.0, 3.0),
        ),
        (perspective, Vec3::new(32.0, 4.0, 30.0), Vec3::ZERO),
        (perspective, Vec3::new(150.0, 60.0, 90.0), Vec3::ZERO),
        // Like a shadow map.
        (
            from_above,
            Vec3::new(20.0, 50.0, 10.0),
            Vec3::new(10.0, 0.0, 5.0),
        ),
    ] {
        let view = projection * Mat4::look_at_rh(eye, to, Vec3::Y);
        scene.known = false;
        let each = scene.draw(view, detail);
        scene.known = true;
        let clustered = scene.draw(view, detail);
        assert_eq!(clustered.triangles, each.triangles, "from {eye}");
        assert_eq!(clustered.looked_at, each.looked_at, "from {eye}");
        assert!(clustered.pixels == each.pixels, "from {eye}");
        assert!(
            each.triangles > 100,
            "from {eye}: {} triangles",
            each.triangles
        );
        left_out += (each.triangles < 70_005 * 2) as u32;
    }
    assert!(left_out >= 3, "all were drawn from nearly everywhere");
}

/// A block of `rows` twigs in `places` places `apart` from each other, first as a table of
/// both and then with a row for each reference.
fn placed_twice(places: usize, rows: usize, apart: f32) -> (Vec<ReferenceRow>, Vec<ReferenceRow>) {
    let mut table: Vec<ReferenceRow> = twigs(places * 50).into_iter().step_by(50).collect();
    for place in &mut table {
        place.transform.offset *= Vec3::new(apart, 1.0, apart);
    }
    table.extend(twigs(rows).into_iter().map(|mut row| {
        row.transform.offset *= 0.15;
        row
    }));
    let total = ReferenceTotal {
        places: places as u32,
        block_rows: rows as u32,
        ..Default::default()
    };
    let references = ReferenceTable::new(&table, total).iter().collect();
    (table, references)
}

/// Such a block with those places in `outer` ones, `places` in each, and then with a place
/// for each of them.
fn placed_thrice(
    outer: usize,
    places: usize,
    rows: usize,
    apart: f32,
) -> (Vec<ReferenceRow>, Vec<ReferenceRow>) {
    let (table, _) = placed_twice(outer * places, rows, apart);
    let (around, rows) = table.split_at(outer * places);
    let mut table: Vec<ReferenceRow> = around.iter().step_by(places).copied().collect();
    table.extend(around[..places].iter().map(|row| {
        let mut row = *row;
        row.transform.offset *= 0.4;
        row
    }));
    table.extend(rows);
    // The first element of a place says nothing to who draws it.
    let (outer, rest) = table.split_at(outer);
    let folded = outer.iter().flat_map(|around| {
        let places = rest[..places].iter();
        places.map(|place| around.put(place))
    });
    let folded = folded.chain(rest[places..].iter().copied()).collect();
    (table, folded)
}

fn covered(drawn: &Drawn) -> usize {
    drawn.pixels.iter().filter(|p| p[..3] != [0; 3]).count()
}

/// References which are kept as places of a block are drawn like a row for each of them: the
/// same ones are left out, and the others are as fine and where they would be. Far away
/// other ones are thinned out, but as many.
#[test]
fn places_of_a_block_are_drawn_like_their_references() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.6, 0.9)]);
    let detail = (drawable.detail)(&shape);
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let perspective = Mat4::perspective_infinite_reverse_rh(0.8, aspect, 0.1);
    // No whole clusters in a block, and then more than a section.
    for (places, block, quads) in [
        (90, 810, false),
        (30, 3000, false),
        (90, 810, true),
        (30, 3000, true),
    ] {
        let (table, references) = placed_twice(places, block, 1.0);
        let mut rows = Scene::new(&device, &queue, drawable, &references, shape.clone());
        let mut scene = Scene::new(&device, &queue, drawable, &table, shape.clone());
        scene.in_places = places as u32;
        (rows.quads, scene.quads) = (quads, quads);
        let mut left_out = 0;
        // One of how many pixels may be off where few or none are thinned out.
        for (one_of, eye, to) in [
            (
                Some(200),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(5.0, 0.0, 3.0),
            ),
            (Some(30), Vec3::new(32.0, 4.0, 30.0), Vec3::ZERO),
            (None, Vec3::new(150.0, 60.0, 90.0), Vec3::ZERO),
        ] {
            let view = perspective * Mat4::look_at_rh(eye, to, Vec3::Y);
            let expected = rows.draw(view, detail);
            scene.known = false;
            let each = scene.draw(view, detail);
            scene.known = true;
            let again = scene.draw(view, detail);
            assert_eq!(again.triangles, each.triangles, "from {eye}");
            // The threads of the culling put references into the list in any order. It shows
            // where two are as deep at a pixel: one of 5000, now and then.
            let pixels = again.pixels.iter().zip(&each.pixels);
            let other = pixels.filter(|(a, b)| a != b).count();
            assert!(
                other * 1000 <= covered(&each),
                "from {eye}: {other} pixels are others in the same view"
            );
            let off = expected.triangles.abs_diff(each.triangles);
            let pixels = expected.pixels.iter().zip(&each.pixels);
            let differ = pixels.filter(|(a, b)| a != b).count();
            let covered = covered(&expected);
            eprintln!(
                "from {eye}, quads {quads}: {differ} of {covered} pixels differ, {} and {} triangles",
                expected.triangles, each.triangles
            );
            assert!(covered > 1000, "from {eye}: {covered} pixels");
            if let Some(one_of) = one_of {
                assert!(off * 200 <= expected.triangles, "from {eye}: {off} off");
                assert!(
                    differ * one_of <= covered,
                    "from {eye}: {differ} of {covered}"
                );
            } else {
                assert!(off * 25 <= expected.triangles, "from {eye}: {off} off");
                let off = covered.abs_diff(self::covered(&each));
                assert!(off * 25 <= covered, "from {eye}: {off} of {covered}");
            }
            left_out += (each.triangles < (places * block * 2) as _) as u32;
        }
        assert_eq!(left_out, 3, "all were drawn from somewhere");
    }
}

/// Places in places are drawn like a place for each of them: the same references stay, with the
/// same colours.
#[test]
fn places_in_places_are_drawn_like_places() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.6, 0.9)]);
    let detail = (drawable.detail)(&shape);
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let perspective = Mat4::perspective_infinite_reverse_rh(0.8, aspect, 0.1);
    // More or fewer than 64 units in each, and more than one section.
    for (outer, places, block, quads) in [
        (9, 10, 810, false),
        (3, 100, 300, true),
        (5, 6, 3000, false),
        (40, 70, 500, true),
    ] {
        let (table, folded) = placed_thrice(outer, places, block, 1.0);
        let mut expected = Scene::new(&device, &queue, drawable, &folded, shape.clone());
        expected.in_places = (outer * places) as u32;
        let mut scene = Scene::new(&device, &queue, drawable, &table, shape.clone());
        (scene.in_outer, scene.in_places) = (outer as u32, places as u32);
        for scene in [&mut expected, &mut scene] {
            scene.quads = quads;
            scene.material = random_material(&registry, 0);
        }
        for (projection, eye, to) in [
            (
                perspective,
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(5.0, 0.0, 3.0),
            ),
            (perspective, Vec3::new(32.0, 4.0, 30.0), Vec3::ZERO),
            (perspective, Vec3::new(150.0, 60.0, 90.0), Vec3::ZERO),
            // All of them at once.
            (
                Mat4::orthographic_rh(-40.0, 40.0, -30.0, 30.0, 200.0, 0.1),
                Vec3::new(1.0, 100.0, 0.0),
                Vec3::ZERO,
            ),
        ] {
            let view = projection * Mat4::look_at_rh(eye, to, Vec3::Y);
            let expected = expected.draw(view, detail);
            scene.known = !scene.known;
            let drawn = scene.draw(view, detail);
            let pixels = drawn.pixels.iter().zip(&expected.pixels);
            let differ = pixels.filter(|(a, b)| a != b).count();
            let covered = covered(&expected);
            eprintln!(
                "{outer} times {places} from {eye}: {differ} of {covered} pixels differ, {} and {} triangles",
                expected.triangles, drawn.triangles
            );
            assert!(covered > 1000, "{covered} pixels");
            let off = expected.triangles.abs_diff(drawn.triangles);
            // The rows are put together in another order, and so rounded differently.
            assert!(off * 1000 <= expected.triangles, "{off} triangles off");
            assert!(differ * 1000 <= covered, "{differ} of {covered}");
        }
    }
}

/// Where more references are seen than a view has room for, fewer and larger ones are drawn,
/// which cover as much: none are missing in some part of the picture.
#[test]
fn a_view_of_more_references_than_it_has_room_for_is_thinned_out_evenly() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    // Large enough on screen that none would be thinned out for their size.
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(2.0, 2.0)]);
    let detail = (drawable.detail)(&shape);
    let (places, block) = (1000, 2000);
    let (table, references) = placed_twice(places, block, 2.0);
    let view = Mat4::orthographic_rh(-80.0, 80.0, -60.0, 60.0, 200.0, 0.1)
        * Mat4::look_at_rh(Vec3::Y * 100.0, Vec3::ZERO, Vec3::Z);
    let expected =
        Scene::new(&device, &queue, drawable, &references, shape.clone()).draw(view, detail);
    let mut scene = Scene::new(&device, &queue, drawable, &table, shape);
    scene.in_places = places as u32;
    let drawn = scene.draw(view, detail);
    const ROOM: u32 = oneiroi_shaders::MOST_SEEN;
    eprintln!("{} and {} triangles", expected.triangles, drawn.triangles);
    assert!(expected.triangles > ROOM * 3, "there is room for all");
    assert!(drawn.triangles <= ROOM * 2, "{} triangles", drawn.triangles);
    assert!(drawn.triangles > ROOM / 2, "{} triangles", drawn.triangles);
    // In every part of the picture.
    let tiles = |drawn: &Drawn| {
        let mut tiles = [0u32; 64];
        for (index, pixel) in drawn.pixels.iter().enumerate() {
            let (x, y) = (index as u32 % WIDTH, index as u32 / WIDTH);
            let tile = y * 8 / HEIGHT * 8 + x * 8 / WIDTH;
            tiles[tile as usize] += (pixel[..3] != [0; 3]) as u32;
        }
        tiles
    };
    let size = WIDTH * HEIGHT / 64;
    let tiles: Vec<_> = tiles(&expected).into_iter().zip(tiles(&drawn)).collect();
    for &(expected, drawn) in &tiles {
        // Fewer and larger ones do not close every gap where they all overlap.
        let off = expected.abs_diff(drawn);
        assert!(off * 5 <= size, "{drawn} pixels, not {expected}");
    }
    let (expected, drawn) = (covered(&expected), covered(&drawn));
    assert!(
        expected.abs_diff(drawn) * 20 <= expected,
        "{drawn}, not {expected}"
    );
}

/// Where blocks are smaller than a pixel, most have no reference at all, but those are missing
/// nowhere in particular.
#[test]
fn blocks_without_any_reference_left_are_missing_evenly() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    const ACROSS: usize = 500;
    const BLOCK: usize = 1000;
    // Each covers a quarter of its place, in pieces far smaller than a pixel.
    let side = (0.25f32 / BLOCK as f32).sqrt();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(side, side)]);
    let detail = (drawable.detail)(&shape);
    let at = |across: usize, index: usize, apart: f32| {
        let at = Vec2::new((index % across) as f32, (index / across) as f32);
        let at = (at + 0.5 - across as f32 / 2.0) * apart;
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity {
            rotation: Quat::IDENTITY.into(),
            offset: Vec3::new(at.x, 0.0, at.y),
            scale: 1.0,
        };
        row
    };
    let block = (0..BLOCK).map(|index| at(32, index, 1.0 / 32.0));
    // Once as places, and once more of them as places in places: more than a view lists.
    for (outer, across) in [(0, ACROSS), (10, ACROSS * 3 / 10)] {
        let places = across * across;
        let mut table: Vec<ReferenceRow> = Vec::new();
        table.extend((0..outer * outer).map(|index| at(outer, index, across as f32)));
        table.extend((0..places).map(|index| at(across, index, 1.0)));
        table.extend(block.clone());
        let mut scene = Scene::new(&device, &queue, drawable, &table, shape.clone());
        scene.in_places = places as u32;
        scene.in_outer = (outer * outer) as u32;
        let across = across * outer.max(1);
        let places = across * across;
        let half = across as f32 / 2.0;
        let view = Mat4::orthographic_rh(-half, half, -half, half, 200.0, 0.1)
            * Mat4::look_at_rh(Vec3::Y * 100.0, Vec3::ZERO, Vec3::Z);
        let drawn = scene.draw(view, detail);
        let references = drawn.triangles / 2;
        eprintln!("{references} references to {places} blocks");
        assert!(
            (10_000..places as u32 / 5).contains(&references),
            "{references} references"
        );
        let mut tiles = [0u32; 64];
        for (index, pixel) in drawn.pixels.iter().enumerate() {
            let (x, y) = (index as u32 % WIDTH, index as u32 / WIDTH);
            tiles[(y * 8 / HEIGHT * 8 + x * 8 / WIDTH) as usize] += (pixel[..3] != [0; 3]) as u32;
        }
        let size = (WIDTH * HEIGHT / 64) as f32;
        let parts = tiles.map(|covered| covered as f32 / size);
        eprintln!("{parts:?}");
        let mean = parts.iter().sum::<f32>() / 64.0;
        // The larger ones hide some of each other.
        assert!((0.15..0.3).contains(&mean), "{mean} covered");
        for part in parts {
            assert!((part / mean - 1.0).abs() < 0.2, "{part} against {mean}");
        }
    }
}

/// A field of blocks covers as much of itself from however far away it is seen, also where
/// each of its references is a hundredth of a pixel.
#[test]
fn blocks_of_tiny_references_do_not_vanish() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    // Few enough that there is room for a sixteenth of all references.
    const ACROSS: usize = 80;
    const BLOCK: usize = 1024;
    let side = (0.25f32 / BLOCK as f32).sqrt();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(side, side)]);
    let detail = (drawable.detail)(&shape);
    let at = |across: usize, index: usize, apart: f32| {
        let at = Vec2::new((index % across) as f32, (index / across) as f32);
        let at = (at + 0.5 - across as f32 / 2.0) * apart;
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity {
            rotation: Quat::IDENTITY.into(),
            offset: Vec3::new(at.x, 0.0, at.y),
            scale: 1.0,
        };
        row
    };
    let places = ACROSS * ACROSS;
    let mut table: Vec<ReferenceRow> = (0..places).map(|index| at(ACROSS, index, 1.0)).collect();
    table.extend((0..BLOCK).map(|index| at(32, index, 1.0 / 32.0)));
    let mut scene = Scene::new(&device, &queue, drawable, &table, shape.clone());
    scene.in_places = places as u32;
    for times_as_far in [1, 2, 4, 8] {
        let half = (ACROSS * times_as_far) as f32 / 2.0;
        let view = Mat4::orthographic_rh(-half, half, -half, half, 200.0, 0.1)
            * Mat4::look_at_rh(Vec3::Y * 100.0, Vec3::ZERO, Vec3::Z);
        let drawn = scene.draw(view, detail);
        let field = (WIDTH * HEIGHT) as f32 / (times_as_far * times_as_far) as f32;
        let part = covered(&drawn) as f32 / field;
        let pixels = side / (2.0 * half) * HEIGHT as f32;
        eprintln!(
            "{part} covered by {} references to {pixels} pixels",
            drawn.triangles / 2
        );
        assert!((0.15..0.3).contains(&part), "{part} at {pixels} pixels");
    }
}

/// However many blocks are far away, one close by keeps all of its references: far ones are
/// thinned out first.
#[test]
fn far_blocks_do_not_thin_out_a_near_one() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    const ACROSS: usize = 32;
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(1.0, 1.0)]);
    let detail = (drawable.detail)(&shape);
    // A wall which faces the camera, without any gaps.
    let row = |offset: Vec3| {
        let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
        row.transform = Similarity {
            rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).into(),
            offset,
            scale: 1.0,
        };
        row
    };
    let block: Vec<ReferenceRow> = (0..ACROSS * ACROSS)
        .map(|index| {
            let at = Vec2::new((index % ACROSS) as f32, (index / ACROSS) as f32) + 0.5;
            row((at - ACROSS as f32 / 2.0).extend(0.0))
        })
        .collect();
    let place = |offset: Vec3| {
        let mut place = row(offset);
        place.transform.rotation = Quat::IDENTITY.into();
        place
    };
    let near = place(Vec3::Z * -40.0);
    // Next to each other and behind each other, far away.
    let far = (0..200_000).map(|index| {
        let (x, z) = ((index % 100) as f32, (index / 100) as f32);
        place(Vec3::new((x - 49.5) * 40.0, 0.0, -2000.0 - z * 2.0))
    });
    let view = Mat4::perspective_infinite_reverse_rh(0.8, WIDTH as f32 / HEIGHT as f32, 0.1);
    let draw = |places: Vec<ReferenceRow>| {
        let table: Vec<ReferenceRow> = places.iter().chain(&block).copied().collect();
        let mut scene = Scene::new(&device, &queue, drawable, &table, shape.clone());
        scene.in_places = places.len() as u32;
        scene.material = random_material(&registry, 0);
        scene.draw(view, detail)
    };
    let alone = draw(vec![near]);
    let among = draw(std::iter::once(near).chain(far).collect());
    assert_eq!(alone.triangles, 2 * (ACROSS * ACROSS) as u32);
    let far = (among.triangles - alone.triangles) / 2;
    assert!(far > 100_000, "only {far} far references are drawn");
    let differ = |alone: &[u8; 4], among: &[u8; 4]| alone[..3] != [0; 3] && alone != among;
    let differ = (alone.pixels.iter().zip(&among.pixels))
        .filter(|(alone, among)| differ(alone, among))
        .count();
    let covered = covered(&alone);
    eprintln!("{differ} of {covered} pixels differ in front of {far} references");
    assert!(covered > 20_000, "{covered} pixels");
    // Only the border is mixed with what is behind.
    assert!(differ * 50 <= covered, "{differ} of {covered}");
}

/// The workgroups of the culling are wrapped beyond a number of references.
#[test]
fn references_beyond_a_row_of_workgroups_are_drawn_once() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(2.0, 2.0)]);
    let detail = (drawable.detail)(&shape);
    // All but one in the first row and one in the second are behind the camera.
    let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
    row.transform = Similarity {
        rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).into(),
        offset: Vec3::Z * 100.0,
        scale: 1.0,
    };
    let in_a_row = 64 * oneiroi_shaders::WORKGROUPS_PER_ROW as usize;
    let mut rows = vec![row; in_a_row + 1000];
    rows[5].transform.offset = Vec3::X * -1.5;
    rows[in_a_row + 900].transform.offset = Vec3::X * 1.5;
    let mut scene = Scene::new(&device, &queue, drawable, &rows, shape.clone());
    let both = Scene::new(
        &device,
        &queue,
        drawable,
        &[rows[5], rows[in_a_row + 900]],
        shape,
    );
    let view = Mat4::perspective_infinite_reverse_rh(0.8, WIDTH as f32 / HEIGHT as f32, 0.1)
        * Mat4::look_at_rh(Vec3::Z * 9.0, Vec3::ZERO, Vec3::Y);
    let expected = both.draw(view, detail);
    for known in [false, true] {
        scene.known = known;
        let drawn = scene.draw(view, detail);
        assert_eq!(drawn.triangles, expected.triangles, "known: {known}");
        assert!(drawn.pixels == expected.pixels, "known: {known}");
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
    let drawable = registry.drawable(&NurbsPatch::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&spread);
    let detail = (drawable.detail)(&shape);
    let mut row: ReferenceRow = bytemuck::Zeroable::zeroed();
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
    let some = scene.draw(from(Vec3::ZERO, 800.0), detail);
    assert_eq!(some.looked_at, 0);
    assert_eq!(some.triangles, all.triangles);
    // Only one end of it.
    let aside = from(Vec3::X * 40.0, 400.0);
    let end = scene.draw(aside, None);
    let known = scene.draw(aside, detail);
    assert!(0 < end.triangles && end.triangles < all.triangles);
    assert_eq!(known.triangles, end.triangles);
}

/// How far a shape is off with a single step, and that shapes which go around
/// something or from point to point have none.
#[test]
fn only_open_patches_have_a_single_step() {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let single_step_of = |shape: &oneiroi_core::types::TypeInfo, words: &[u32]| {
        (registry.drawable(shape).unwrap().detail)(words)?.single_step()
    };
    let planes = [Plane::new(1.0, 0.5), Plane::new(3.0, 2.0)];
    let found = single_step_of(&Plane::REFERENCES, bytemuck::cast_slice(&planes));
    let longest_line = 3.0;
    let flat = SingleStep {
        error: 0.0,
        longest_line,
    };
    assert_eq!(found, Some(flat));
    // At least as far as the two triangles really are off, at the same
    // place of the patch, and not much further.
    let (patches, _) = NurbsPatch::examples().remove(0);
    for patch in &patches {
        let [a, b, c, d] =
            [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 1.0)].map(|(u, v)| patch.point(u, v).0);
        let mut off = 0.0f32;
        for (i, j) in (0..=16).flat_map(|i| (0..=16).map(move |j| (i, j))) {
            let (u, v) = (i as f32 / 16.0, j as f32 / 16.0);
            let drawn = match u + v <= 1.0 {
                true => a + (c - a) * u + (b - a) * v,
                false => d + (b - d) * (1.0 - u) + (c - d) * (1.0 - v),
            };
            off = off.max(drawn.distance(patch.point(u, v).0));
        }
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(std::slice::from_ref(patch));
        let found = single_step_of(&NurbsPatch::REFERENCES, &words)
            .unwrap()
            .error;
        assert!(
            off <= found && found < 2.5 * off,
            "off by {off}, not by {found}"
        );
    }
    let sphere = [Sphere::new(Vec3::ONE)];
    assert_eq!(
        single_step_of(&Sphere::REFERENCES, bytemuck::cast_slice(&sphere)),
        None
    );
    let (tori, _) = Torus::examples().remove(0);
    assert_eq!(
        single_step_of(&Torus::REFERENCES, bytemuck::cast_slice(&tori)),
        None
    );
}

/// Twigs behind a wall, and cameras in front of it, beside it and back again.
fn behind_a_wall() -> (ReferenceRow, Vec<Mat4>) {
    let mut wall: ReferenceRow = bytemuck::Zeroable::zeroed();
    wall.transform = Similarity {
        rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).into(),
        offset: Vec3::new(0.0, 4.0, 45.0),
        scale: 9.0,
    };
    let perspective = Mat4::perspective_infinite_reverse_rh(0.8, WIDTH as f32 / HEIGHT as f32, 0.1);
    let camera = |x: f32, turned: f32| {
        let eye = Vec3::new(x, 4.0, 50.0);
        let to = eye + Vec3::new(turned, 0.0, -1.0);
        perspective * Mat4::look_at_rh(eye, to, Vec3::Y)
    };
    let cameras = vec![
        // Until it is known that occlusion culling pays.
        camera(0.0, 0.0),
        camera(0.0, 0.0),
        camera(0.0, 0.0),
        camera(0.0, 0.0),
        camera(0.0, 0.0),
        camera(0.0, 0.0),
        // Around the edge of the wall, a bit in every frame.
        camera(0.5, 0.0),
        camera(1.0, 0.0),
        camera(1.5, -0.05),
        camera(0.0, 0.3),
        camera(0.0, 0.0),
        // All at once.
        camera(12.0, 0.0),
        camera(12.4, 0.02),
    ];
    (wall, cameras)
}

/// References which are hidden are not drawn, and nobody can see that: not in the frame in which
/// they come into view either, however they are kept.
#[test]
fn nothing_which_is_hidden_is_missing() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.6, 0.9)]);
    let detail = (drawable.detail)(&shape);
    let (wall, cameras) = behind_a_wall();
    let single = twigs(70_005);
    let (block, _) = placed_twice(90, 810, 1.0);
    let (in_outer, _) = placed_thrice(9, 10, 810, 1.0);
    let worlds: Vec<Affine3A> = (single.iter())
        .map(|row| {
            let at = row.transform;
            Affine3A::from_scale_rotation_translation(
                Vec3::splat(at.scale),
                Quat::from_vec4(at.rotation.into()),
                at.offset,
            )
        })
        .collect();
    for (name, rows, places, outer, known) in [
        ("one by one", &single, 0, 0, false),
        ("in clusters", &single, 0, 0, true),
        ("placed", &single, 0, 0, false),
        ("in a block", &block, 90, 0, true),
        ("in places in places", &in_outer, 10, 9, true),
    ] {
        let mut scene = Scene::new(&device, &queue, drawable, rows, shape.clone());
        (scene.in_places, scene.in_outer, scene.known) = (places, outer, known);
        (scene.wall, scene.quads) = (Some(wall), true);
        if name == "placed" {
            scene.place(&worlds);
        }
        let all = scene.draw_frames(&cameras, detail, None);
        let seen = scene.draw_frames(&cameras, detail, Some(1));
        for (frame, (all, seen)) in all.iter().zip(&seen).enumerate() {
            let pixels = seen.pixels.iter().zip(&all.pixels);
            let differ = pixels.filter(|(a, b)| a != b).count();
            eprintln!(
                "{name}, frame {frame}: {differ} pixels differ, {} of {} triangles first, {:?} hidden",
                seen.triangles, all.triangles, seen.hidden
            );
            // Two which are as deep at a pixel are drawn in any order.
            assert!(
                differ * 1000 <= covered(all),
                "{name}, frame {frame}: {differ} pixels differ"
            );
        }
        // Most is hidden as long as the camera stays.
        assert!(seen[5].triangles * 2 < all[5].triangles, "{name}");
        // And then a lot was left out at first which is seen.
        assert!(seen[11].triangles * 10 < all[11].triangles * 9, "{name}");
        assert!(covered(&all[11]) > 1000, "{name}");
    }
}

/// Where little is hidden all is drawn at once, but for a frame now and then, and where enough
/// is it stays on.
#[test]
fn occlusion_culling_is_only_on_where_it_pays() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let drawable = registry.drawable(&Plane::REFERENCES).unwrap();
    let shape: Vec<u32> = bytemuck::pod_collect_to_vec(&[Plane::new(0.6, 0.9)]);
    let detail = (drawable.detail)(&shape);
    let (wall, cameras) = behind_a_wall();
    let mut scene = Scene::new(&device, &queue, drawable, &twigs(12_000), shape);
    scene.wall = Some(wall);
    let all = scene.draw_frames(&cameras[..1], detail, None)[0].triangles;
    let tested = |pays: u64| {
        let drawn = scene.draw_frames(&[cameras[0]; 80], detail, Some(pays));
        let hidden = drawn.last().unwrap().hidden.unwrap();
        let tested = (0..drawn.len()).filter(|&frame| drawn[frame].triangles != all);
        (tested.collect::<Vec<_>>(), hidden)
    };
    let (always, hidden) = tested(1);
    eprintln!("{hidden} of {all} hidden");
    assert!(hidden > 0 && hidden <= u64::from(all));
    let (rarely, _) = tested(hidden + 1);
    // The frame before each makes what it tests against.
    assert_eq!(rarely, [1, 37, 73]);
    // Two wait for the first count, and one makes depth mips again.
    let expected: Vec<_> = [1].into_iter().chain(4..80).collect();
    assert_eq!(always, expected);
    assert_eq!(tested(hidden).0, expected);
}
