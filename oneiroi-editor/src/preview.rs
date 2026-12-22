//! The displayed node, to orbit around.
//!
//! This is where the graph actually runs: the user interface hands out its
//! graphics device only while it draws, so what the application planned is
//! executed here, on that device, right before it is shown.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

use glam::{Vec2, Vec3};
use iced::{
    Event, Rectangle, mouse,
    widget::shader::{self, Action, Pipeline, Primitive},
};
use oneiroi_core::{
    material::{
        BAKED_ORDER, BakeDomain, BakePlan, Generated, MaterialSettings, baked_material,
        default_baked_material, default_material, standard_material,
    },
    node::{NodeRegistry, Topology},
    shader::LodColors,
};
use oneiroi_wgpu::{
    AutoDetail, DetailBudget, DrawStage, DrawView, Instanced, MeshData, MeshPreview, PipelineCache,
    Scattered, ViewMaterial, ViewRun,
    bake::{BakeMaterial, Baker},
    images::ImageId,
    light::{Environment, Equirect, HDR_FORMAT, SHADOW_SIZE, Sky, SunShadow, Tonemapper, read_hdr},
    orbit::OrbitCamera,
};

use crate::document::{Drawn, Session, Shown};
use crate::textures::Textures;

/// How finely surfaces are drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    /// Every step along a surface is about this long on screen, in pixels.
    /// The finer it is, the more triangles everything gets.
    Pixels(f32),
    /// As fine as this many triangles allow, whatever is in view.
    Triangles(u32),
}

/// How many frames are drawn after something changed, for a budget of
/// triangles to find its detail. Triangles are counted a frame or two
/// late, and the detail only changes by a little every frame.
const SETTLE_FRAMES: u32 = 30;

/// How many steps every piece of a line is drawn with.
const LINE_STEPS: u32 = 64;

/// How many copies on points the preview draws at most, a row for each
/// group of their shape: 40 bytes each.
const SCATTER_BUDGET: u32 = 1 << 18;

/// How many pixels apart points on a surface are where they fade out.
const SCATTER_FADE: f32 = 6.0;

/// A patch of a surface gets at most `2^MAX_LEVEL` steps along a side.
const MAX_LEVEL: u32 = 6;

/// How long a step of a surface is in the sun's shadow map, in its texels:
/// coarser than on screen, since a shadow is blurred over a few anyway.
const SHADOW_PIXELS: f32 = 8.0;

/// Shows what a [`Session`] shows. Drag with the middle mouse button to
/// orbit, scroll to zoom.
#[derive(Clone)]
pub struct Preview {
    pub session: Arc<Mutex<Session>>,
    /// The camera is aimed at what is shown again whenever this changes.
    pub frame: u64,
    /// How finely surfaces are drawn.
    pub detail: Detail,
    /// How surfaces are coloured: by how fine a patch is drawn, or by the
    /// meshlet it is drawn in.
    pub colors: LodColors,
    /// Turned this far around what it looks at and brought this much
    /// closer (a share of the distance), on top of where the camera is:
    /// how the run of `ONEIROI_PROFILE=script` orbits.
    pub orbit: Option<(f32, f32)>,
}

pub struct CameraState {
    camera: OrbitCamera,
    last_cursor: Vec2,
    /// The [`Preview::frame`] the camera was last aimed for.
    framed: Option<u64>,
}

impl Default for CameraState {
    fn default() -> Self {
        let mut camera = OrbitCamera::default();
        camera.yaw_pitch_delta(0.6, -0.35);
        Self {
            camera,
            last_cursor: Vec2::ZERO,
            framed: None,
        }
    }
}

impl Preview {
    /// The camera to take on where `state` was not aimed for the current
    /// request: the one aimed for it, once drawing has found out where to
    /// aim. A preview which is new while the request is answered
    /// already, as when its pane moves into another window, goes on where
    /// the last one drew from instead of aiming again.
    fn aim(&self, state: &CameraState) -> Option<OrbitCamera> {
        let session = self.session.lock().unwrap();
        let (request, aimed) = session.framed?;
        if request != self.frame {
            return None;
        }
        match state.framed {
            None => Some(session.camera.unwrap_or(aimed)),
            Some(_) => Some(aimed),
        }
    }
}

impl<Message> shader::Program<Message> for Preview {
    type State = CameraState;
    type Primitive = Shot;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let budget = matches!(self.detail, Detail::Triangles(_));
        if let Event::Window(iced::window::Event::RedrawRequested(at)) = event {
            let mut session = self.session.lock().unwrap();
            // Where the frame starts, for the performance monitor.
            session.times.redraw(*at);
            // Draw again while the detail of a budget is not found yet.
            if budget && session.settling > 0 {
                session.settling -= 1;
                return Some(Action::request_redraw());
            }
            if session.baking {
                return Some(Action::request_redraw());
            }
            return None;
        }
        // Whatever moves the camera changes how many triangles it takes.
        if budget && matches!(event, Event::Mouse(_)) && cursor.position_in(bounds).is_some() {
            self.session.lock().unwrap().settling = SETTLE_FRAMES;
        }
        if state.framed != Some(self.frame)
            && let Some(camera) = self.aim(state)
        {
            let dragging = state.camera.dragging();
            state.camera = camera;
            state.camera.set_dragging(dragging);
            state.framed = Some(self.frame);
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
                let position = cursor.position_in(bounds)?;
                state.camera.set_dragging(true);
                state.last_cursor = Vec2::new(position.x, position.y);
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle)) => {
                state.camera.set_dragging(false);
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.camera.dragging() => {
                let position = cursor.position_in(bounds)?;
                let position = Vec2::new(position.x, position.y);
                let delta = (position - state.last_cursor) * 0.005;
                state.last_cursor = position;
                state.camera.yaw_pitch_delta(delta.x, delta.y);
                Some(Action::request_redraw())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let amount = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => y * 0.02,
                };
                // Steps which get smaller the closer the camera is.
                let distance = (state.camera.position() - state.camera.target()).length();
                state.camera.radius_delta(amount * distance * 0.1);
                Some(Action::request_redraw().and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        // Where to aim is only known once things ran, which is while
        // drawing. Until then the request is passed along.
        let (camera, frame) = if state.framed == Some(self.frame) {
            (state.camera, None)
        } else {
            match self.aim(state) {
                Some(camera) => (camera, None),
                None => (state.camera, Some(self.frame)),
            }
        };
        let mut camera = camera;
        if let Some((yaw, closer)) = self.orbit {
            let distance = (camera.position() - camera.target()).length();
            camera.yaw_pitch_delta(yaw, 0.0);
            camera.radius_delta(distance * closer);
        }
        // Gizmos are drawn over the preview with the same camera.
        self.session.lock().unwrap().camera = Some(camera);
        Shot {
            session: self.session.clone(),
            camera,
            frame,
            detail: self.detail,
            colors: self.colors,
        }
    }
}

