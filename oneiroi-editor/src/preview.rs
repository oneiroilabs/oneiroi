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
        BAKED_ORDER, BakeDomain, BakePlan, Generated, MaterialSettings, baked_material,
        default_baked_material, default_material, standard_material,
    },
    node::{NodeRegistry, Topology},
    shader::LodColors,
    store::Handle,
};
use oneiroi_wgpu::{
    AutoDetail, DetailBudget, DrawStage, DrawView, Instanced, MeshData, MeshPreview, PipelineCache,
    Scattered, SharedMaterial, ViewMaterial, ViewRun,
    bake::{BakeMaterial, Baker},
    images::ImageId,
    light::{Environment, HDR_FORMAT, SHADOW_SIZE, Sky, SunShadow, Tonemapper},
    orbit::OrbitCamera,
};

use crate::document::{Drawn, Scene, Session, Shown};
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
        // Whatever moves the camera changes how many triangles it takes.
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
    /// A request to aim the camera which nobody answered yet.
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
            drawing: Drawing::Nothing,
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
            match pipeline.drawing {
                Drawing::Nothing => {}
                Drawing::Value => pipeline.stage.render_all(encoder, hdr, None),
                Drawing::Mesh => pipeline.mesh.render(encoder, hdr, None),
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
        compiled(session, &pipeline.stage);
        // What arrived of what was measured of earlier frames, before this
        // one is measured the way the monitor asks.
        session.set_metrics(self.metrics);
        pipeline.stage.set_metrics(device, queue, self.metrics);
        pipeline.stage.receive_pass_times();
        session.draw_times.clear();
        session
            .draw_times
            .extend_from_slice(pipeline.stage.pass_times());
        session.measures_gpu = pipeline.stage.measures_gpu();
        {
            let _span = crate::profile::span("prepare.run");
            session.run();
        }
        session.receive_times();

        // The light which was picked, once it is ready.
        if let Some(environment) = pipeline.lights.update(
            session.environment.as_ref(),
            &pipeline.environment,
            device,
            queue,
        ) {
            pipeline.stage.use_environment(environment.clone());
            pipeline.environment = environment;
        }
        if session.light != *pipeline.lights.light() {
            session.light = pipeline.lights.light().clone();
            wake();
        }

        // Only asked for where they are used, and before the work of the
        // frame is handed over: what they need comes back with it.
        let sun = pipeline.environment.sky().sun_illuminance > 0.0;
        let awaited = session.awaiting();
        let bounds_shown = (sun || self.frame.is_some())
            .then(|| session.bounds())
            .flatten();
        if !(sun || self.frame.is_some()) {
            session.forget_awaited_bounds();
        }
        let scene = session.scene_to_draw();
        if session.awaiting() && !awaited {
            wake();
        }
        let mut camera = self.camera;
        if let Some(request) = self.frame
            && let Some((center, radius)) = bounds_shown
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

        // Images decoded since the last frame, in place of their checker
        // or of what their file was before it was saved again.
        let images = pipeline.stage.images(device, queue);
        let images_changed = pipeline.textures.update(images, device, queue);
        if images_changed {
            session.bake_errors.clear();
        }
        // What went wrong is shown by the interface, which was laid out
        // before this was known.
        if session.image_errors != pipeline.textures.errors() {
            session.image_errors = pipeline.textures.errors().to_vec();
            wake();
        }

        pipeline.drawing = Drawing::Nothing;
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
            Shown::Nothing => {}
            Shown::Drawn(drawn) => {
                // Every value into a view of its own, all seen the same way.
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
                let mut counted = Some(0);
                let mut turned_away = Some(0);
                // The sun casts the shadows of every surface, each drawn
                // into its shadow map in a view of its own after the views
                // of the camera. Copies on points cast none yet.
                let sky = *pipeline.environment.sky();
                let shadow = sun
                    .then(|| session.last_bounds())
                    .flatten()
                    .map(|(center, radius)| SunShadow::around(&sky, center, radius));
                pipeline.stage.cast_shadows(shadow);
                let shadow_view = shadow.map(|shadow| DrawView {
                    view_projection: shadow.view_projection,
                    rings: 1,
                    auto: view.auto.map(|auto| AutoDetail {
                        error: SHADOW_ERROR,
                        viewport: (SHADOW_SIZE as f32, SHADOW_SIZE as f32),
                        colors: LodColors::Shaded,
                        count: false,
                        ..auto
                    }),
                    ..view
                });
                pipeline.materials.update(
                    &mut pipeline.bakes,
                    &mut pipeline.textures,
                    session,
                    &scene,
                );
                let materials = &pipeline.materials;
                let constants = materials.constants();
                // Runs of a joined value, next to each other in the same
                // page, are drawn in one view: a draw for every shader of
                // their materials.
                let spans = {
                    let store = session.engine_mut().parts_mut().0;
                    runs_of(drawn, |key| store.get(key))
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
                    match &drawn[span.clone()] {
                        [drawn] => pipeline
                            .stage
                            .use_material(index, materials.of(drawn, &constants)),
                        _ => {
                            let store = session.engine_mut().parts_mut().0;
                            let start = store.get(key).map_or(0, |handle| handle.offset);
                            let runs: Vec<ViewRun> = drawn[span.clone()]
                                .iter()
                                .map(|run| ViewRun {
                                    first: store.get(run.key).map_or(0, |handle| {
                                        (handle.offset - start) / drawable.ty.words
                                    }),
                                    material: materials.of(run, &constants),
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
                                Handle {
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
                                    single_step: summary.single_step,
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
                                    single_step: summary.single_step,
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
                if pipeline.uploaded != Some(scene.generation) {
                    pipeline.uploaded = Some(scene.generation);
                    let mesh = session.mesh(&scene);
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
        drawn: &Drawn,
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

/// The views `drawn` is drawn in: runs of a surface next to each other in
/// the same page, of one value which was joined, share a view; anything
/// else has a view of its own. `handle` says where a value is.
pub(crate) fn runs_of(
    drawn: &[Drawn],
    handle: impl Fn(oneiroi_core::store::ContentKey) -> Option<Handle>,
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
