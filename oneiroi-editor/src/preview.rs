//! The displayed node, to orbit around.
//!
//! This is where the graph actually runs: the user interface hands out its
//! graphics device only while it draws, so what the application planned is
//! executed here, on that device, right before it is shown.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, Mutex},
};

use glam::{Vec2, Vec3};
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
    shader::LodColors,
    store::Handle,
};
use oneiroi_wgpu::{
    AutoDetail, CopiedShape, Copies, DetailBudget, DrawSource, DrawStage, DrawView, GpuExecutor,
    MeshData, MeshPreview, PipelineCache, Scattered, SharedMaterial, ViewMaterial, ViewSlice,
    bake::{BakeMaterial, Baker},
    images::ImageId,
    light::{Environment, HDR_FORMAT, SHADOW_SIZE, Sky, SunShadow, Tonemapper},
    orbit::OrbitCamera,
};

use crate::document::{DrawItem, PreviewContent, Scene, Session};
use crate::environment::EnvironmentLoader;
use crate::textures::{Textures, wake};

/// How finely surfaces are drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    /// Surfaces are drawn at most about this far off on screen, in pixels.
    /// The less it is, the more triangles everything curved gets.
    Error(f32),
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
    /// How finely surfaces are drawn.
    pub detail: Detail,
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
            if session.baking || session.awaiting() {
                return Some(Action::request_redraw());
            }
            return None;
        }
        // Moving the camera changes how many triangles it takes.
        if budget && matches!(event, Event::Mouse(_)) && cursor.position_in(bounds).is_some() {
            self.session.lock().unwrap().settling = SETTLE_FRAMES;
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
            detail: self.detail,
            colors: self.colors,
            metrics: self.metrics,
        }
    }
}

/// One frame of the preview.
pub struct Shot {
    session: Arc<Mutex<Session>>,
    camera: OrbitCamera,
    /// A request to aim the camera which is not answered yet.
    frame: Option<u64>,
    detail: Detail,
    colors: LodColors,
    metrics: Metrics,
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
    stage: DrawStage,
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
    /// Finds the detail of a budget of triangles, if there is one.
    budget: DetailBudget,
    /// The images materials read.
    textures: Textures,
    /// Bakes materials which can be, see [`Bakes`].
    bakes: Bakes,
    /// What materials are drawn with this frame.
    materials: FrameMaterials,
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
        let mut stage = DrawStage::new(device, HDR_FORMAT);
        stage.use_environment(environment.clone());
        Self {
            stage,
            mesh: MeshPreview::new(device, HDR_FORMAT),
            tonemapper: Tonemapper::new(device, queue, format),
            environment,
            lights: EnvironmentLoader::new(),
            draw_state: DrawState::Nothing,
            uploaded: None,
            bounds: (0.0, 0.0, 1.0, 1.0),
            hdr: None,
            budget: DetailBudget::new(0, 0.5),
            textures: Textures::new(),
            bakes: Bakes::default(),
            materials: FrameMaterials::default(),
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
            match pipeline.draw_state {
                DrawState::Nothing => {}
                DrawState::Value => pipeline.stage.render_all(encoder, hdr, None),
                DrawState::Mesh => pipeline.mesh.render(encoder, hdr, None),
            }
        }
        // The timestamps of the passes of the stage, picked up a frame or
        // two later, see `Session::draw_times`.
        pipeline.stage.resolve_pass_times(encoder);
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