/// One frame of the preview.
pub struct Shot {
    session: Arc<Mutex<Session>>,
    camera: OrbitCamera,
    /// A request to aim the camera which nobody answered yet.
    frame: Option<u64>,
    detail: Detail,
    colors: LodColors,
}

impl std::fmt::Debug for Shot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shot")
            .field("camera", &self.camera)
            .finish()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Drawing {
    Nothing,
    /// Straight from the store, by the [`DrawStage`].
    Value,
    Mesh,
}

/// Where compiled pipelines are kept between runs: the cache directory of
/// the user, or `ONEIROI_PIPELINE_CACHE` if it is set.
fn pipeline_cache_dir() -> Option<std::path::PathBuf> {
    use std::{env::var_os, path::PathBuf};
    if let Some(dir) = var_os("ONEIROI_PIPELINE_CACHE") {
        return Some(dir.into());
    }
    let base = if cfg!(target_os = "windows") {
        var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    } else {
        var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    };
    base.map(|base| base.join("oneiroi").join("pipelines"))
}

/// Reads the image of the light around which `ONEIROI_ENVIRONMENT` names,
/// a Radiance `.hdr` file, on a thread of its own. Without one the preview
/// is lit by the default sky.
fn load_environment() -> Option<JoinHandle<Result<Equirect, String>>> {
    let path = std::path::PathBuf::from(std::env::var_os("ONEIROI_ENVIRONMENT")?);
    Some(std::thread::spawn(move || {
        std::fs::read(&path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| read_hdr(&bytes).map_err(|error| error.to_string()))
            .map_err(|error| format!("could not read {}: {error}", path.display()))
    }))
}

/// How much brighter than it is stored an image of the light around is
/// drawn, before the exposure of 9.7 EV: `ONEIROI_ENVIRONMENT_INTENSITY`,
/// 1000 unless it says otherwise, about what Bevy's examples use.
fn environment_intensity() -> f32 {
    std::env::var("ONEIROI_ENVIRONMENT_INTENSITY")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1000.0)
}

pub struct PreviewPipeline {
    stage: DrawStage,
    mesh: MeshPreview,
    /// The sky behind what is drawn, and what brings its light to the
    /// screen: everything is drawn into light first.
    tonemapper: Tonemapper,
    environment: Environment,
    /// An image of the light around being read on another thread, which
    /// replaces the sky once it is there.
    loading: Option<JoinHandle<Result<Equirect, String>>>,
    drawing: Drawing,
    /// The generation of the session the mesh was uploaded for.
    uploaded: Option<u64>,
    /// Where the widget is, in pixels of the target.
    bounds: (f32, f32, f32, f32),
    /// The light everything is drawn into, of the size of the widget.
    hdr: Option<iced::wgpu::TextureView>,
    /// Finds the detail of a budget of triangles, if there is one.
    budget: DetailBudget,
    /// The images materials read.
    textures: Textures,
    /// Bakes materials which can be, see [`Bakes`].
    bakes: Bakes,
}

/// What became of the materials of the session which can be baked.
#[derive(Default)]
struct Bakes {
    baker: Option<Baker>,
    /// By the index of the material in the session.
    states: Vec<BakeState>,
    /// The shader of baked materials, by settings and what they are drawn
    /// by.
    shaders: Vec<((MaterialSettings, BakeDomain), Generated)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BakeState {
    /// Drawn with a shader of its own: it can not be baked, or there is no
    /// room for it.
    Live,
    /// Drawn with the default material until it is baked.
    Waiting,
    /// Baked from what `print` says: its constants and images.
    Baked { ids: [ImageId; 3], print: u64 },
}

impl Bakes {
    /// Bakes every material of `session` which can be and has room, again
    /// where what it is made from changed, or everything where `images`
    /// changed.
    fn update(
        &mut self,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        stage: &mut DrawStage,
        textures: &mut Textures,
        session: &mut Session,
        images_changed: bool,
    ) {
        let baker = self.baker.get_or_insert_with(|| Baker::new(device));
        let wanted: Vec<(u64, BakePlan)> = session
            .materials
            .iter()
            .enumerate()
            .filter_map(|(index, material)| Some((index as u64, material.as_ref()?.bake?)))
            .collect();
        let images = stage.images(device, queue);
        let room = baker.admit(images, &wanted);
        self.states.resize(session.materials.len(), BakeState::Live);
        self.states.truncate(session.materials.len());
        for (index, material) in session.materials.iter().enumerate() {
            if material
                .as_ref()
                .is_none_or(|material| material.bake.is_none())
            {
                self.states[index] = BakeState::Live;
            }
        }
        let mut todo = Vec::new();
        for ((key, _), room) in wanted.iter().zip(room) {
            let index = *key as usize;
            if !room {
                self.states[index] = BakeState::Live;
                continue;
            }
            let Some((material, constants)) = session.material(index as u32) else {
                continue;
            };
            if baker.is_broken(material.structure) {
                self.states[index] = BakeState::Live;
                continue;
            }
            let ids = textures.ids(&material.textures);
            let mut hasher = DefaultHasher::new();
            (material.structure, &material.constants, &ids, material.bake).hash(&mut hasher);
            let print = hasher.finish();
            match self.states[index] {
                BakeState::Baked { print: baked, .. } if baked == print && !images_changed => {}
                BakeState::Baked { .. } => todo.push((index, print, material, constants, ids)),
                BakeState::Live | BakeState::Waiting => {
                    self.states[index] = BakeState::Waiting;
                    todo.push((index, print, material, constants, ids));
                }
            }
        }
        if todo.is_empty() {
            session.baking = false;
            return;
        }
        let bakes: Vec<BakeMaterial<'_>> = todo
            .iter()
            .map(|(index, _, material, constants, ids)| BakeMaterial {
                key: *index as u64,
                wgsl: &material.wgsl,
                structure: material.structure,
                plan: material.bake.expect("only those which can be"),
                constants,
                images: ids,
            })
            .collect();
        let images = stage.images(device, queue);
        let baked = baker.bake(device, queue, images, &bakes);
        for ((index, print, material, ..), baked) in todo.iter().zip(baked) {
            self.states[*index] = match baked {
                Some(ids) => BakeState::Baked {
                    ids: BAKED_ORDER.map(|image| ids[image as usize]),
                    print: *print,
                },
                None if baker.is_broken(material.structure) => BakeState::Live,
                None => self.states[*index],
            };
        }
        let errors = baker.take_errors();
        drop(bakes);
        drop(todo);
        session.image_errors.extend(errors);
        session.baking = self.states.contains(&BakeState::Waiting);
    }

