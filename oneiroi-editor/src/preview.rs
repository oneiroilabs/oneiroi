//! The displayed node, to orbit around.
//!
//! This is where the graph actually runs: the user interface hands out its
//! graphics device only while it draws, so what the application planned is
//! executed here, on that device, right before it is shown.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use glam::{Affine3A, Mat4, Vec2, Vec3};
use iced::{
    Event, Rectangle, mouse,
    widget::shader::{self, Action, Pipeline, Primitive},
};
use oneiroi_core::{
    engine::Metrics,
    material::{
        AlphaMode, BAKED_ORDER, BakeDomain, BakePlan, Generated, MaterialSettings, baked_material,
        default_baked_material, default_material, standard_material,
    },
    node::{NodeRegistry, Topology},
    store::Location,
    wgsl::ShaderError,
};
use oneiroi_render::{
    MeshData, MeshPreview, Renderer,
    light::{Environment, HDR_FORMAT, SHADOW_SIZE, Sky, SunShadow, Tonemapper},
    orbit::OrbitCamera,
};
use oneiroi_shaders::LodColors;
use oneiroi_wgpu::{
    AutoDetail, DrawStage, DrawView, HeldBudget, PipelineCache, SharedMaterial, ViewMaterial,
    ViewSlice,
    bake::{BakeMaterial, Baker},
    images::ImageId,
    items::{DrawItem, Placed, slices_of},
};

use crate::document::{PreviewContent, Scene, Session};
use crate::environment::EnvironmentLoader;
use crate::files::whole_path;
use crate::textures::{Textures, wake};

/// How many steps every piece of a line is drawn with.
const LINE_STEPS: u32 = 64;

/// A patch of a surface gets at most `2^MAX_LEVEL` steps along a side.
const MAX_LEVEL: u32 = 6;

/// How far a surface may be off in the sun's shadow map, in its texels:
/// more than on screen, since a shadow is blurred over a few anyway.
const SHADOW_ERROR: f32 = 1.0;

/// Shows what a [`Session`] shows. Drag with the middle mouse button to
/// orbit, scroll to zoom.
#[derive(Clone)]
pub struct Preview {
    pub session: Arc<Mutex<Session>>,
    /// The camera is aimed at what is shown again whenever this changes.
    pub frame: u64,
    /// How surfaces are coloured: by how fine a patch is drawn, or by the
    /// meshlet it is drawn in.
    pub colors: LodColors,
    /// Turned this far around what it looks at and brought this much
    /// closer (a share of the distance), on top of where the camera is:
    /// how the run of `ONEIROI_PROFILE=script` orbits.
    pub orbit: Option<(f32, f32)>,
    /// What the graph and the draw measure of themselves: only while the
    /// performance monitor shows it, it costs a little otherwise.
    pub metrics: Metrics,
    /// How long the device may take for a frame, see [`HeldBudget`].
    pub budget: Option<Duration>,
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
    /// The camera for the current request, for a preview which has none yet:
    /// what drawing aimed for it, or where the last preview left off if
    /// this one took over, as when its pane moves into another window.
    /// `None` until drawing has found out where to aim.
    fn aim(&self) -> Option<OrbitCamera> {
        let (request, camera) = self.session.lock().unwrap().framed?;
        (request == self.frame).then_some(camera)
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
        if let Event::Window(iced::window::Event::RedrawRequested(at)) = event {
            let mut session = self.session.lock().unwrap();
            // Where the frame starts, for the performance monitor.
            session.times.redraw(*at);
            if session.baking || session.awaiting() || session.refining {
                return Some(Action::request_redraw());
            }
            return None;
        }
        if state.framed != Some(self.frame)
            && let Some(camera) = self.aim()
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
                // The camera goes the other way, so that what faces it follows
                // the cursor.
                state.camera.yaw_pitch_delta(-delta.x, -delta.y);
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
            match self.aim() {
                Some(camera) => (camera, None),
                None => (state.camera, Some(self.frame)),
            }
        };
        let resting = camera;
        let mut camera = camera;
        if let Some((yaw, closer)) = self.orbit {
            let distance = (camera.position() - camera.target()).length();
            camera.yaw_pitch_delta(yaw, 0.0);
            camera.radius_delta(distance * closer);
        }
        // Gizmos are drawn over the preview with the same camera.
        let mut session = self.session.lock().unwrap();
        session.camera = Some(camera);
        if frame.is_none() {
            session.framed = Some((self.frame, resting));
        }
        drop(session);
        Shot {
            session: self.session.clone(),
            camera,
            frame,
            colors: self.colors,
            metrics: self.metrics,
            budget: self.budget,
        }
    }
}