        if session.engine().executor().gpu().is_none() {
            pipeline.attach(session, device, queue);
        }
        compiled(session, &pipeline.stage);
        // What arrived of what was measured of earlier frames, before this
        // one is measured the way the monitor asks.
        session.set_metrics(self.metrics);
        pipeline.stage.set_metrics(device, queue, self.metrics);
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
        let view = DrawView {
            view_projection,
            light: camera.position() - camera.target(),
            color: Vec3::new(0.8, 0.7, 0.6),
            rings: LINE_STEPS,
            sides: 1,
            // A surface gets as much detail as there is to see of it.
            auto: Some(AutoDetail {
                error: match self.detail {
                    Detail::Error(error) => error,
                    Detail::Triangles(triangles) => {
                        pipeline.budget.triangles = triangles;
                        pipeline.budget.error()
                    }
                },
                max_level: MAX_LEVEL,
                viewport: (pipeline.bounds.2, pipeline.bounds.3),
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
                pipeline.stage.clear();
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
                if let (Detail::Triangles(_), Some(triangles)) = (self.detail, session.triangles) {
                    // The budget adjusts the detail a little every time.
                    pipeline.budget.update(triangles);
                    if !pipeline.budget.settled(triangles) {
                        session.settling = session.settling.max(SETTLE_FRAMES / 3);
                    }
                }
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
        let mut registry = NodeRegistry::new();
        oneiroi_nodes::register(&mut registry);
        if let Some(cache) = pipeline_cache_dir().and_then(|dir| PipelineCache::open(device, &dir))
        {
            gpu.use_pipeline_cache(cache.clone());
            self.stage.use_pipeline_cache(cache);
        }
        let _span = crate::profile::span("prepare.start compiling");
        crate::profile::mark(format!("device attached: {:?}", device.adapter_info()));
        gpu.compile_in_background(registry.iter());
        self.stage
            .compile_in_background(device, registry.drawables());
        // The materials most surfaces are drawn with: the default one and
        // every Standard Material of the usual settings.
        let default = default_material();
        let standard = standard_material(&MaterialSettings::default());
        let tiled = baked_material(&MaterialSettings::default(), BakeDomain::Meters);
        self.stage.compile_materials_in_background(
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
        self.stage.receive_pass_times();
        session.draw_times.clear();
        session
            .draw_times
            .extend_from_slice(self.stage.pass_times());
        session.measures_gpu = self.stage.measures_gpu();
    }

    /// Lights with what was picked, once it is ready.
    fn update_light(
        &mut self,
        session: &mut Session,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
    ) {
        let picked = session.environment.as_ref();
        if let Some(environment) = self.lights.update(picked, &self.environment, device, queue) {
            self.stage.use_environment(environment.clone());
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
        let images = self.stage.images(device, queue);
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
        self.stage.cast_shadows(shadow);
        // Nothing in the shadow map moves with the camera: while it is there,
        // only what the camera sees is prepared.
        let kept = self.stage.keep_shadows(self.materials.casters);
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
        let spans = slices_of(drawn, |key| store.get(key));
        let (mut triangles, mut turned_away) = (Some(0), Some(0));
        let views = [
            Some((*view, size)),
            shadow_view.map(|view| (view, (SHADOW_SIZE, SHADOW_SIZE))),
        ];
        for (casts, (view, size)) in [false, true].into_iter().zip(views.into_iter().flatten()) {
            for (index, span) in spans.iter().enumerate() {
                let slices = &drawn[span.clone()];
                let first = &slices[0];
                let surface = first.drawable.topology == Topology::Surface;
                if casts && !casts_shadow(first) {
                    continue;
                }
                let index = index + if casts { spans.len() } else { 0 };
                self.stage.shadow_view(index, casts);
                match slices {
                    [drawn] => {
                        let material = self.materials.of(drawn, &constants);
                        self.stage.use_material(index, material);
                    }
                    _ => {
                        let offset = |drawn: &DrawItem| store.get(drawn.key).map(|at| at.offset);
                        let start = offset(first).unwrap_or(0);
                        let slices: Vec<ViewSlice> = slices
                            .iter()
                            .map(|slice| ViewSlice {
                                first: offset(slice)
                                    .map_or(0, |at| (at - start) / slice.drawable.ty.words),
                                material: self.materials.of(slice, &constants),
                            })
                            .collect();
                        self.stage.use_slices(index, &slices);
                    }
                }
                let mut view = view;
                if !surface {
                    view.color = Vec3::new(1.0, 0.75, 0.3);
                }
                if let Some(source) = draw_source(session, gpu, slices) {
                    let _span = crate::profile::span("views.prepare_view");
                    let drawable = &first.drawable;
                    self.stage
                        .prepare_view(index, device, queue, size, drawable, source, &view);
                    self.draw_state = DrawState::Value;
                } else if casts {
                    self.stage.redraw_shadows();
                }
                // What was counted arrives a few frames later, for every
                // surface which is drawn.
                if surface && !casts {
                    let sum = |sum: Option<u32>, of: Option<u32>| Some(sum? + of?);
                    triangles = sum(triangles, self.stage.triangles(index));
                    turned_away = sum(turned_away, self.stage.turned_away(index));
                }
            }
        }

        session.drawn_with = Some(match self.stage.uses_mesh_shaders() {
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

/// Where what a view draws is: all of `slices`, one after the other in the
/// same page. `None` while any of it is missing.
fn draw_source<'a>(
    session: &'a Session,
    gpu: &'a GpuExecutor,
    slices: &'a [DrawItem],
) -> Option<DrawSource<'a>> {
    let store = session.engine().store();
    let placed = |key| {
        let handle = store.get(key)?;
        Some((gpu.page(handle.page)?, handle))
    };
    let first = &slices[0];
    let (page, handle) = placed(first.key)?;
    let Some((elements, groups)) = first.shape else {
        let last = store.get(slices[slices.len() - 1].key).unwrap_or(handle);
        let all = Handle {
            len: last.offset + last.len - handle.offset,
            ..handle
        };
        return Some(DrawSource::Elements(page, all));
    };
    let summary = session.known_summary((elements, groups))?;
    let groups = store.get(groups)?;
    let shape = CopiedShape {
        elements: placed(elements)?,
        // Offsets which are empty may live in no page, nothing reads them
        // then.
        groups: (gpu.page(groups.page).unwrap_or(page), groups),
        spheres: &summary.spheres,
        single_step: summary.single_step,
        slots: summary.slots,
    };
    // Smaller than a pixel across is too small to see.
    let min_pixels = 1.0;
    Some(match &first.source {
        Some(source) => DrawSource::Scattered(Scattered {
            source,
            elements: (page, handle),
            shape,
            budget: SCATTER_BUDGET,
            fade: SCATTER_FADE,
            min_pixels,
        }),
        None => DrawSource::Copies(Copies {
            rows: (page, handle),
            shape,
            min_pixels,
        }),
    })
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
    constants: Vec<(iced::wgpu::Buffer, Handle)>,
    /// The images of all of them, one after the other.
    images: Vec<ImageId>,
    /// Says whether the shadow map still shows the scene, see
    /// [`DrawStage::keep_shadows`].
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
                        .extend(constants.map(|(page, handle)| (page.clone(), handle)));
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
    fn constants(&self) -> Vec<(&iced::wgpu::Buffer, Handle)> {
        let constants = self.constants.iter();
        constants.map(|(page, handle)| (page, *handle)).collect()
    }

    /// What `drawn` is drawn with: its material, and for a surface without
    /// one the default material.
    fn of<'a>(
        &'a self,
        drawn: &DrawItem,
        constants: &'a [(&'a iced::wgpu::Buffer, Handle)],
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

/// The views `drawn` is drawn in: slices of a surface next to each other in
/// the same page, of one value which was joined, share a view; anything
/// else has a view of its own. `handle` says where a value is.
pub(crate) fn slices_of(
    drawn: &[DrawItem],
    handle: impl Fn(oneiroi_core::store::ContentKey) -> Option<Handle>,
) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut start = 0;
    for at in 1..=drawn.len() {
        let joins = at < drawn.len() && {
            let (before, next) = (&drawn[at - 1], &drawn[at]);
            let alone = |drawn: &DrawItem| {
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
mod tests {
    use super::*;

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
            detail: Detail::Triangles(1),
            colors: LodColors::Shaded,
            orbit: Some((0.5, 0.4)),
            metrics: Metrics::Off,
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
            detail: Detail::Triangles(1),
            colors: LodColors::Shaded,
            orbit: None,
            metrics: Metrics::Off,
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
        metrics: Metrics,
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
                detail: Detail::Error(pixels),
                colors: LodColors::Shaded,
                metrics: self.metrics,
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
            metrics: Metrics::Off,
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
            bench.frame(camera(views[0], 0.0), 0.5, &small);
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
            Err(_) => vec![(2560, 1440)],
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
                    bench.metrics = Metrics::Off;
                    for _ in 0..frames.min(30) {
                        bench.frame(camera(view, 0.0), 0.5, &target);
                    }
                    let mut all = Vec::new();
                    for frame in 0..frames {
                        all.push(bench.frame(camera(view, turn(frame)), 0.5, &target));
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
                    bench.metrics = Metrics::Gpu;
                    let mut passes: BTreeMap<&str, Vec<Duration>> = BTreeMap::new();
                    for _ in 0..frames.min(100) {
                        let frame = bench.frame(camera(view, 0.0), 0.5, &target);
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
            bench.metrics = Metrics::Off;
            let mut all = Vec::new();
            let mut lowering = Vec::new();
            for frame in 0..frames.min(100) {
                let start = Instant::now();
                assert!(document.set_param("seed", &format!("{}", frame + 10)));
                lowering.push(start.elapsed());
                all.push(bench.frame(camera(views[1], 0.0), 0.5, &target));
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