    /// The shader of baked materials of `settings` drawn by `domain`.
    fn shader(&mut self, settings: MaterialSettings, domain: BakeDomain) -> &Generated {
        let at = match self
            .shaders
            .iter()
            .position(|(of, _)| *of == (settings, domain))
        {
            Some(at) => at,
            None => {
                self.shaders
                    .push(((settings, domain), baked_material(&settings, domain)));
                self.shaders.len() - 1
            }
        };
        &self.shaders[at].1
    }
}

impl Pipeline for PreviewPipeline {
    fn new(
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        format: iced::wgpu::TextureFormat,
    ) -> Self {
        let environment = Environment::new(device, queue, &Sky::default());
        let mut stage = DrawStage::new(device, HDR_FORMAT);
        stage.use_environment(environment.clone());
        Self {
            stage,
            mesh: MeshPreview::new(device, HDR_FORMAT),
            tonemapper: Tonemapper::new(device, queue, format),
            environment,
            loading: load_environment(),
            drawing: Drawing::Nothing,
            uploaded: None,
            bounds: (0.0, 0.0, 1.0, 1.0),
            hdr: None,
            budget: DetailBudget::new(0, 8.0),
            textures: Textures::new(),
            bakes: Bakes::default(),
        }
    }
}

impl Primitive for Shot {
    type Pipeline = PreviewPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        bounds: &Rectangle,
        viewport: &shader::Viewport,
    ) {
        // How long this takes, for the performance monitor.
        let start = self.session.lock().unwrap().times.begin();
        self.prepare_frame(pipeline, device, queue, bounds, viewport);
        self.session.lock().unwrap().times.end(start);
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut iced::wgpu::CommandEncoder,
        target: &iced::wgpu::TextureView,
        _clip_bounds: &Rectangle<u32>,
    ) {
        // Into light over the sky, then to the screen.
        pipeline.tonemapper.draw_sky(encoder);
        if let Some(hdr) = &pipeline.hdr {
            match pipeline.drawing {
                Drawing::Nothing => {}
                Drawing::Value => pipeline.stage.render_all(encoder, hdr, None),
                Drawing::Mesh => pipeline.mesh.render(encoder, hdr, None),
            }
        }
        pipeline
            .tonemapper
            .resolve(encoder, target, Some(pipeline.bounds));
        // The frame is recorded; what is left is submitting and presenting.
        self.session.lock().unwrap().times.drawn();
    }
}