/// One frame of the preview.
pub struct Shot {
    session: Arc<Mutex<Session>>,
    camera: OrbitCamera,
    /// A request to aim the camera which is not answered yet.
    frame: Option<u64>,
    colors: LodColors,
    metrics: Metrics,
    budget: Option<Duration>,
}

/// Holds the budget while something moves, and draws as fine as can be seen when
/// nothing did for a while.
#[derive(Default)]
struct Pace {
    held: HeldBudget,
    /// What the last frame showed: the camera, the scene, and what the graph had run.
    shown: Option<(Mat4, u64, u64)>,
    /// When that was something else for the last time.
    moved: Option<Instant>,
    /// Whether this frame is measured.
    measured: bool,
}

impl Pace {
    /// So long nothing moves before a picture is refined: a hand which stops during a
    /// drag does not set it off.
    const STILL: Duration = Duration::from_millis(150);

    /// Whether what is `shown` now has not changed for a while.
    fn is_still(&mut self, shown: (Mat4, u64, u64), now: Instant) -> bool {
        if self.shown.replace(shown) != Some(shown) {
            self.moved = Some(now);
        }
        self.moved.is_some_and(|moved| now - moved >= Self::STILL)
    }

    /// The strain to draw a frame with which shows `shown`, and whether to draw it
    /// again.
    fn strain(&mut self, held: f32, shown: (Mat4, u64, u64), now: Instant) -> (f32, bool) {
        let still = self.is_still(shown, now);
        let strained = held > 1.0;
        // How long it takes without strain says nothing about the frames of the next
        // drag, which go on with the strain of the last one.
        self.measured = !(still && strained);
        match still {
            true => (1.0, false),
            false => (held, strained),
        }
    }
}

impl std::fmt::Debug for Shot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shot")
            .field("camera", &self.camera)
            .finish()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DrawState {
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

pub struct PreviewPipeline {
    renderer: Renderer,
    mesh: MeshPreview,
    /// The sky behind what is drawn, and what brings its light to the
    /// screen: everything is drawn into light first.
    tonemapper: Tonemapper,
    environment: Environment,
    /// Makes the light which was picked ready on another thread, and
    /// replaces `environment` with it.
    lights: EnvironmentLoader,
    draw_state: DrawState,
    /// The generation of the session the mesh was uploaded for.
    uploaded: Option<u64>,
    /// Where the widget is, in pixels of the target.
    bounds: (f32, f32, f32, f32),
    /// The light everything is drawn into, of the size of the widget.
    hdr: Option<iced::wgpu::TextureView>,
    /// The images materials read.
    textures: Textures,
    /// Bakes materials which can be, see [`Bakes`].
    bakes: Bakes,
    /// What materials are drawn with this frame.
    materials: FrameMaterials,
    /// Behind a lock, since frames are recorded through `&PreviewPipeline`.
    pace: Mutex<Pace>,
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
        scene: &Scene,
        images_changed: bool,
    ) {
        let baker = self.baker.get_or_insert_with(|| Baker::new(device));
        let wanted: Vec<(u64, BakePlan)> = scene
            .materials
            .iter()
            .enumerate()
            .filter_map(|(index, material)| Some((index as u64, material.as_ref()?.bake?)))
            .collect();
        let images = stage.images(device, queue);
        let room = baker.admit(images, &wanted);
        self.states.resize(scene.materials.len(), BakeState::Live);
        self.states.truncate(scene.materials.len());
        for (index, material) in scene.materials.iter().enumerate() {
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
            let Some((material, constants)) = session.material(scene, index as u32) else {
                continue;
            };
            if baker.is_broken(material.structure) {
                self.states[index] = BakeState::Live;
                continue;
            }
            let ids: Vec<ImageId> = textures.ids(&material.textures).collect();
            let mut hasher = DefaultHasher::new();
            (material.structure, &material.constants, &ids, material.bake).hash(&mut hasher);
            let print = hasher.finish();
            match self.states[index] {
                BakeState::Baked { print: baked, .. } if baked == print && !images_changed => {
                    continue;
                }
                BakeState::Baked { .. } => {}
                BakeState::Live | BakeState::Waiting => {
                    self.states[index] = BakeState::Waiting;
                }
            }
            let constants: Vec<_> = constants.collect();
            todo.push((index, print, material, constants, ids));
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
        session.bake_errors.extend(errors);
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
        let mut renderer = Renderer::new(device, HDR_FORMAT);
        renderer.use_environment(environment.clone());
        Self {
            renderer,
            mesh: MeshPreview::new(device, HDR_FORMAT),
            tonemapper: Tonemapper::new(device, queue, format),
            environment,
            lights: EnvironmentLoader::new(),
            draw_state: DrawState::Nothing,
            uploaded: None,
            bounds: (0.0, 0.0, 1.0, 1.0),
            hdr: None,
            textures: Textures::new(),
            bakes: Bakes::default(),
            materials: FrameMaterials::default(),
            pace: Mutex::default(),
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
        let mut pace = pipeline.pace.lock().unwrap();
        let measured = pace.measured;
        if measured {
            pace.held.begin(encoder);
        }
        // Into light over the sky, then to the screen.
        pipeline.tonemapper.draw_sky(encoder);
        if let Some(hdr) = &pipeline.hdr {
            match pipeline.draw_state {
                DrawState::Nothing => {}
                DrawState::Value => pipeline.renderer.render_all(encoder, hdr, None),
                DrawState::Mesh => pipeline.mesh.render(encoder, hdr, None),
            }
        }
        // The timestamps of the passes of the stage, picked up a frame or
        // two later, see `Session::draw_times`.
        pipeline.renderer.stage.resolve_pass_times(encoder);
        pipeline
            .tonemapper
            .resolve(encoder, target, Some(pipeline.bounds));
        if measured {
            pace.held.end(encoder);
        }
        drop(pace);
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

        if session.engine().executor().gpu().is_none() {
            pipeline.attach(session, device, queue);
        }
        compiled(session, &pipeline.renderer.stage);
        // What arrived of what was measured of earlier frames, before this
        // one is measured the way the monitor asks.
        session.set_metrics(self.metrics);
        pipeline
            .renderer
            .stage
            .set_metrics(device, queue, self.metrics);
        pipeline.receive_pass_times(session);
        {
            let _span = crate::profile::span("prepare.run");
            session.run();
        }
        session.receive_times();
        pipeline.update_light(session, device, queue);
        let (scene, camera) = self.aimed_scene(session, pipeline.sun());

        let size = pipeline.fit(device, bounds, viewport.scale_factor());
        let view_projection = camera.view_projection(bounds.width / bounds.height.max(1.0));
        pipeline
            .tonemapper
            .prepare_sky(device, queue, &pipeline.environment, view_projection);
        let pace = pipeline.pace.get_mut().unwrap();
        let held = pace.held.update(device, queue, self.budget);
        let shown = (view_projection, scene.generation, session.runs);
        let (strain, again) = pace.strain(held, shown, Instant::now());
        session.strain = strain;
        session.refining = again;
        let view = DrawView {
            view_projection,
            world: Affine3A::IDENTITY,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: LINE_STEPS,
            sides: 1,
            // A surface gets as much detail as there is to see of it.
            auto: Some(AutoDetail {
                error: AutoDetail::ERROR,
                max_level: MAX_LEVEL,
                viewport: AutoDetail::area(
                    (pipeline.bounds.2, pipeline.bounds.3),
                    viewport.scale_factor().max(1.0) * strain,
                ),
                colors: self.colors,
                count: true,
            }),
        };
        let images_changed = pipeline.update_images(session, device, queue);

        pipeline.draw_state = DrawState::Nothing;
        let _span = crate::profile::span("prepare.views");
        // What the CPU wrote and the kernels recorded is handed over once,
        // before any view reads it.
        {
            let (store, executor) = session.engine_mut().parts_mut();
            let Some(gpu) = executor.gpu_mut() else {
                return;
            };
            let _span = crate::profile::span("views.sync");
            gpu.sync(store);
        }
        match &scene.shown {
            PreviewContent::Nothing => {}
            PreviewContent::Items(drawn) => {
                pipeline.renderer.stage.clear();
                // Materials which can be baked are, before anything is drawn
                // with them: again whenever their values or images changed.
                {
                    let _span = crate::profile::span("views.bake");
                    pipeline.bakes.update(
                        device,
                        queue,
                        &mut pipeline.renderer.stage,
                        &mut pipeline.textures,
                        session,
                        &scene,
                        images_changed,
                    );
                }
                pipeline.materials.update(
                    &mut pipeline.bakes,
                    &mut pipeline.textures,
                    session,
                    &scene,
                );
                pipeline.prepare_values(session, device, queue, size, drawn, &view);
            }
            PreviewContent::Mesh { .. } => {
                pipeline.prepare_mesh(session, device, queue, size, &scene, &view)
            }
        }
    }

    /// The scene to draw, and the camera to draw it with: aimed at what the
    /// last edit made if that was asked for and is known. `sun` says
    /// whether its shadows need the bounds as well.
    fn aimed_scene(&self, session: &mut Session, sun: bool) -> (Arc<Scene>, OrbitCamera) {
        // Only asked for where they are used, and before the work of the
        // frame is handed over: what they need comes back with it.
        let awaited = session.awaiting();
        let bounds = match sun || self.frame.is_some() {
            true => session.bounds(),
            false => {
                session.forget_awaited_bounds();
                None
            }
        };
        let scene = session.scene_to_draw();
        if session.awaiting() && !awaited {
            wake();
        }
        let mut camera = self.camera;
        if let (Some(request), Some((center, radius))) = (self.frame, bounds) {
            camera.frame(center, (radius * 3.0).max(0.1));
            session.framed = Some((request, camera));
        }
        (scene, camera)
    }
}

impl PreviewPipeline {
    /// Whether shaders of what is shown are still being compiled, which it
    /// is not drawn with until then.
    pub fn compiling(&self) -> bool {
        self.renderer.stage.compiling()
    }

    /// The shaders which did not compile. What needs them is not drawn.
    pub fn shader_errors(&self) -> &[ShaderError] {
        self.renderer.stage.errors()
    }

    /// Runs the graph on the device the interface draws with from here on.
    /// Every kernel and shader there is gets compiled on threads of their
    /// own right away, so that no graph waits for them when it is loaded.
    fn attach(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
    ) {
        let executor = session.engine_mut().executor_mut();
        executor.attach(device.clone(), queue.clone());
        let gpu = executor.gpu_mut().expect("it was just attached");
        let mut registry = NodeRegistry::with_places();
        oneiroi_nodes::register(&mut registry);
        if let Some(cache) = pipeline_cache_dir().and_then(|dir| PipelineCache::open(device, &dir))
        {
            gpu.use_pipeline_cache(cache.clone());
            self.renderer.stage.use_pipeline_cache(cache);
        }
        // Without it a lost device shows up only later, as some buffer
        // which is invalid, far away from why.
        device.set_device_lost_callback(|reason, message| {
            eprintln!("oneiroi: the GPU device was lost ({reason:?}): {message}");
        });
        // Nothing else draws the preview again while nobody touches the editor.
        self.renderer.stage.wake_when_compiled(wake);
        let _span = crate::profile::span("prepare.start compiling");
        crate::profile::mark(format!("device attached: {:?}", device.adapter_info()));
        gpu.compile_in_background(registry.iter());
        self.renderer
            .stage
            .compile_in_background(device, registry.drawables());
        // The materials most surfaces are drawn with: the default one and
        // every Standard Material of the usual settings.
        let default = default_material();
        let standard = standard_material(&MaterialSettings::default());
        let tiled = baked_material(&MaterialSettings::default(), BakeDomain::Meters);
        self.renderer.stage.compile_materials_in_background(
            device,
            registry.drawables(),
            &[
                SharedMaterial {
                    wgsl: default.wgsl.clone(),
                    structure: default.structure,
                    settings: default.settings,
                    constants: 0,
                    textures: 0,
                },
                SharedMaterial::new(&standard, MaterialSettings::default()),
                SharedMaterial::new(default_baked_material(), MaterialSettings::default()),
                SharedMaterial::new(&tiled, MaterialSettings::default()),
            ],
        );
    }

    /// Hands what arrived of the passes of earlier frames to the monitor.
    fn receive_pass_times(&mut self, session: &mut Session) {
        self.renderer.stage.receive_pass_times();
        session.draw_times.clear();
        session
            .draw_times
            .extend_from_slice(self.renderer.stage.pass_times());
        session.measures_gpu = self.renderer.stage.measures_gpu();
    }

    /// Lights with what was picked, once it is ready.
    fn update_light(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
    ) {
        let picked = session.environment.clone().map(|mut image| {
            image.path = whole_path(&session.folder, &image.path);
            image
        });
        if let Some(environment) =
            self.lights
                .update(picked.as_ref(), &self.environment, device, queue)
        {
            self.renderer.use_environment(environment.clone());
            self.environment = environment;
        }
        if session.light != *self.lights.light() {
            session.light = self.lights.light().clone();
            wake();
        }
    }

    /// Whether there is a sun, which casts shadows.
    fn sun(&self) -> bool {
        self.environment.sky().sun_illuminance > 0.0
    }

    /// Fits what is drawn into to `bounds`, the widget, whose size in pixels
    /// it returns: light, which the tonemapper brings to where the widget is.
    fn fit(&mut self, device: &iced::wgpu::Device, bounds: &Rectangle, scale: f32) -> (u32, u32) {
        self.bounds = (
            bounds.x * scale,
            bounds.y * scale,
            bounds.width * scale,
            bounds.height * scale,
        );
        let size = (
            (self.bounds.2.round() as u32).max(1),
            (self.bounds.3.round() as u32).max(1),
        );
        self.hdr = Some(self.tonemapper.hdr(device, size));
        size
    }

    /// Takes over images decoded since the last frame, in place of their
    /// checker or of what their file was before it was saved again, and
    /// says whether there were any.
    fn update_images(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
    ) -> bool {
        let images = self.renderer.stage.images(device, queue);
        self.textures.read_from(&session.folder);
        let changed = self.textures.update(images, device, queue);
        if changed {
            session.bake_errors.clear();
        }
        // What went wrong is shown by the interface, which was laid out
        // before this was known.
        if session.image_errors != self.textures.errors() {
            session.image_errors = self.textures.errors().to_vec();
            wake();
        }
        changed
    }

    /// Prepares the views of `drawn`, all seen the way `view` is: one for
    /// every value, or for all slices of a joined one. Every surface is drawn
    /// into the shadow map of the sun too, in views after those.
    fn prepare_values(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        size: (u32, u32),
        drawn: &[DrawItem],
        view: &DrawView,
    ) {
        let sky = *self.environment.sky();
        let shadow = (self.sun().then(|| session.last_bounds()).flatten())
            .map(|(center, radius)| SunShadow::around(&sky, center, radius));
        let seen = view.view_projection;
        self.renderer.look_from(device, queue, size, seen, shadow);
        // Nothing in the shadow map moves with the camera: while it is there,
        // only what the camera sees is prepared.
        let kept = self.renderer.keep_shadows(self.materials.casters);
        let shadow_view = shadow.filter(|_| !kept).map(|shadow| DrawView {
            view_projection: shadow.view_projection,
            rings: 1,
            auto: view.auto.map(|auto| AutoDetail {
                error: SHADOW_ERROR,
                viewport: (SHADOW_SIZE as f32, SHADOW_SIZE as f32),
                colors: LodColors::Shaded,
                count: false,
                ..auto
            }),
            ..*view
        });

        // What is known of the shapes of instances, which the GPU culls them
        // with.
        {
            let _span = crate::profile::span("views.shape_summary");
            for drawn in drawn {
                if let Some((elements, groups)) = drawn.shape {
                    session.shape_summary(&drawn.drawable, elements, groups);
                }
            }
        }
        let store = session.engine().store();
        let Some(gpu) = session.engine().executor().gpu() else {
            return;
        };
        let constants = self.materials.constants();
        // `None` for what is not there.
        let placed: Vec<(Range<usize>, Option<Placed>)> = slices_of(drawn, |key| store.get(key))
            .into_iter()
            .flat_map(|span| {
                let slices = &drawn[span.clone()];
                let summary = slices[0].shape;
                let summary = summary.and_then(|shape| session.known_summary(shape));
                let placed = Placed::of(store, gpu, slices, summary);
                let missing = placed.is_none().then_some(None);
                let parts = placed.into_iter().flat_map(Placed::parts).map(Some);
                parts.chain(missing).map(move |part| (span.clone(), part))
            })
            .collect();
        let views_of_camera = placed.len();
        let (mut triangles, mut turned_away) = (Some(0), Some(0));
        let views = [
            Some((*view, size)),
            shadow_view.map(|view| (view, (SHADOW_SIZE, SHADOW_SIZE))),
        ];
        for (casts, (view, size)) in [false, true].into_iter().zip(views.into_iter().flatten()) {
            for (index, (span, placed)) in placed.iter().enumerate() {
                let slices = &drawn[span.clone()];
                let first = &slices[0];
                let surface = first.drawable.topology == Topology::Surface;
                if casts && !casts_shadow(first) {
                    continue;
                }
                let index = index + if casts { views_of_camera } else { 0 };
                self.renderer.stage.shadow_view(index, casts);
                let mut view = view;
                if !surface {
                    view.color = Vec3::new(1.0, 0.75, 0.3);
                }
                if let Some(placed) = placed {
                    let _span = crate::profile::span("views.prepare_view");
                    let materials = placed.slices.iter().zip(slices);
                    let materials: Vec<ViewSlice> = materials
                        .map(|(&first, slice)| ViewSlice {
                            first,
                            material: self.materials.of(slice, &constants),
                        })
                        .collect();
                    self.renderer.stage.use_slices(index, &materials);
                    let (drawable, source) = (&placed.drawable, placed.source());
                    self.renderer
                        .stage
                        .prepare_view(index, device, queue, size, drawable, source, &view);
                    self.draw_state = DrawState::Value;
                } else if casts {
                    self.renderer.redraw_shadows();
                }
                // What was counted arrives a few frames later, for every
                // surface which is drawn.
                if surface && !casts {
                    let sum = |sum: Option<u32>, of: Option<u32>| Some(sum? + of?);
                    triangles = sum(triangles, self.renderer.stage.triangles(index));
                    turned_away = sum(turned_away, self.renderer.stage.turned_away(index));
                }
            }
        }

        session.drawn_with = Some(match self.renderer.stage.uses_mesh_shaders() {
            true => "mesh shaders",
            false => "vertex shaders",
        });
        let surfaces = drawn
            .iter()
            .any(|drawn| drawn.drawable.topology == Topology::Surface);
        session.triangles = triangles.filter(|_| surfaces);
        session.turned_away = turned_away.filter(|_| surfaces);
    }

    fn prepare_mesh(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
        size: (u32, u32),
        scene: &Scene,
        view: &DrawView,
    ) {
        if self.uploaded != Some(scene.generation) {
            self.uploaded = Some(scene.generation);
            let mesh = session.mesh(scene);
            let mesh = mesh.as_ref().map(|mesh| MeshData {
                positions: &mesh.positions,
                normals: mesh.normals.as_deref(),
                indices: &mesh.indices,
            });
            self.mesh.set_mesh(device, queue, mesh);
        }
        self.mesh
            .prepare(device, queue, size, view.view_projection, view.light);
        self.draw_state = DrawState::Mesh;
    }
}

/// Whether `drawn` is drawn into the shadow map. Copies on points are not
/// yet.
fn casts_shadow(drawn: &DrawItem) -> bool {
    drawn.drawable.topology == Topology::Surface && drawn.source.is_none()
}

/// What the materials of the session are drawn with this frame. Found once
/// for each, however many values are drawn with it, into lists which keep
/// their memory.
#[derive(Default)]
struct FrameMaterials {
    /// By the index of the material in the session, `None` while its
    /// constants are not all there.
    materials: Vec<Option<FrameMaterial>>,
    /// The constants of all of them, one after the other.
    constants: Vec<(iced::wgpu::Buffer, Location)>,
    /// The images of all of them, one after the other.
    images: Vec<ImageId>,
    /// Says whether the shadow map still shows the scene, see
    /// [`Renderer::keep_shadows`].
    casters: u64,
}

struct FrameMaterial {
    wgsl: Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    /// Where its constants are in [`FrameMaterials::constants`].
    constants: Range<usize>,
    /// Where its images are in [`FrameMaterials::images`].
    images: Range<usize>,
}

impl FrameMaterials {
    /// Finds what every material is drawn with: baked if it is, the
    /// default material while its bake is waiting, itself otherwise.
    fn update(
        &mut self,
        bakes: &mut Bakes,
        textures: &mut Textures,
        session: &Session,
        scene: &Scene,
    ) {
        self.materials.clear();
        self.constants.clear();
        self.images.clear();
        for index in 0..scene.materials.len() {
            let Some((material, constants)) = session.material(scene, index as u32) else {
                self.materials.push(None);
                continue;
            };
            let (first_constant, first_image) = (self.constants.len(), self.images.len());
            let state = bakes.states.get(index).copied();
            let (wgsl, structure, settings) = match state.unwrap_or(BakeState::Live) {
                BakeState::Baked { ids, .. } => {
                    self.images.extend(ids);
                    let domain = material
                        .bake
                        .map_or(BakeDomain::SurfaceUv, |plan| plan.domain);
                    let baked = bakes.shader(material.settings, domain);
                    let shader = (baked.wgsl.clone(), baked.structure, material.settings);
                    // A baked tile reads one constant, the period of its
                    // tile, which the baker keeps.
                    if !baked.constants.is_empty() {
                        let baker = bakes.baker.as_ref();
                        let period = baker.and_then(|baker| baker.period(index as u64));
                        self.constants.extend(period);
                    }
                    shader
                }
                BakeState::Waiting => {
                    let default = default_material();
                    (default.wgsl.clone(), default.structure, default.settings)
                }
                BakeState::Live => {
                    self.images.extend(textures.ids(&material.textures));
                    self.constants
                        .extend(constants.map(|(page, location)| (page.clone(), location)));
                    (material.wgsl.clone(), material.structure, material.settings)
                }
            };
            self.materials.push(Some(FrameMaterial {
                wgsl,
                structure,
                settings,
                constants: first_constant..self.constants.len(),
                images: first_image..self.images.len(),
            }));
        }
        self.casters = self.casters_of(scene, &bakes.states);
    }

    /// A number for all that `scene` casts shadows with: the same as long as
    /// their shadows are. Of an opaque material only its faces count: what
    /// is turned away from the sun is left out unless both are drawn.
    fn casters_of(&self, scene: &Scene, bakes: &[BakeState]) -> u64 {
        let mut hasher = DefaultHasher::new();
        let PreviewContent::Items(drawn) = &scene.shown else {
            return hasher.finish();
        };
        for drawn in drawn.iter().filter(|drawn| casts_shadow(drawn)) {
            (drawn.key, drawn.drawable.ty.name, drawn.shape).hash(&mut hasher);
            let material = drawn.material.and_then(|index| {
                let index = index as usize;
                Some((index, self.materials.get(index)?.as_ref()?))
            });
            let settings = material.map_or(default_material().settings, |(_, of)| of.settings);
            (settings.faces, settings.alpha_mode).hash(&mut hasher);
            let Some((index, material)) =
                material.filter(|_| settings.alpha_mode == AlphaMode::Mask)
            else {
                continue;
            };
            let constants = scene.materials[index].as_ref().map(|of| &of.constants);
            // A bake is drawn again into the images it has.
            let print = match bakes.get(index) {
                Some(BakeState::Baked { print, .. }) => Some(*print),
                _ => None,
            };
            let images = &self.images[material.images.clone()];
            (material.structure, constants, print, images).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The constants of all materials the way [`FrameMaterials::of`] takes
    /// them.
    fn constants(&self) -> Vec<(&iced::wgpu::Buffer, Location)> {
        let constants = self.constants.iter();
        constants
            .map(|(page, location)| (page, *location))
            .collect()
    }

    /// What `drawn` is drawn with: its material, and for a surface without
    /// one the default material.
    fn of<'a>(
        &'a self,
        drawn: &DrawItem,
        constants: &'a [(&'a iced::wgpu::Buffer, Location)],
    ) -> Option<ViewMaterial<'a>> {
        let material = drawn
            .material
            .and_then(|index| self.materials.get(index as usize)?.as_ref());
        if let Some(material) = material {
            return Some(ViewMaterial {
                wgsl: &material.wgsl,
                structure: material.structure,
                settings: material.settings,
                constants: &constants[material.constants.clone()],
                images: &self.images[material.images.clone()],
            });
        }
        let default = default_material();
        (drawn.drawable.topology == Topology::Surface).then_some(ViewMaterial {
            wgsl: &default.wgsl,
            structure: default.structure,
            settings: default.settings,
            constants: &[],
            images: &[],
        })
    }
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
mod tests {
    use super::*;

    /// While something moves the budget is held. What does not move is drawn once more
    /// as fine as can be seen, and the next drag goes on where the last one was.
    #[test]
    fn a_picture_is_refined_once_nothing_moves() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let at = |x: f32| (Mat4::from_translation(Vec3::X * x), 1, 1);
        let mut pace = Pace::default();
        for frame in 0..60 {
            let (strain, again) = pace.strain(1.5, at(frame as f32), after(frame * 16));
            assert_eq!((strain, again, pace.measured), (1.5, true, true));
        }
        let still = |ms: u64| after(59 * 16 + ms);
        assert_eq!(pace.strain(1.5, at(59.0), still(16)), (1.5, true));
        assert_eq!(pace.strain(1.5, at(59.0), still(160)), (1.0, false));
        assert!(!pace.measured);
        // An edit moves something as well, whichever part of it shows.
        for shown in [at(60.0), (at(60.0).0, 2, 1), (at(60.0).0, 2, 2)] {
            assert_eq!(pace.strain(1.5, shown, still(170)), (1.5, true));
            assert!(pace.measured);
        }
        // Without strain there is nothing to refine, and every frame is measured.
        assert_eq!(pace.strain(1.0, at(60.0), still(900)), (1.0, false));
        assert_eq!(pace.strain(1.0, at(60.0), still(1200)), (1.0, false));
        assert!(pace.measured);
    }

    /// What brings the camera closer adds to where it rests, once: drawn
    /// again and again, a preview nobody touches shows the same.
    #[test]
    fn an_orbit_does_not_add_up_from_frame_to_frame() {
        let session = crate::document::Document::example().session();
        let mut aimed = OrbitCamera::default();
        aimed.yaw_pitch_delta(0.3, -0.2);
        session.lock().unwrap().framed = Some((1, aimed));
        let preview = Preview {
            session,
            frame: 1,
            colors: LodColors::Shaded,
            orbit: Some((0.5, 0.4)),
            metrics: Metrics::Off,
            budget: None,
        };
        let distance = |camera: OrbitCamera| (camera.position() - camera.target()).length();
        let state = CameraState::default();
        for _ in 0..3 {
            let shot = shader::Program::<()>::draw(
                &preview,
                &state,
                mouse::Cursor::Unavailable,
                Rectangle::default(),
            );
            let share = distance(shot.camera) / distance(aimed);
            assert!((share - 0.6).abs() < 1e-3, "{share}");
        }
    }

    /// The shadow map is kept while only the look of an opaque material
    /// changes, and drawn anew with another shape or faces. Of a mask everything
    /// counts: any of its constants may move its holes.
    #[test]
    fn a_shadow_map_is_kept_for_what_does_not_change_shadows() {
        use crate::document::Document;
        use oneiroi_graph::NodeKind;

        let mut document = Document::example();
        let find = |document: &Document, id: &str| {
            let mut nodes = document.graph().nodes();
            nodes
                .find(|(_, node)| node.kind == NodeKind::Node(id.into()))
                .unwrap()
                .0
        };
        let circle = find(&document, "curve.circle");
        let sweep = find(&document, "curve.sweep");
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        document.set_display(Some(set));

        let casters = |document: &Document| {
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            let scene = session.scene().clone();
            let materials = scene.materials.iter().flatten();
            let materials = FrameMaterials {
                materials: materials
                    .map(|material| {
                        Some(FrameMaterial {
                            wgsl: material.wgsl.clone(),
                            structure: material.structure,
                            settings: material.settings,
                            constants: 0..0,
                            images: 0..0,
                        })
                    })
                    .collect(),
                ..Default::default()
            };
            assert_eq!(materials.materials.len(), scene.materials.len());
            materials.casters_of(&scene, &[])
        };
        let mut edit = |node, input: &str, value: &str| {
            assert!(document.set_input(node, input, value), "{input}");
            casters(&document)
        };
        let red = edit(output, "base_color", "1, 0, 0");
        assert_eq!(edit(output, "base_color", "0, 1, 0"), red);
        assert_eq!(edit(output, "alpha", "0.25"), red);
        let wider = edit(circle, "radius", "0.5");
        assert_ne!(wider, red);
        assert_eq!(edit(circle, "radius", "0.25"), red);

        assert!(document.choose(output, "faces", "both"));
        assert_ne!(casters(&document), red);
        assert!(document.choose(output, "faces", "front"));
        assert_eq!(casters(&document), red);

        assert!(document.choose(output, "alpha_mode", "mask"));
        let mask = casters(&document);
        assert_ne!(mask, red);
        assert!(document.set_input(output, "alpha", "0.75"));
        assert_ne!(casters(&document), mask);
    }

    /// Dragged to the right and down, what faces the camera goes there too.
    #[test]
    fn what_faces_the_camera_follows_a_drag() {
        let preview = Preview {
            session: crate::document::Document::example().session(),
            frame: 0,
            colors: LodColors::Shaded,
            orbit: None,
            metrics: Metrics::Off,
            budget: None,
        };
        let mut state = CameraState::default();
        let camera = state.camera;
        let front = camera.target() + (camera.position() - camera.target()).normalize();
        let mut send = |event: mouse::Event, x: f32, y: f32| {
            let bounds = Rectangle::with_size(iced::Size::new(800.0, 600.0));
            let cursor = mouse::Cursor::Available(iced::Point::new(x, y));
            let event = Event::Mouse(event);
            let _: Option<Action<()>> =
                shader::Program::update(&preview, &mut state, &event, bounds, cursor);
            state
                .camera
                .view_projection(4.0 / 3.0)
                .project_point3(front)
        };
        let before = send(
            mouse::Event::ButtonPressed(mouse::Button::Middle),
            400.0,
            300.0,
        );
        let position = iced::Point::new(440.0, 320.0);
        let after = send(
            mouse::Event::CursorMoved { position },
            position.x,
            position.y,
        );
        assert!(after.x > before.x + 1e-3, "{before} {after}");
        assert!(after.y < before.y - 1e-3, "{before} {after}");
    }

    /// What `draw` hands to the renderer, and the camera in it.
    fn shot(preview: &Preview, state: &CameraState) -> Shot {
        shader::Program::<()>::draw(
            preview,
            state,
            mouse::Cursor::Unavailable,
            Rectangle::default(),
        )
    }

    /// The first graph and one opened later are aimed at, also when no event
    /// but redraws reaches the preview in between. A preview which takes
    /// over goes on from where the last one was turned to.
    #[test]
    fn every_request_is_aimed_at_without_other_events() {
        let session = crate::document::Document::example().session();
        let mut preview = Preview {
            session,
            frame: 0,
            colors: LodColors::Shaded,
            orbit: None,
            metrics: Metrics::Off,
            budget: None,
        };
        let seen = |camera: OrbitCamera| (camera.position(), camera.target());
        let mut state = CameraState::default();
        for request in 0..2 {
            preview.frame = request;
            let waiting = shot(&preview, &state);
            assert_eq!(waiting.frame, Some(request));
            let mut aimed = waiting.camera;
            aimed.frame(Vec3::new(5.0, 0.0, request as f32), 2.0);
            preview.session.lock().unwrap().framed = Some((request, aimed));
            for _ in 0..2 {
                let shot = shot(&preview, &state);
                assert_eq!(shot.frame, None);
                assert_eq!(seen(shot.camera), seen(aimed), "request {request}");
            }
        }

        state.framed = Some(1);
        state.camera = shot(&preview, &state).camera;
        state.camera.yaw_pitch_delta(0.5, 0.1);
        let turned = shot(&preview, &state).camera;
        let taken_over = shot(&preview, &CameraState::default()).camera;
        assert_eq!(seen(taken_over), seen(turned));
    }
}