impl Shot {
    /// Runs what is planned and prepares the views which show it.
    fn prepare_frame(
        &self,
        pipeline: &mut PreviewPipeline,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        bounds: &Rectangle,
        viewport: &shader::Viewport,
    ) {
        let _span = crate::profile::span("prepare");
        frame_interval();
        let mut session = self.session.lock().unwrap();
        let session = &mut *session;

        // From here on the graph runs on the device the interface draws with.
        // Every kernel and shader there is gets compiled on threads of their
        // own right away, so that no graph waits for them when it is loaded.
        if session.engine_mut().executor().gpu().is_none() {
            let executor = session.engine_mut().executor_mut();
            executor.attach(device.clone(), queue.clone());
            let gpu = executor.gpu_mut().expect("it was just attached");
            let mut registry = NodeRegistry::new();
            oneiroi_nodes::register(&mut registry);
            if let Some(cache) =
                pipeline_cache_dir().and_then(|dir| PipelineCache::open(device, &dir))
            {
                gpu.use_pipeline_cache(cache.clone());
                pipeline.stage.use_pipeline_cache(cache);
            }
            let _span = crate::profile::span("prepare.start compiling");
            crate::profile::mark(format!("device attached: {:?}", device.adapter_info()));
            gpu.compile_in_background(registry.iter());
            pipeline
                .stage
                .compile_in_background(device, registry.drawables());
            // The materials most surfaces are drawn with: the default one and
            // every Standard Material of the usual settings.
            let default = default_material();
            let standard = standard_material(&MaterialSettings::default());
            let tiled = baked_material(&MaterialSettings::default(), BakeDomain::Meters);
            pipeline.stage.compile_materials_in_background(
                device,
                registry.drawables(),
                &[
                    (default.wgsl.clone(), default.structure, default.settings, 0),
                    (
                        standard.wgsl,
                        standard.structure,
                        MaterialSettings::default(),
                        0,
                    ),
                    (
                        default_baked_material().wgsl.clone(),
                        default_baked_material().structure,
                        MaterialSettings::default(),
                        default_baked_material().textures.len() as u32,
                    ),
                    (
                        tiled.wgsl,
                        tiled.structure,
                        MaterialSettings::default(),
                        tiled.textures.len() as u32,
                    ),
                ],
            );
        }
        compiled(session, &pipeline.stage);
        {
            let _span = crate::profile::span("prepare.run");
            session.run();
        }

        // The image of the light around, once it is read.
        if pipeline
            .loading
            .as_ref()
            .is_some_and(|loading| loading.is_finished())
            && let Some(loading) = pipeline.loading.take()
        {
            let loaded = loading
                .join()
                .unwrap_or_else(|_| Err("reading the environment panicked".into()));
            match loaded {
                Ok(image) => {
                    let environment =
                        Environment::from_equirect(device, queue, &image, environment_intensity());
                    pipeline.stage.use_environment(environment.clone());
                    pipeline.environment = environment;
                }
                Err(error) => eprintln!("oneiroi: {error}"),
            }
        }

        let mut camera = self.camera;
        if let Some(request) = self.frame
            && let Some((center, radius)) = session.bounds()
        {
            camera.frame(center, (radius * 3.0).max(0.1));
            session.framed = Some((request, camera));
        }

        let scale = viewport.scale_factor();
        pipeline.bounds = (
            bounds.x * scale,
            bounds.y * scale,
            bounds.width * scale,
            bounds.height * scale,
        );
        // Drawn into light of the size of the widget, which the tonemapper
        // brings to where the widget is.
        let size = (
            (pipeline.bounds.2.round() as u32).max(1),
            (pipeline.bounds.3.round() as u32).max(1),
        );
        pipeline.hdr = Some(pipeline.tonemapper.hdr(device, size));
        let view_projection = camera.view_projection(bounds.width / bounds.height.max(1.0));
        pipeline
            .tonemapper
            .prepare_sky(device, queue, &pipeline.environment, view_projection);
        let view = DrawView {
            view_projection,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: LINE_STEPS,
            sides: 1,
            // A surface gets as much detail as there is to see of it.
            auto: Some(AutoDetail {
                pixels: match self.detail {
                    Detail::Pixels(pixels) => pixels,
                    Detail::Triangles(triangles) => {
                        pipeline.budget.triangles = triangles;
                        pipeline.budget.pixels()
                    }
                },
                max_level: MAX_LEVEL,
                viewport: (pipeline.bounds.2, pipeline.bounds.3),
                colors: self.colors,
                count: true,
            }),
        };

        // Images decoded since the last frame, in place of their checker
        // or of what their file was before it was saved again.
        let images = pipeline.stage.images(device, queue);
        let images_changed = pipeline.textures.update(images, device, queue);
        if images_changed {
            session.image_errors = pipeline.textures.errors().map(Into::into).collect();
        }

        pipeline.drawing = Drawing::Nothing;
        let _span = crate::profile::span("prepare.views");
        match session.shown() {
            Shown::Nothing => {}
            Shown::Drawn(drawn) => {
                // Every value into a view of its own, all seen the same way.
                pipeline.stage.clear();
                // What the CPU wrote and the kernels recorded is handed over
                // once, before any view reads it.
                {
                    let (store, executor) = session.engine_mut().parts_mut();
                    let Some(gpu) = executor.gpu_mut() else {
                        return;
                    };
                    let _span = crate::profile::span("views.sync");
                    gpu.sync(store);
                }
                // Materials which can be baked are, before anything is drawn
                // with them: again whenever their values or images changed.
                {
                    let _span = crate::profile::span("views.bake");
                    pipeline.bakes.update(
                        device,
                        queue,
                        &mut pipeline.stage,
                        &mut pipeline.textures,
                        session,
                        images_changed,
                    );
                }
                let mut counted = Some(0);
                let mut turned_away = Some(0);
                // The sun casts the shadows of every surface, each drawn
                // into its shadow map in a view of its own after the views
                // of the camera. Copies on points cast none yet.
                let sky = *pipeline.environment.sky();
                let shadow = session
                    .bounds()
                    .filter(|_| sky.sun_illuminance > 0.0)
                    .map(|(center, radius)| SunShadow::around(&sky, center, radius));
                pipeline.stage.cast_shadows(shadow);
                let shadow_view = shadow.map(|shadow| DrawView {
                    view_projection: shadow.view_projection,
                    rings: 1,
                    auto: view.auto.map(|auto| AutoDetail {
                        pixels: SHADOW_PIXELS,
                        viewport: (SHADOW_SIZE as f32, SHADOW_SIZE as f32),
                        colors: LodColors::Shaded,
                        count: false,
                        ..auto
                    }),
                    ..view
                });
                // Runs of a joined value, next to each other in the same
                // page, are drawn in one view: a draw for every shader of
                // their materials.
                let spans = {
                    let store = session.engine_mut().parts_mut().0;
                    runs_of(&drawn, |key| store.get(key))
                };
                let shown = spans.len();
                let casting = shadow_view.iter().flat_map(|_| {
                    spans.iter().enumerate().filter_map(|(index, span)| {
                        let drawn = drawn[span.start];
                        let casts =
                            drawn.drawable.topology == Topology::Surface && drawn.source.is_none();
                        casts.then_some((shown + index, span.clone(), true))
                    })
                });
                let views = spans
                    .iter()
                    .enumerate()
                    .map(|(index, span)| (index, span.clone(), false))
                    .chain(casting);
                for (index, span, casts) in views {
                    let Drawn {
                        key,
                        drawable,
                        shape,
                        source,
                        ..
                    } = drawn[span.start];
                    pipeline.stage.shadow_view(index, casts);
                    let (view, size) = match (casts, shadow_view) {
                        (true, Some(shadow_view)) => (shadow_view, (SHADOW_SIZE, SHADOW_SIZE)),
                        _ => (view, size),
                    };
                    // What is known of the shape of instances, which the GPU
                    // culls them with.
                    let summary = {
                        let _span = crate::profile::span("views.shape_summary");
                        shape
                            .and_then(|(elements, groups)| {
                                session.shape_summary(&drawable, elements, groups)
                            })
                            .cloned()
                    };
                    // The materials of the runs, each with its constants
                    // wherever they are.
                    let materials: Vec<Option<RunMaterial>> = drawn[span.clone()]
                        .iter()
                        .map(|drawn| {
                            run_material(
                                &mut pipeline.bakes,
                                &mut pipeline.textures,
                                session,
                                drawn,
                            )
                        })
                        .collect();
                    let constants: Vec<Vec<_>> = materials
                        .iter()
                        .map(|material| {
                            material.as_ref().map_or_else(Vec::new, |material| {
                                material
                                    .constants
                                    .iter()
                                    .map(|(buffer, handle)| (buffer, *handle))
                                    .collect()
                            })
                        })
                        .collect();
                    match &materials[..] {
                        [material] => pipeline.stage.use_material(
                            index,
                            material.as_ref().map(|material| ViewMaterial {
                                constants: &constants[0],
                                ..material.view()
                            }),
                        ),
                        _ => {
                            let store = session.engine_mut().parts_mut().0;
                            let start = store.get(key).map_or(0, |handle| handle.offset);
                            let runs: Vec<ViewRun> = drawn[span.clone()]
                                .iter()
                                .zip(&materials)
                                .zip(&constants)
                                .map(|((run, material), constants)| ViewRun {
                                    first: store.get(run.key).map_or(0, |handle| {
                                        (handle.offset - start) / drawable.ty.words
                                    }),
                                    material: material.as_ref().map(|material| ViewMaterial {
                                        constants,
                                        ..material.view()
                                    }),
                                })
                                .collect();
                            pipeline.stage.use_runs(index, &runs);
                        }
                    }

                    let (store, executor) = session.engine_mut().parts_mut();
                    let Some(gpu) = executor.gpu() else {
                        return;
                    };
                    let _span = crate::profile::span("views.prepare_view");
                    let mut view = view;
                    if drawable.topology == Topology::Line {
                        view.color = Vec3::new(1.0, 0.75, 0.3);
                    }
                    match shape {
                        None => {
                            // All runs of the span, from the first to the end
                            // of the last.
                            let handle = store.get(key).map(|handle| {
                                let last = store.get(drawn[span.end - 1].key).unwrap_or(handle);
                                oneiroi_core::store::Handle {
                                    len: last.offset + last.len - handle.offset,
                                    ..handle
                                }
                            });
                            if let Some(handle) = handle
                                && let Some(page) = gpu.page(handle.page)
                            {
                                pipeline.stage.prepare_view(
                                    index, device, queue, size, &drawable, page, handle, &view,
                                );
                                pipeline.drawing = Drawing::Value;
                            }
                        }
                        Some((elements, groups)) if source.is_some() => {
                            let handles = (store.get(key), store.get(elements), store.get(groups));
                            if let (Some(points), Some(elements), Some(groups), Some(summary)) =
                                (handles.0, handles.1, handles.2, &summary)
                                && let (Some(points_page), Some(page)) =
                                    (gpu.page(points.page), gpu.page(elements.page))
                                && let Some(source) = &source
                            {
                                let groups_page = gpu.page(groups.page).unwrap_or(points_page);
                                let scattered = Scattered {
                                    source,
                                    elements: (points_page, points),
                                    groups: (groups_page, groups),
                                    spheres: &summary.spheres,
                                    shape_elements: summary.elements,
                                    slots: summary.slots,
                                    budget: SCATTER_BUDGET,
                                    fade: SCATTER_FADE,
                                    min_pixels: 1.0,
                                };
                                pipeline.stage.prepare_scattered_view(
                                    index, device, queue, size, &drawable, page, elements,
                                    scattered, &view,
                                );
                                pipeline.drawing = Drawing::Value;
                            }
                        }
                        Some((elements, groups)) => {
                            let handles = (store.get(key), store.get(elements), store.get(groups));
                            if let (Some(rows), Some(elements), Some(groups), Some(summary)) =
                                (handles.0, handles.1, handles.2, &summary)
                                && let (Some(rows_page), Some(page)) =
                                    (gpu.page(rows.page), gpu.page(elements.page))
                            {
                                // Offsets which are empty may live in no page,
                                // nothing reads them then.
                                let groups_page = gpu.page(groups.page).unwrap_or(rows_page);
                                let instanced = Instanced {
                                    rows: (rows_page, rows),
                                    groups: (groups_page, groups),
                                    spheres: &summary.spheres,
                                    elements: summary.elements,
                                    slots: summary.slots,
                                    // Smaller than a pixel across is too small
                                    // to see.
                                    min_pixels: 1.0,
                                };
                                pipeline.stage.prepare_instances_view(
                                    index, device, queue, size, &drawable, page, elements,
                                    instanced, &view,
                                );
                                pipeline.drawing = Drawing::Value;
                            }
                        }
                    }
                    // What was counted arrives a few frames later, for every
                    // surface which is drawn.
                    if drawable.topology == Topology::Surface && !casts {
                        counted = counted
                            .zip(pipeline.stage.triangles(index))
                            .map(|(a, b)| a + b);
                        turned_away = turned_away
                            .zip(pipeline.stage.turned_away(index))
                            .map(|(a, b)| a + b);
                    }
                }

                session.drawn_with = Some(match pipeline.stage.uses_mesh_shaders() {
                    true => "mesh shaders",
                    false => "vertex shaders",
                });

                // The budget adjusts the detail a little every time.
                let surfaces = drawn
                    .iter()
                    .any(|drawn| drawn.drawable.topology == Topology::Surface);
                session.triangles = counted.filter(|_| surfaces);
                session.turned_away = turned_away.filter(|_| surfaces);
                if let (Detail::Triangles(_), Some(triangles)) = (self.detail, session.triangles) {
                    pipeline.budget.update(triangles);
                    if !pipeline.budget.settled(triangles) {
                        session.settling = session.settling.max(SETTLE_FRAMES / 3);
                    }
                }
            }
            Shown::Mesh { .. } => {
                if pipeline.uploaded != Some(session.generation()) {
                    pipeline.uploaded = Some(session.generation());
                    let mesh = session.mesh();
                    let mesh = mesh.as_ref().map(|mesh| MeshData {
                        positions: &mesh.positions,
                        normals: mesh.normals.as_deref(),
                        indices: &mesh.indices,
                    });
                    pipeline.mesh.set_mesh(device, queue, mesh);
                }
                pipeline
                    .mesh
                    .prepare(device, queue, size, view.view_projection, view.light);
                pipeline.drawing = Drawing::Mesh;
            }
        }
    }
}

/// The material of a run, owned, for [`ViewMaterial`].
struct RunMaterial {
    wgsl: Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    constants: Vec<(iced::wgpu::Buffer, oneiroi_core::store::Handle)>,
    images: Vec<ImageId>,
}

impl RunMaterial {
    fn view(&self) -> ViewMaterial<'_> {
        ViewMaterial {
            wgsl: &self.wgsl,
            structure: self.structure,
            settings: self.settings,
            constants: &[],
            images: &self.images,
        }
    }
}

/// What `drawn` is drawn with: its material, baked if it is, the default
/// one while its bake is waiting, and for a surface without a material of
/// its own the default one, like everything else.
fn run_material(
    bakes: &mut Bakes,
    textures: &mut Textures,
    session: &Session,
    drawn: &Drawn,
) -> Option<RunMaterial> {
    let material_index = drawn.material;
    let bake = material_index
        .and_then(|material| bakes.states.get(material as usize))
        .copied()
        .unwrap_or(BakeState::Live);
    let material = material_index.and_then(|material| session.material(material));
    let default = default_material();
    let images = match (&material, bake) {
        (_, BakeState::Baked { ids, .. }) => ids.to_vec(),
        (Some((material, _)), _) => textures.ids(&material.textures),
        (None, _) => Vec::new(),
    };
    let plain = |images: Vec<ImageId>| RunMaterial {
        wgsl: default.wgsl.clone(),
        structure: default.structure,
        settings: default.settings,
        constants: Vec::new(),
        images,
    };
    match (material, bake) {
        (Some((material, _)), BakeState::Baked { .. }) => {
            let domain = material
                .bake
                .map_or(BakeDomain::SurfaceUv, |plan| plan.domain);
            let baked = bakes.shader(material.settings, domain).clone();
            // A baked tile reads one constant, the period of its tile,
            // which the baker keeps.
            let period = match material_index {
                Some(key) if !baked.constants.is_empty() => bakes
                    .baker
                    .as_ref()
                    .and_then(|baker| baker.period(u64::from(key))),
                _ => None,
            };
            Some(RunMaterial {
                wgsl: baked.wgsl.clone(),
                structure: baked.structure,
                settings: material.settings,
                constants: period.into_iter().collect(),
                images,
            })
        }
        (Some(_), BakeState::Waiting) => Some(plain(Vec::new())),
        (Some((material, constants)), BakeState::Live) => Some(RunMaterial {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants: constants
                .into_iter()
                .map(|(buffer, handle)| (buffer.clone(), handle))
                .collect(),
            images,
        }),
        (None, _) if drawn.drawable.topology == Topology::Surface => Some(plain(Vec::new())),
        (None, _) => None,
    }
}

/// The views `drawn` is drawn in: runs of a surface next to each other in
/// the same page, of one value which was joined, share a view; anything
/// else has a view of its own. `handle` says where a value is.
pub(crate) fn runs_of(
    drawn: &[Drawn],
    handle: impl Fn(oneiroi_core::store::ContentKey) -> Option<oneiroi_core::store::Handle>,
) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut start = 0;
    for at in 1..=drawn.len() {
        let joins = at < drawn.len() && {
            let (before, next) = (&drawn[at - 1], &drawn[at]);
            let alone = |drawn: &Drawn| {
                drawn.shape.is_some()
                    || drawn.source.is_some()
                    || drawn.drawable.topology != Topology::Surface
            };
            !alone(before)
                && !alone(next)
                && before.drawable.ty.name == next.drawable.ty.name
                && match (handle(before.key), handle(next.key)) {
                    (Some(a), Some(b)) => a.page == b.page && a.offset + a.len == b.offset,
                    _ => false,
                }
        };
        if !joins {
            spans.push(start..at);
            start = at;
        }
    }
    spans
}

/// Records the time between two frames of the preview.
fn frame_interval() {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !crate::profile::enabled() {
        return;
    }
    let now = Instant::now();
    if let Some(last) = LAST.lock().unwrap().replace(now) {
        crate::profile::record("frame interval", now - last);
    }
}

/// Marks when kernels and shaders are done compiling.
fn compiled(session: &mut Session, stage: &DrawStage) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static DONE: AtomicU8 = AtomicU8::new(0);
    if !crate::profile::enabled() || DONE.load(Ordering::Relaxed) == 3 {
        return;
    }
    let kernels = session
        .engine_mut()
        .executor()
        .gpu()
        .is_some_and(|gpu| !gpu.compiling());
    let shaders = !stage.compiling();
    let done = kernels as u8 | (shaders as u8) << 1;
    let before = DONE.fetch_or(done, Ordering::Relaxed);
    if done & 1 != 0 && before & 1 == 0 {
        crate::profile::mark("kernels compiled");
    }
    if done & 2 != 0 && before & 2 == 0 {
        crate::profile::mark(format!(
            "shaders compiled, mesh shaders: {}",
            stage.uses_mesh_shaders()
        ));
    }
}

#[cfg(test)]
mod meadow_bench {
    //! Temporary: how long frames of the example meadow take, drawn the way
    //! the editor draws them, on a device like the one of iced.
    //!
    //! `cargo test --release -p oneiroi-editor --lib meadow_bench -- --ignored --nocapture`

    use std::{
        collections::BTreeMap,
        time::{Duration, Instant},
    };

    use iced::wgpu;

    use super::*;
    use crate::document::Document;

    fn device() -> (wgpu::Device, wgpu::Queue, wgpu::AdapterInfo) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("a Vulkan adapter");
        let wanted = wgpu::Features::EXPERIMENTAL_MESH_SHADER
            | oneiroi_wgpu::FEATURES
            | oneiroi_wgpu::images::IMAGE_FEATURES
            | wgpu::Features::PIPELINE_CACHE
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        let limits = adapter.limits();
        let descriptor = wgpu::DeviceDescriptor {
            required_features: adapter.features() & wanted,
            required_limits: wgpu::Limits {
                max_bind_groups: 2,
                max_non_sampler_bindings: 2048,
                max_binding_array_elements_per_shader_stage: limits
                    .max_binding_array_elements_per_shader_stage,
                max_task_workgroup_total_count: limits.max_task_workgroup_total_count,
                max_task_workgroups_per_dimension: limits.max_task_workgroups_per_dimension,
                max_mesh_workgroup_total_count: limits.max_mesh_workgroup_total_count,
                max_mesh_workgroups_per_dimension: limits.max_mesh_workgroups_per_dimension,
                max_task_invocations_per_workgroup: limits.max_task_invocations_per_workgroup,
                max_task_invocations_per_dimension: limits.max_task_invocations_per_dimension,
                max_mesh_invocations_per_workgroup: limits.max_mesh_invocations_per_workgroup,
                max_mesh_invocations_per_dimension: limits.max_mesh_invocations_per_dimension,
                max_task_payload_size: limits.max_task_payload_size,
                max_mesh_output_vertices: limits.max_mesh_output_vertices,
                max_mesh_output_primitives: limits.max_mesh_output_primitives,
                max_mesh_output_layers: limits.max_mesh_output_layers,
                max_mesh_multiview_view_count: limits.max_mesh_multiview_view_count,
                ..wgpu::Limits::default()
            },
            // SAFETY: the editor draws with mesh shaders as well.
            experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
        (device, queue, adapter.get_info())
    }

    /// What one frame took.
    struct Frame {
        /// Evaluating and preparing, recording and submitting.
        cpu: Duration,
        /// From the first to the last command of the frame.
        gpu: Duration,
        /// Until the device was done.
        wall: Duration,
        passes: Vec<(&'static str, Duration)>,
    }

    struct Bench {
        device: wgpu::Device,
        queue: wgpu::Queue,
        pipeline: PreviewPipeline,
        session: Arc<Mutex<Session>>,
        queries: wgpu::QuerySet,
        resolved: wgpu::Buffer,
        read: wgpu::Buffer,
    }

    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    impl Bench {
        fn frame(&mut self, camera: OrbitCamera, pixels: f32, target: &wgpu::Texture) -> Frame {
            let size = (target.width(), target.height());
            let view = target.create_view(&Default::default());
            let shot = Shot {
                session: self.session.clone(),
                camera,
                frame: None,
                detail: Detail::Pixels(pixels),
                colors: LodColors::Shaded,
            };
            let viewport = shader::Viewport::with_physical_size(
                iced::Size::new(size.0, size.1),
                Default::default(),
            );
            let bounds = Rectangle::with_size(iced::Size::new(size.0 as f32, size.1 as f32));
            let start = Instant::now();
            shot.prepare(
                &mut self.pipeline,
                &self.device,
                &self.queue,
                &bounds,
                &viewport,
            );
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.write_timestamp(&self.queries, 0);
            let clip = Rectangle::with_size(iced::Size::new(size.0, size.1));
            shot.render(&self.pipeline, &mut encoder, &view, &clip);
            encoder.write_timestamp(&self.queries, 1);
            encoder.resolve_query_set(&self.queries, 0..2, &self.resolved, 0);
            encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.read, 0, 16);
            self.pipeline.stage.resolve_pass_times(&mut encoder);
            self.queue.submit([encoder.finish()]);
            let cpu = start.elapsed();
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let wall = start.elapsed();
            let passes = self
                .pipeline
                .stage
                .take_pass_times(&self.device)
                .iter()
                .map(|pass| (pass.label, pass.length()))
                .collect();
            let ticks: Vec<u64> =
                bytemuck::pod_collect_to_vec(&self.mapped(&self.read, |bytes| bytes.to_vec()));
            let ns = (ticks[1] - ticks[0]) as f64 * self.queue.get_timestamp_period() as f64;
            Frame {
                cpu,
                gpu: Duration::from_nanos(ns as u64),
                wall,
                passes,
            }
        }

        fn mapped<T>(&self, buffer: &wgpu::Buffer, with: impl Fn(&[u8]) -> T) -> T {
            buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let out = with(&buffer.get_mapped_range(..).unwrap());
            buffer.unmap();
            out
        }

        fn save(&self, target: &wgpu::Texture, path: &str) {
            let (width, height) = (target.width(), target.height());
            let row = (width * 4).next_multiple_of(256);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (row * height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: None,
                    },
                },
                target.size(),
            );
            self.queue.submit([encoder.finish()]);
            let rgba: Vec<u8> = self.mapped(&buffer, |bytes| {
                bytes
                    .chunks(row as usize)
                    .flat_map(|line| line[..width as usize * 4].to_vec())
                    .collect()
            });
            let file = std::fs::File::create(path).unwrap();
            let mut png = png::Encoder::new(std::io::BufWriter::new(file), width, height);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header().unwrap().write_image_data(&rgba).unwrap();
            println!("  image {path}");
        }
    }

    /// The median and the 95th percentile, in ms.
    fn spread(mut all: Vec<Duration>) -> String {
        all.sort();
        let at = |share: f32| all[((all.len() - 1) as f32 * share) as usize].as_secs_f64() * 1e3;
        format!("{:6.2} / {:6.2}", at(0.5), at(0.95))
    }

    #[test]
    #[ignore = "a benchmark"]
    fn meadow_bench() {
        let number = |name: &str, otherwise: usize| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(otherwise)
        };
        let frames = number("FRAMES", 300);
        let graph = std::env::var("GRAPH").unwrap_or_else(|_| "meadow".into());
        let (device, queue, info) = device();
        println!("{} {:?} {}", info.name, info.backend, info.driver_info);
        let mut document = Document::example();
        assert!(document.open(&graph) || document.current() == graph);
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let mut bench = Bench {
            pipeline: PreviewPipeline::new(&device, &queue, FORMAT),
            session: document.session(),
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: None,
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            device,
            queue,
        };
        // Target, distance, yaw, pitch.
        let views = [
            ("overview", Vec3::new(0.0, 1.0, 0.0), 34.0, 0.6, 0.45),
            ("across", Vec3::new(0.0, 1.4, 0.0), 12.0, 0.6, 0.06),
            ("close", Vec3::new(0.0, 0.5, 0.0), 3.0, 0.6, 0.2),
        ];
        let camera = |view: (&str, Vec3, f32, f32, f32), turn: f32| {
            let mut camera = OrbitCamera::new(view.1, view.2);
            camera.yaw_pitch_delta(view.3 + turn, -view.4);
            camera
        };
        let texture = |device: &wgpu::Device, (width, height): (u32, u32)| {
            device.create_texture(&wgpu::TextureDescriptor {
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
            })
        };
        // Until every shader is made.
        let small = texture(&bench.device, (640, 360));
        let start = Instant::now();
        let mut done = 0;
        while done < 5 {
            bench.frame(camera(views[0], 0.0), 8.0, &small);
            let session = bench.session.lock().unwrap();
            done = match bench.pipeline.stage.compiling() || session.baking {
                true => 0,
                false => done + 1,
            };
        }
        println!("everything compiled after {:.1?}", start.elapsed());
        for error in bench.pipeline.stage.errors() {
            println!("ERROR {error}");
        }
        assert!(document.error().is_none(), "{:?}", document.error());
        println!(
            "mesh shaders: {}, bounds {:?}",
            bench.pipeline.stage.uses_mesh_shaders(),
            bench.session.lock().unwrap().bounds()
        );
        let sizes = match std::env::var("SMALL") {
            Ok(_) => vec![(640, 360)],
            Err(_) => vec![(1920, 1080), (2560, 1440)],
        };
        for size in sizes {
            let target = texture(&bench.device, size);
            for (at, view) in views.into_iter().enumerate() {
                for moving in [false, true] {
                    let turn = |frame: usize| match moving {
                        true => frame as f32 * 0.01,
                        false => 0.0,
                    };
                    // For the detail and the fading of copies to settle.
                    bench.pipeline.stage.stop_timing_passes();
                    for _ in 0..frames.min(30) {
                        bench.frame(camera(view, 0.0), 8.0, &target);
                    }
                    let mut all = Vec::new();
                    for frame in 0..frames {
                        all.push(bench.frame(camera(view, turn(frame)), 8.0, &target));
                    }
                    println!(
                        "\n{} {}x{} {}: gpu {} ms, cpu {} ms, wall {} ms (median / p95), {:?} triangles",
                        view.0,
                        size.0,
                        size.1,
                        if moving { "orbiting" } else { "still" },
                        spread(all.iter().map(|frame| frame.gpu).collect()),
                        spread(all.iter().map(|frame| frame.cpu).collect()),
                        spread(all.iter().map(|frame| frame.wall).collect()),
                        bench.session.lock().unwrap().triangles,
                    );
                    if moving {
                        continue;
                    }
                    bench.save(&target, &format!("meadow-{at}-{}-{}.png", view.0, size.1));
                    // Where the time goes, measured apart: the timestamps of
                    // the passes keep them from overlapping.
                    bench
                        .pipeline
                        .stage
                        .time_passes(&bench.device, &bench.queue);
                    let mut passes: BTreeMap<&str, Vec<Duration>> = BTreeMap::new();
                    for _ in 0..frames.min(100) {
                        let frame = bench.frame(camera(view, 0.0), 8.0, &target);
                        let mut sums: BTreeMap<&str, Duration> = BTreeMap::new();
                        for (label, length) in frame.passes {
                            *sums.entry(label).or_default() += length;
                        }
                        for (label, sum) in sums {
                            passes.entry(label).or_default().push(sum);
                        }
                    }
                    for (label, lengths) in passes {
                        println!("  {label:28} {}", spread(lengths));
                    }
                }
            }
            // A new seed every frame, as while its value is dragged.
            bench.pipeline.stage.stop_timing_passes();
            let mut all = Vec::new();
            let mut lowering = Vec::new();
            for frame in 0..frames.min(100) {
                let start = Instant::now();
                assert!(document.set_param("seed", &format!("{}", frame + 10)));
                lowering.push(start.elapsed());
                all.push(bench.frame(camera(views[1], 0.0), 8.0, &target));
            }
            println!(
                "\nacross {}x{}, a new seed every frame: planned in {} ms, gpu {} ms, cpu {} ms, wall {} ms",
                size.0,
                size.1,
                spread(lowering),
                spread(all.iter().map(|frame| frame.gpu).collect()),
                spread(all.iter().map(|frame| frame.cpu).collect()),
                spread(all.iter().map(|frame| frame.wall).collect()),
            );
            assert!(document.set_param("seed", "3"));
        }
    }
}
