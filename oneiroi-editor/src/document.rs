//! What the editor edits: one graph, and the engine which previews it.
//!
//! Nothing in here knows about the user interface, so all of it can be
//! tested without opening a window.

use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};

use glam::{Vec2, Vec3};
use oneiroi_core::program::{BuildError, ProgramId};
use oneiroi_core::{
    engine::{Engine, Instance, Metrics, Overflow},
    material::IMAGE,
    node::{Cardinality, Drawable, Items, NodeRegistry, PortType},
    store::ContentKey,
    tasks::RayonPool,
    types::{CopyRow, DataType, Scalar, Trait, TypeInfo},
};
use oneiroi_graph::{
    About, Carried, Context, EnvironmentImage, FileError, Graph, GraphParam, Inline, Input, JOINED,
    Library, LibraryError, LowerError, LowerErrorKind, NodeId, NodeKind, Note, Value,
    history::{History, Part},
};
use oneiroi_nodes::{
    curve::{
        CURVE_2D, Interpolation, curve_through,
        curve2d::INTERPOLATIONS,
        nurbs::{CurveSegment, clamped_uniform_knots},
    },
    meta::{
        Kind, KindText, MetaRegistry, TypeMeta,
        gizmo::{Gizmo, GizmoInputs, GizmoMeta, Handle, Point as GizmoPoint},
        label_of, markdown,
    },
};
use oneiroi_render::orbit::OrbitCamera;
use oneiroi_wgpu::{
    DeferredExecutor, DrawItem, DrawItems, ItemMaterial, LevelStats, PassTime, ShapeSummary,
    shader::SCATTER_COPY_WORDS,
};

use crate::environment::Light;
use crate::monitor::FrameTimes;

/// How many 32-bit words of results the preview keeps around.
const BUDGET_WORDS: u64 = 1 << 26;

/// What a pin carries, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinType {
    Exact(TypeInfo),
    Trait(Trait),
    /// The node is not registered, so nothing is known about its pins.
    Unknown,
}

impl PinType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Exact(ty) => ty.name,
            Self::Trait(tr) => tr.name,
            Self::Unknown => "?",
        }
    }
}

impl From<PortType> for PinType {
    fn from(ty: PortType) -> Self {
        match ty {
            PortType::Exact(ty) => Self::Exact(ty),
            PortType::Trait(tr) => Self::Trait(tr),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortView {
    pub name: String,
    /// What it is called where it is shown.
    pub label: String,
    /// How the node uses it, as markdown.
    pub doc: String,
    pub ty: PinType,
    /// How many elements it carries.
    pub cardinality: Cardinality,
    /// The value of an input nothing is set on.
    pub default: Vec<u32>,
    /// Whether an input has to be linked, see `PortDefault::NONE`. One
    /// which is not, and has no default, gets nothing.
    pub required: bool,
    /// The names of what an input of a single `u32` can say, if it is one
    /// to pick from.
    pub choices: Vec<String>,
    /// The type of the default of an input which takes a trait, like a
    /// number which can be one per pixel too: what is typed in is one.
    pub default_ty: Option<TypeInfo>,
    /// What an output carries in this graph, as far as it runs, and an output of
    /// the graph gets: a part for each type and material.
    pub parts: Vec<Carried>,
}

impl PortView {
    /// A pin without text which nothing is typed into.
    pub(crate) fn new(name: impl Into<String>, ty: PinType, cardinality: Cardinality) -> Self {
        Self {
            name: name.into(),
            label: String::new(),
            doc: String::new(),
            ty,
            cardinality,
            default: Vec::new(),
            required: false,
            choices: Vec::new(),
            default_ty: None,
            parts: Vec::new(),
        }
    }

    /// The type of what can be typed in: of the port, or of its default.
    pub fn typed(&self) -> Option<TypeInfo> {
        match self.ty {
            PinType::Exact(ty) => Some(ty),
            PinType::Trait(_) | PinType::Unknown => self.default_ty,
        }
    }
}

/// What a parameter or an output of a graph is named after a port which is
/// called `label`: the port, unless its name says something else than what people
/// see of it, like the `segments` of a curve.
fn name_after(port: &str, label: &str) -> String {
    match label_of(port) == label {
        true => port.into(),
        false => label.to_lowercase(),
    }
}

/// The pins of `outputs`. A value of several parts, like a tree of wood and
/// leaves, comes as an output of the same name for each, and is one pin: of
/// their type if they share one, else of any.
fn one_for_each_name(outputs: impl Iterator<Item = PortView>) -> Vec<PortView> {
    let mut pins: Vec<PortView> = Vec::new();
    for output in outputs {
        match pins.iter_mut().find(|pin| pin.name == output.name) {
            Some(pin) => {
                if pin.ty != output.ty {
                    pin.ty = PinType::Unknown;
                }
                pin.cardinality = match output.ty {
                    PinType::Exact(ty) if ty.parts => Cardinality::Grouped,
                    _ => Cardinality::Many,
                };
            }
            None => pins.push(output),
        }
    }
    pins
}

/// The pin of an input or output node which makes a new parameter or
/// output of what is linked to it.
pub const NEW_PORT: &str = "+";

/// A port called like `name`, with a number behind it if `taken` says that
/// one is taken already.
fn unique(name: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|number| match number {
            1 => name.to_string(),
            _ => format!("{name} {number}"),
        })
        .find(|name| !taken(name))
        .unwrap()
}

fn new_port() -> PortView {
    PortView::new(NEW_PORT, PinType::Unknown, Cardinality::Many)
}

/// Which side of a node a port is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Input,
    Output,
}

/// A node as it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    pub title: String,
    /// What the node does, as markdown.
    pub doc: String,
    pub inputs: Vec<PortView>,
    pub outputs: Vec<PortView>,
    /// Whether the registry knows the node.
    pub known: bool,
}

/// What the preview shows of the displayed node.
#[derive(Debug, Clone)]
pub enum PreviewContent {
    Nothing,
    /// Values drawn as they are, all together: every output of the node
    /// which can be.
    Items(Vec<DrawItem>),
    /// A triangle mesh, from a node which makes one.
    Mesh {
        positions: ContentKey,
        indices: ContentKey,
        normals: Option<ContentKey>,
    },
}

impl PartialEq for PreviewContent {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nothing, Self::Nothing) => true,
            (Self::Items(a), Self::Items(b)) => a == b,
            (
                Self::Mesh {
                    positions: a,
                    indices: b,
                    normals: c,
                },
                Self::Mesh {
                    positions: x,
                    indices: y,
                    normals: z,
                },
            ) => (a, b, c) == (x, y, z),
            _ => false,
        }
    }
}

/// What is shown after an edit, and the materials it is drawn with.
pub struct Scene {
    /// Different whenever something else is shown.
    pub generation: u64,
    pub shown: PreviewContent,
    /// The materials of `shown`, see [`DrawItem::material`]. `None` where not
    /// all of the constants of one are there.
    pub materials: Vec<Option<ItemMaterial>>,
    /// Keeps the values from being evicted for as long as the scene may be
    /// drawn, which can be some frames after the next edit.
    holder: Arc<()>,
}

impl Scene {
    fn new(
        generation: u64,
        shown: PreviewContent,
        materials: Vec<Option<ItemMaterial>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            generation,
            shown,
            materials,
            holder: Arc::new(()),
        })
    }

    /// Every value it is drawn from.
    fn keys(&self) -> impl Iterator<Item = ContentKey> {
        let (drawn, mesh) = match &self.shown {
            PreviewContent::Nothing => (&[][..], None),
            PreviewContent::Items(drawn) => (&drawn[..], None),
            PreviewContent::Mesh {
                positions,
                indices,
                normals,
            } => (&[][..], Some([Some(*positions), Some(*indices), *normals])),
        };
        let shapes = drawn.iter().filter_map(|drawn| drawn.shape);
        let constants = self.materials.iter().flatten();
        drawn
            .iter()
            .map(|drawn| drawn.key)
            .chain(shapes.flat_map(|(elements, groups)| [elements, groups]))
            .chain(mesh.into_iter().flatten().flatten())
            .chain(constants.flat_map(|material| material.constants.iter().copied()))
    }
}

/// A triangle mesh of the displayed node.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewMesh {
    pub positions: Vec<Vec3>,
    pub normals: Option<Vec<Vec3>>,
    pub indices: Vec<u32>,
}

/// The part of a document which computes: the engine and what it is asked
/// to show.
///
/// It is shared between the application, which plans, and the preview,
/// which has the graphics device and therefore is where things run.
pub struct Session {
    engine: Engine<DeferredExecutor>,
    instance: Option<Instance>,
    /// What the last edit made.
    scene: Arc<Scene>,
    /// What is drawn: `scene`, or one before it while the CPU waits for
    /// what it has to know to draw that.
    drawn: Arc<Scene>,
    /// The scene to draw next, whose values are on their way from the GPU.
    /// One at a time: while a drag makes another every frame, what is drawn
    /// follows it a few frames behind.
    awaited: Option<Arc<Scene>>,
    /// Whether the store holds the values of `scene`.
    held: bool,
    /// The request the camera was aimed for last, and where it rests since:
    /// without what [`Preview::orbit`](crate::preview::Preview::orbit) adds.
    pub framed: Option<(u64, OrbitCamera)>,
    /// How many nodes ran for what is shown since it was last planned.
    ran: usize,
    /// How many of those ran on the GPU.
    ran_on_gpu: usize,
    /// The levels of the last run which ran something, in order, with
    /// the device's time once it arrived, see [`Session::receive_times`].
    pub levels: Vec<LevelStats>,
    /// The passes of the draw of the latest frame whose timestamps
    /// arrived, while the device is measured.
    pub draw_times: Vec<PassTime>,
    /// Whether the draw measures the device's time, see [`Metrics::Gpu`].
    pub measures_gpu: bool,
    /// What the preview draws surfaces with, once it drew one.
    pub drawn_with: Option<&'static str>,
    /// How many triangles the preview drew the last time they were counted.
    pub triangles: Option<u32>,
    /// How many triangles the pieces in view which face away would have
    /// had, counted with `triangles`. They are not drawn.
    pub turned_away: Option<u32>,
    /// How many more frames the preview wants, to find the detail of its
    /// budget of triangles.
    pub settling: u32,
    /// Whether a material waits for its bake, which is drawn the first
    /// frame after its shader is made: drawn again until then.
    pub baking: bool,
    /// The graphs which ran for fewer elements than they were given.
    overflows: Vec<Overflow>,
    /// The shapes of the instances which are shown.
    summaries: Vec<Arc<ShapeSummary>>,
    /// The spheres around the values which are shown.
    bounds: Bounds,
    /// The camera the preview drew with last, which gizmos are drawn with.
    pub camera: Option<OrbitCamera>,
    /// How long the last frames took, for the performance monitor.
    pub times: FrameTimes,
    /// Why images of materials could not be loaded, by their path. Stays when no
    /// material shown reads the image.
    pub image_errors: Vec<(Arc<str>, String)>,
    /// Why materials could not be baked, one line each.
    pub bake_errors: Vec<String>,
    /// What the preview is lit with, the sky if there is none.
    pub environment: Option<EnvironmentImage>,
    /// What became of [`Session::environment`].
    pub light: Light,
}

/// Where the nodes of the graph run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compute {
    /// On the GPU where a node has a kernel, on the CPU otherwise.
    Gpu,
    /// All on the CPU, as `ONEIROI_COMPUTE` asks.
    CpuAsked,
    /// All on the CPU: the device can not run kernels.
    CpuOnly,
}

/// What the preview counted, for the performance monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// How many nodes ran for what is shown since it was last planned.
    pub ran: usize,
    /// How many of those ran on the GPU.
    pub ran_on_gpu: usize,
    pub compute: Compute,
    /// What surfaces are drawn with, once one was drawn.
    pub drawn_with: Option<&'static str>,
    /// The triangles drawn, and those facing away which were not.
    pub triangles: Option<(u32, u32)>,
}

/// Center and radius.
type Sphere = (Vec3, f32);

/// The spheres around what is shown, which take reading every row of its
/// instances to find.
#[derive(Default)]
struct Bounds {
    /// Around all of it, for the generation of the session it was found for.
    scene: Option<(u64, Option<Sphere>)>,
    /// The scene whose values are on their way from the GPU, one at a time
    /// like [`Session::awaited`].
    awaited: Option<Arc<Scene>>,
    /// Around each value, `None` around an empty one.
    values: HashMap<BoundsKey, Option<Sphere>>,
}

/// The keys of a value and of the shape its instances refer to.
type BoundsKey = (ContentKey, Option<(ContentKey, ContentKey)>);

/// A sphere around the box around `spheres`.
fn around(spheres: impl Iterator<Item = Sphere>) -> Option<Sphere> {
    let (min, max) = spheres.fold((Vec3::MAX, Vec3::MIN), |(min, max), (center, radius)| {
        (min.min(center - radius), max.max(center + radius))
    });
    (min.x <= max.x).then(|| ((min + max) * 0.5, (max - min).length() * 0.5))
}

/// The editor has the machine to itself: kernels split their work up over
/// a pool of a thread per core, shared by every document.
fn executor() -> DeferredExecutor {
    static TASKS: LazyLock<Arc<RayonPool>> = LazyLock::new(|| Arc::new(RayonPool::new(None)));
    let mut executor = DeferredExecutor::default();
    executor.set_tasks(TASKS.clone());
    executor
}

impl Session {
    fn new() -> Self {
        let scene = Scene::new(0, PreviewContent::Nothing, Vec::new());
        Self {
            engine: Engine::new(executor()),
            instance: None,
            drawn: scene.clone(),
            scene,
            awaited: None,
            held: false,
            framed: None,
            ran: 0,
            ran_on_gpu: 0,
            levels: Vec::new(),
            draw_times: Vec::new(),
            measures_gpu: false,
            drawn_with: None,
            triangles: None,
            turned_away: None,
            settling: 0,
            baking: false,
            overflows: Vec::new(),
            summaries: Vec::new(),
            bounds: Bounds::default(),
            camera: None,
            times: FrameTimes::default(),
            image_errors: Vec::new(),
            bake_errors: Vec::new(),
            environment: None,
            light: Light::Ready,
        }
    }

    /// What the preview counted. Reads only what is known, nothing runs.
    pub fn counts(&self) -> Counts {
        let cpu_only = self
            .engine
            .executor()
            .gpu()
            .is_some_and(|gpu| !gpu.is_supported());
        let compute = match (cpu_only, oneiroi_wgpu::compute_disabled()) {
            (false, _) => Compute::Gpu,
            (true, true) => Compute::CpuAsked,
            (true, false) => Compute::CpuOnly,
        };
        Counts {
            ran: self.ran,
            ran_on_gpu: self.ran_on_gpu,
            compute,
            drawn_with: self.drawn_with,
            triangles: self.triangles.zip(self.turned_away),
        }
    }

    /// Material `index` of `scene`, see [`DrawItem::material`], and where each
    /// of its constants is on the GPU: `None` until all are.
    pub fn material<'a>(
        &'a self,
        scene: &'a Scene,
        index: u32,
    ) -> Option<(
        &'a ItemMaterial,
        impl Iterator<Item = (&'a iced::wgpu::Buffer, oneiroi_core::store::Handle)>,
    )> {
        let material = scene.materials.get(index as usize)?.as_ref()?;
        let gpu = self.engine.executor().gpu()?;
        let place = move |&key: &ContentKey| {
            let handle = self.engine.store().get(key)?;
            Some((gpu.page(handle.page)?, handle))
        };
        let placed = material.constants.iter().all(|key| place(key).is_some());
        placed.then(|| (material, material.constants.iter().filter_map(place)))
    }

    /// What the materials shown and their light are missing, if anything.
    fn complaint(&self) -> Option<String> {
        let read = |path: &Arc<str>| {
            let mut materials = self.scene.materials.iter().flatten();
            materials.any(|material| material.textures.iter().any(|image| image.path == *path))
        };
        let image = self.image_errors.iter().find(|(path, _)| read(path));
        image
            .map(|(_, error)| error)
            .or(self.bake_errors.first())
            .or(match &self.light {
                Light::Failed(error) => Some(error),
                Light::Ready | Light::Loading => None,
            })
            .cloned()
    }

    pub fn engine(&self) -> &Engine<DeferredExecutor> {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut Engine<DeferredExecutor> {
        &mut self.engine
    }

    /// What the last edit made. The preview draws
    /// [`Session::scene_to_draw`].
    pub fn scene(&self) -> &Arc<Scene> {
        &self.scene
    }

    fn show(&mut self, shown: PreviewContent, materials: Vec<Option<ItemMaterial>>) {
        let same = self.scene.shown == shown;
        let generation = self.scene.generation + u64::from(!same);
        self.scene = Scene::new(generation, shown, materials);
        self.held = false;
        if same {
            return;
        }
        // Drops what is known of values which are not drawn.
        let scenes = [Some(&self.scene), Some(&self.drawn), self.awaited.as_ref()];
        let used: HashSet<BoundsKey> = scenes
            .into_iter()
            .flatten()
            .filter_map(|scene| match &scene.shown {
                PreviewContent::Items(drawn) => Some(drawn),
                _ => None,
            })
            .flatten()
            .map(|drawn| (drawn.key, drawn.shape))
            .collect();
        let shapes: HashSet<_> = used.iter().filter_map(|(_, shape)| *shape).collect();
        self.summaries
            .retain(|summary| shapes.contains(&summary.key));
        self.bounds.values.retain(|key, _| used.contains(key));
    }

    /// The scene to draw now: what the last edit made once the CPU knows
    /// what it takes to draw it, until then the one before. Never waits for
    /// the GPU, see [`Session::awaiting`].
    pub fn scene_to_draw(&mut self) -> Arc<Scene> {
        self.run();
        while !Arc::ptr_eq(&self.drawn, &self.scene) {
            let next = self.awaited.take().unwrap_or_else(|| self.scene.clone());
            // Shapes copies refer to are summed up on the CPU, and meshes
            // are uploaded from there.
            let keys: Vec<ContentKey> = match &next.shown {
                PreviewContent::Nothing => Vec::new(),
                PreviewContent::Items(drawn) => drawn
                    .iter()
                    .filter_map(|drawn| drawn.shape)
                    .filter(|key| !self.summaries.iter().any(|summary| summary.key == *key))
                    .flat_map(|(elements, groups)| [elements, groups])
                    .collect(),
                PreviewContent::Mesh { .. } => next.keys().collect(),
            };
            if !self.arrived(&keys) {
                self.awaited = Some(next);
                break;
            }
            self.drawn = next;
        }
        self.drawn.clone()
    }

    /// Whether anything is on its way from the GPU which what is drawn
    /// waits for: drawn again until it arrived.
    pub fn awaiting(&self) -> bool {
        self.awaited.is_some() || self.bounds.awaited.is_some()
    }

    /// Whether the CPU has all of `keys` which are in the store. Asks for
    /// what only the GPU has if not.
    fn arrived(&mut self, keys: &[ContentKey]) -> bool {
        let (store, executor) = self.engine.parts_mut();
        let Some(gpu) = executor.gpu_mut() else {
            return true;
        };
        gpu.receive(store);
        let away = |key: &ContentKey| store.contains(*key) && !store.is_resident(*key);
        let arrived = !keys.iter().any(away);
        if !arrived {
            gpu.request(store, keys);
        }
        arrived
    }

    /// Runs what was planned. On the GPU once a device is attached to the
    /// executor, on the CPU before that.
    pub fn run(&mut self) -> usize {
        let ran = match self.engine.pending() {
            0 => 0,
            _ => self.run_pending(),
        };
        if !self.held {
            self.held = true;
            let store = self.engine.parts_mut().0;
            store.hold_all(self.scene.keys(), &self.scene.holder);
        }
        if ran > 0 {
            self.engine.end_frame(BUDGET_WORDS);
        }
        ran
    }

    fn run_pending(&mut self) -> usize {
        let start = std::time::Instant::now();
        let pending = self.engine.pending();
        let on_gpu = |engine: &Engine<DeferredExecutor>| {
            engine.executor().gpu().map_or(0, |gpu| gpu.stats().gpu)
        };
        let before = on_gpu(&self.engine);
        let ran = self.engine.flush();
        self.ran += ran;
        self.ran_on_gpu += on_gpu(&self.engine) - before;
        self.overflows = self.engine.overflows().to_vec();
        let took = start.elapsed();
        self.times.ran_graph(took);
        crate::profile::record("session.run", took);
        crate::profile::mark(format!(
            "session.run: {pending} pending, {ran} ran, {} on the GPU, {:.1} ms",
            on_gpu(&self.engine) - before,
            took.as_secs_f64() * 1e3
        ));
        ran
    }

    /// What the graph measures of itself from now on, see
    /// [`DeferredExecutor::set_metrics`].
    pub fn set_metrics(&mut self, metrics: Metrics) {
        let executor = self.engine.executor_mut();
        if executor.metrics() != metrics {
            executor.set_metrics(metrics);
        }
    }

    /// Takes over the levels of the last run, and the device's time of
    /// those whose timestamps arrived since. Never waits for the device.
    pub fn receive_times(&mut self) {
        if let Some(gpu) = self.engine.executor_mut().gpu_mut() {
            gpu.receive_times();
            // Only a run which ran something has levels, so they are those
            // of the last run which did.
            self.levels.clear();
            self.levels.extend_from_slice(gpu.levels());
        }
    }

    /// The mesh `scene` shows. The CPU has it already if the scene is
    /// [to be drawn](Session::scene_to_draw), else it is waited for.
    pub fn mesh(&mut self, scene: &Scene) -> Option<PreviewMesh> {
        let PreviewContent::Mesh {
            positions,
            indices,
            normals,
        } = scene.shown
        else {
            return None;
        };
        self.run();
        let positions = self.engine.fetch_key::<Vec3>(positions)?.to_vec();
        let indices = self.engine.fetch_key::<u32>(indices)?.to_vec();
        let normals = normals
            .and_then(|key| self.engine.fetch_key::<Vec3>(key))
            .map(<[Vec3]>::to_vec);
        (!positions.is_empty() && !indices.is_empty()).then_some(PreviewMesh {
            positions,
            normals,
            indices,
        })
    }

    /// What drawing instances needs to know of their shape: a sphere
    /// around each of its groups, how many elements it has and how many
    /// its longest group has. The shape is brought over once, and its
    /// summary kept while it stays the same.
    pub fn shape_summary(
        &mut self,
        drawable: &Drawable,
        elements: ContentKey,
        groups: ContentKey,
    ) -> Option<&Arc<ShapeSummary>> {
        let key = (elements, groups);
        if !self.summaries.iter().any(|summary| summary.key == key) {
            let words = self.engine.fetch_key::<u32>(elements)?.to_vec();
            let offsets = self.engine.fetch_key::<u32>(groups)?;
            let summary = ShapeSummary::new(drawable, key, &words, offsets)?;
            self.summaries.push(Arc::new(summary));
        }
        self.known_summary(key)
    }

    /// The [`Session::shape_summary`] of a shape which was asked for before.
    pub fn known_summary(&self, shape: (ContentKey, ContentKey)) -> Option<&Arc<ShapeSummary>> {
        self.summaries.iter().find(|summary| summary.key == shape)
    }

    /// A sphere around all instances: the one around each group of the
    /// shape, put where every instance is, and a sphere around those.
    fn copies_bounds(
        &mut self,
        rows: ContentKey,
        drawable: &Drawable,
        elements: ContentKey,
        groups: ContentKey,
    ) -> Option<Sphere> {
        let spheres = self
            .shape_summary(drawable, elements, groups)?
            .spheres
            .clone();
        let rows = self.engine.fetch_key::<CopyRow>(rows)?;
        around(rows.iter().filter_map(|row| {
            let [x, y, z, radius] = *spheres.get(row.group as usize)?;
            (radius >= 0.0).then(|| {
                let center = row.transform.point(Vec3::new(x, y, z));
                (center, radius * row.transform.scale.abs())
            })
        }))
    }

    /// A sphere around copies on points: around the shape the points are
    /// spread over, as far out as the largest copy reaches.
    fn scattered_bounds(
        &mut self,
        key: ContentKey,
        drawable: &Drawable,
        source: &Drawable,
        elements: ContentKey,
        groups: ContentKey,
    ) -> Option<Sphere> {
        let reach = self
            .shape_summary(drawable, elements, groups)?
            .spheres
            .iter()
            .filter(|sphere| sphere[3] >= 0.0)
            .map(|[x, y, z, radius]| Vec3::new(*x, *y, *z).length() + radius)
            .fold(0.0, f32::max);
        let words = self.engine.fetch_key::<u32>(key)?;
        // Each element is its source, its recipe, and then what is said of its
        // copies: the largest scale they have, first of all.
        let stride = drawable.ty.words as usize;
        let source_words = source.ty.words as usize;
        let at = stride - SCATTER_COPY_WORDS as usize;
        let mut sources = Vec::with_capacity(words.len() / stride * source_words);
        let mut scale = 0.0f32;
        for element in words.chunks_exact(stride) {
            sources.extend_from_slice(&element[..source_words]);
            scale = scale.max(f32::from_bits(element[at]).abs());
        }
        let (center, radius) = (source.bounds)(&sources)?;
        Some((center, radius + reach * scale))
    }

    /// A sphere around a value which is drawn, found once for as long as
    /// it is shown.
    fn drawn_bounds(&mut self, drawn: &DrawItem) -> Option<Sphere> {
        let key = (drawn.key, drawn.shape);
        if let Some(known) = self.bounds.values.get(&key) {
            return *known;
        }
        let drawable = &drawn.drawable;
        let sphere = match (drawn.shape, drawn.source) {
            (None, _) => (drawable.bounds)(self.engine.fetch_key::<u32>(drawn.key)?),
            (Some((elements, groups)), Some(source)) => {
                self.scattered_bounds(drawn.key, drawable, &source, elements, groups)
            }
            (Some((elements, groups)), None) => {
                self.copies_bounds(drawn.key, drawable, elements, groups)
            }
        };
        self.bounds.values.insert(key, sphere);
        sphere
    }

    /// Center and radius of a sphere around what is shown, `None` around
    /// nothing. Never waits for the GPU: also `None` while values are
    /// on their way, see [`Session::last_bounds`] for then.
    pub fn bounds(&mut self) -> Option<Sphere> {
        self.run();
        loop {
            if let Some((generation, sphere)) = self.bounds.scene
                && generation == self.scene.generation
            {
                return sphere;
            }
            let scene = (self.bounds.awaited.take()).unwrap_or_else(|| self.scene.clone());
            let keys: Vec<ContentKey> = match &scene.shown {
                PreviewContent::Nothing => Vec::new(),
                PreviewContent::Items(drawn) => drawn
                    .iter()
                    .filter(|drawn| !self.bounds.values.contains_key(&(drawn.key, drawn.shape)))
                    .flat_map(|drawn| {
                        let shape = drawn.shape.map(|(elements, groups)| [elements, groups]);
                        [drawn.key].into_iter().chain(shape.into_iter().flatten())
                    })
                    .collect(),
                PreviewContent::Mesh { positions, .. } => vec![*positions],
            };
            if !self.arrived(&keys) {
                self.bounds.awaited = Some(scene);
                return None;
            }
            let sphere = match &scene.shown {
                PreviewContent::Nothing => None,
                PreviewContent::Items(drawn) => {
                    around(drawn.iter().filter_map(|drawn| self.drawn_bounds(drawn)))
                }
                PreviewContent::Mesh { positions, .. } => {
                    (self.engine.fetch_key::<Vec3>(*positions))
                        .and_then(|positions| around(positions.iter().map(|&p| (p, 0.0))))
                }
            };
            self.bounds.scene = Some((scene.generation, sphere));
        }
    }

    /// Stops waiting for the bounds of a scene, for frames which have no
    /// use for them.
    pub fn forget_awaited_bounds(&mut self) {
        self.bounds.awaited = None;
    }

    /// The sphere [`Session::bounds`] found last, which may be around what
    /// was shown a few frames ago.
    pub fn last_bounds(&self) -> Option<Sphere> {
        self.bounds.scene.and_then(|(_, scene)| scene)
    }
}

pub fn format_value(value: &Value) -> String {
    let join = |values: Vec<String>| values.join(", ");
    match value {
        Value::F32(values) => join(values.iter().map(|v| v.to_string()).collect()),
        Value::U32(values) => join(values.iter().map(|v| v.to_string()).collect()),
        Value::Text(text) => text.clone(),
    }
}

/// Reads numbers separated by commas or spaces.
pub fn parse_value(text: &str, scalar: Scalar) -> Option<Value> {
    let numbers = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty());
    Some(match scalar {
        Scalar::F32 => Value::F32(numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?),
        Scalar::U32 => Value::U32(numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?),
    })
}

fn words_to_value(words: &[u32], scalar: Scalar) -> Value {
    match scalar {
        Scalar::F32 => Value::F32(bytemuck::cast_slice(words).to_vec()),
        Scalar::U32 => Value::U32(words.to_vec()),
    }
}

fn value_words(value: &Value) -> Vec<u32> {
    match value {
        Value::F32(values) => bytemuck::cast_slice(values).to_vec(),
        Value::U32(values) => values.clone(),
        // Names are no numbers: an input which takes one is typed into as
        // text, see `Document::set_input`.
        Value::Text(_) => Vec::new(),
    }
}

/// One number of every element of a type, as it is typed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    /// What it is called: the axis of a vector, the name of a field, both
    /// for a vector which is one of many fields, or nothing at all for a
    /// plain number.
    pub label: String,
    /// `x`, `y`, `z` or `w` if it is one of a vector.
    pub axis: Option<&'static str>,
    pub scalar: Scalar,
}

const AXES: [&str; 4] = ["x", "y", "z", "w"];

/// The numbers an element of `ty` is typed in as, one after the other like
/// its words. None for a type which is not typed in but linked, like a
/// curve: one with matrices, padding or more than four numbers.
pub fn components(ty: &TypeInfo) -> Option<Vec<Component>> {
    use oneiroi_core::types::{FieldType, Layout};

    fn of(
        field: &'static str,
        ty: FieldType,
        vectors: usize,
        out: &mut Vec<Component>,
    ) -> Option<()> {
        let axes = match ty {
            FieldType::F32 | FieldType::U32 => 0,
            FieldType::Vec2 => 2,
            FieldType::Vec3 => 3,
            FieldType::Vec4 => 4,
            FieldType::Mat4 | FieldType::Pad(_) | FieldType::Struct { .. } => return None,
        };
        let scalar = match ty {
            FieldType::U32 => Scalar::U32,
            _ => Scalar::F32,
        };
        if axes == 0 {
            out.push(Component {
                label: field.into(),
                axis: None,
                scalar,
            });
        }
        for axis in &AXES[..axes] {
            // A vector among other vectors needs the name of its field.
            let label = match vectors > 1 {
                true => format!("{field} {axis}"),
                false => axis.to_string(),
            };
            out.push(Component {
                label,
                axis: Some(axis),
                scalar,
            });
        }
        Some(())
    }

    let mut out = Vec::new();
    match ty.layout {
        Layout::Value(field) => of("", field, 1, &mut out)?,
        Layout::Struct(fields) => {
            let is_vector = |field: &&oneiroi_core::types::Field| {
                matches!(
                    field.ty,
                    FieldType::Vec2 | FieldType::Vec3 | FieldType::Vec4
                )
            };
            let vectors = fields.iter().filter(is_vector).count();
            for field in fields {
                of(field.name, field.ty, vectors, &mut out)?;
            }
        }
    }
    (out.len() <= 4 && out.len() == ty.words as usize).then_some(out)
}

/// A number as it is shown to edit.
fn format_word(word: u32, scalar: Scalar) -> String {
    match scalar {
        Scalar::F32 => f32::from_bits(word).to_string(),
        Scalar::U32 => word.to_string(),
    }
}

/// A number typed in, as its word: a finite one for a float.
pub fn parse_word(text: &str, scalar: Scalar) -> Option<u32> {
    let text = text.trim();
    match scalar {
        Scalar::F32 => text
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .map(f32::to_bits),
        Scalar::U32 => text.parse::<u32>().ok(),
    }
}

/// What can be typed in, number by number: an input of a node, or what a
/// parameter of the open graph starts at.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Input(NodeId, String),
    Param(String),
}

/// A curve drawn as a graph over `x`, see [`Document::curve_drawing`].
#[derive(Debug, Clone, PartialEq)]
pub struct CurveDrawing {
    /// The points it goes through or is pulled by.
    pub points: Vec<Vec2>,
    /// Which of [`INTERPOLATIONS`] gets it from point to point.
    pub interpolation: usize,
    /// Whether it is drawn right at an input, without a node of its own.
    pub inline: bool,
}

impl CurveDrawing {
    /// The curve as points close enough together to draw it as straight
    /// lines between them.
    pub fn line(&self) -> Vec<Vec2> {
        const STEPS: usize = 16;
        curve_through(&self.points, Interpolation::from_choice(self.interpolation))
            .iter()
            .flat_map(|segment| {
                (0..=STEPS)
                    .map(move |step| segment.evaluate(step as f32 / STEPS as f32).0.truncate())
            })
            .collect()
    }
}

/// What a [`Target`] holds, to type in number by number.
#[derive(Debug, Clone, PartialEq)]
pub struct Fields {
    pub components: Vec<Component>,
    /// The text of every component of every element.
    pub elements: Vec<Vec<String>>,
    /// Whether it takes a single element, or as many as there are.
    pub cardinality: Cardinality,
}

/// Something which can be added to a graph as a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub label: String,
    /// Where it is found, like `Curve`. Other graphs are in `Graph`.
    pub category: String,
    pub kind: NodeKind,
}

impl std::fmt::Display for PaletteEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} / {}", self.category, self.label)
    }
}

/// What an edit is of. Edits of the same, one right after the other, are
/// one step to take back: every frame of a drag, every letter typed.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Where nodes are.
    Moved(Vec<NodeId>),
    /// Links made and cut: one taken off a pin and put onto another.
    Links,
    /// One number of one element.
    Component(Target, usize, usize),
    /// A curve drawn at an input.
    Curve(NodeId, String),
    /// A handle of the gizmo of a node.
    Gizmo(NodeId, usize),
    Note(NodeId, Side, String),
    About,
    /// What lights the preview.
    Light,
}

/// The step which is being made, see [`Document::begin`].
struct Step {
    of: Option<Edit>,
    /// The graph which was open when it began.
    open: String,
    /// Whether it belongs to the step before it, so nothing is kept.
    grows: bool,
    /// What it changed so far, as it was before.
    before: Vec<Part>,
}

pub struct Document {
    /// Every graph of the document. They can use each other as nodes.
    library: Library,
    /// The name of the graph which is being edited.
    current: String,
    history: History<Edit>,
    step: Option<Step>,
    /// What the graphs the current one uses lowered to, the ones which
    /// could be.
    programs: HashMap<String, ProgramId>,
    library_errors: Vec<LibraryError>,
    /// The graph `programs` is for and the graphs it used then, sorted.
    /// While neither changes, no edit changes `programs`: only the current
    /// graph is ever edited.
    lowered_for: Option<(String, Vec<String>)>,
    registry: NodeRegistry,
    /// What people see of the nodes: their names and documentation.
    meta: MetaRegistry,
    session: Arc<Mutex<Session>>,
    error: Option<LowerError>,
    /// How the nodes of the current graph are shown, made when it is asked
    /// for. An edit which changes only values keeps it, see
    /// [`Document::graph_for_value`], any other forgets it.
    views: OnceCell<HashMap<NodeId, NodeView>>,
    /// What the outputs of the nodes carry, kept like `views`.
    carried: OnceCell<HashMap<NodeId, Vec<(String, Vec<Carried>)>>>,
    /// What can be added to the current graph, kept like `views`.
    palette: OnceCell<Vec<PaletteEntry>>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new(Graph::new("untitled"))
    }
}

impl Document {
    /// What node `id` is called, by its description.
    fn label(&self, id: &str) -> String {
        self.meta
            .node(id)
            .map_or_else(|| id.to_string(), |meta| meta.label.to_string())
    }

    pub fn new(graph: Graph) -> Self {
        let mut library = Library::new();
        let current = graph.name.clone();
        library.insert(graph);
        Self::with_library(library, &current)
    }

    /// A document of several graphs, with `current` opened. An empty
    /// library gets a graph to start with.
    pub fn with_library(mut library: Library, current: &str) -> Self {
        if library.is_empty() {
            library.insert(Graph::new("untitled"));
        }
        let current = match library.get(current) {
            Some(graph) => graph.name.clone(),
            None => library.iter().next().unwrap().name.clone(),
        };

        let mut registry = NodeRegistry::new();
        oneiroi_nodes::register(&mut registry);
        let mut meta = MetaRegistry::new();
        oneiroi_nodes::describe(&mut meta);
        let mut session = Session::new();
        session.environment = library.environment.clone();
        let mut document = Self {
            library,
            current,
            history: History::default(),
            step: None,
            programs: HashMap::new(),
            library_errors: Vec::new(),
            lowered_for: None,
            registry,
            meta,
            session: Arc::new(Mutex::new(session)),
            error: None,
            views: OnceCell::new(),
            carried: OnceCell::new(),
            palette: OnceCell::new(),
        };
        document.refresh();
        document
    }

    /// Something to look at: a circle swept along a curve, and in a second
    /// graph small rings put onto points along the same curve; a fence,
    /// a meadow, and a palace of graphs which use each other.
    pub fn example() -> Self {
        let mut library = Library::new();
        library.insert(Self::tube_example());
        library.insert(Self::copies_example());
        library.insert(oneiroi_graph::examples::fence());
        for example in [
            oneiroi_graph::examples::meadow(),
            oneiroi_graph::examples::palace(),
        ] {
            for graph in example.iter() {
                library.insert(graph.clone());
            }
        }
        Self::with_library(library, "tube")
    }

    /// The curve both examples start from.
    fn example_curve(graph: &mut Graph) -> NodeId {
        let points: Vec<f32> = (0..8)
            .flat_map(|i| {
                let side = if i % 2 == 0 { -1.0 } else { 1.0 };
                [side * 0.8, i as f32, 0.5 * (i as f32 * 1.3).cos(), 1.0]
            })
            .collect();
        let curve = graph.add("curve.nurbs");
        let edits = [
            graph.set(curve, "points", Value::F32(points)),
            graph.set(curve, "knots", Value::F32(clamped_uniform_knots(8))),
        ];
        debug_assert!(edits.iter().all(Result::is_ok));
        curve
    }

    fn place(graph: &mut Graph, positions: &[(NodeId, [f32; 2])]) {
        for (node, position) in positions {
            graph.node_mut(*node).unwrap().meta.position = *position;
        }
    }

    /// A circle swept along a curve.
    fn tube_example() -> Graph {
        let mut graph = Graph::new("tube");
        let curve = Self::example_curve(&mut graph);
        let circle = graph.add("curve.circle");
        let sweep = graph.add("curve.sweep");
        let edits = [
            graph.set(circle, "radius", 0.25f32),
            graph.connect(curve, "segments", sweep, "spine"),
            graph.connect(circle, "circle", sweep, "profile"),
        ];
        debug_assert!(edits.iter().all(Result::is_ok));
        let output = graph.add_node(NodeKind::Output);
        let shown = graph.connect(sweep, "surface", output, "surface");
        debug_assert!(shown.is_ok());
        Self::place(
            &mut graph,
            &[
                (curve, [40., 40.]),
                (circle, [40., 220.]),
                (sweep, [300., 110.]),
                (output, [560., 110.]),
            ],
        );
        // The surface is drawn as it is, it never has to become a mesh. The
        // output node shows it.
        graph
    }

    /// Small rings, a thin tube swept around a circle of a curve, put onto
    /// frames along the curve of the tube.
    fn copies_example() -> Graph {
        let mut graph = Graph::new("instances");
        let curve = Self::example_curve(&mut graph);
        let around: Vec<f32> = (0..=12)
            .flat_map(|i| {
                let angle = i as f32 / 12.0 * std::f32::consts::TAU;
                [0.45 * angle.cos(), 0.45 * angle.sin(), 0.0, 1.0]
            })
            .collect();
        let ring = graph.add("curve.nurbs");
        let thin = graph.add("curve.circle");
        let torus = graph.add("curve.sweep");
        let sample = graph.add("curve.sample");
        let instances = graph.add("instance.on_points");
        let edits = [
            graph.set(ring, "points", Value::F32(around)),
            graph.set(thin, "radius", 0.06f32),
            graph.connect(ring, "segments", torus, "spine"),
            graph.connect(thin, "circle", torus, "profile"),
            graph.set(sample, "count", 12u32),
            graph.connect(curve, "segments", sample, "segments"),
            graph.connect(sample, "frames", instances, "points"),
            graph.connect(torus, "surface", instances, "shape"),
        ];
        debug_assert!(edits.iter().all(Result::is_ok));
        let output = graph.add_node(NodeKind::Output);
        let shown = graph.connect(instances, "instances", output, "rings");
        debug_assert!(shown.is_ok());
        Self::place(
            &mut graph,
            &[
                (curve, [40., 40.]),
                (sample, [300., 40.]),
                (ring, [40., 220.]),
                (thin, [40., 400.]),
                (torus, [300., 260.]),
                (instances, [560., 140.]),
                (output, [820., 140.]),
            ],
        );
        graph
    }

    /// The graph which is being edited.
    pub fn graph(&self) -> &Graph {
        self.library
            .get(&self.current)
            .expect("the current graph is in the library")
    }

    /// Whatever is edited from here to [`Document::end`] is one step to take
    /// back. It belongs to the step before if both are `of` the same, unless
    /// that was [settled](Document::settle). Then nothing is kept for it: only the
    /// first frame of a drag copies the graph.
    pub fn begin(&mut self, of: Option<Edit>) {
        self.step = Some(Step {
            grows: self.history.grows(of.as_ref(), &self.current),
            of,
            open: self.current.clone(),
            before: Vec::new(),
        });
    }

    /// The step which [began](Document::begin) is done.
    pub fn end(&mut self) {
        if let Some(step) = self.step.take() {
            let open = [step.open, self.current.clone()];
            self.history.keep(step.of, step.before, open, &self.library);
        }
    }

    /// Keeps what is about to be edited as it is, once for each step.
    fn keep(&mut self, part: impl FnOnce(&Library, &str) -> Part) {
        if let Some(step) = &mut self.step
            && !step.grows
            && step.before.is_empty()
        {
            step.before.push(part(&self.library, &self.current));
        }
    }

    /// The next edit is a step of its own, even of the same: the mouse was
    /// pressed again.
    pub fn settle(&mut self) {
        self.history.settle();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Takes the last step back and opens the graph it was made in. Returns
    /// whether there was one.
    pub fn undo(&mut self) -> bool {
        let open = self.history.undo(&mut self.library, &self.current);
        self.went_to(open)
    }

    /// Makes the last step which was taken back again.
    pub fn redo(&mut self) -> bool {
        let open = self.history.redo(&mut self.library, &self.current);
        self.went_to(open)
    }

    fn went_to(&mut self, open: Option<String>) -> bool {
        let Some(open) = open else {
            return false;
        };
        self.session.lock().unwrap().environment = self.library.environment.clone();
        // Any graph may be another one now, also one the open one uses.
        self.lowered_for = None;
        self.open(&open)
    }

    /// The graph which is being edited, for an edit which can change how
    /// its nodes are shown.
    fn graph_mut(&mut self) -> &mut Graph {
        self.forget_views();
        self.graph_unshown_mut()
    }

    /// The graph which is being edited, for an edit which changes nothing a
    /// [`NodeView`] says.
    fn graph_unshown_mut(&mut self) -> &mut Graph {
        self.keep(Part::graph);
        self.library
            .get_mut(&self.current)
            .expect("the current graph is in the library")
    }

    fn forget_views(&mut self) {
        self.views.take();
        self.carried.take();
        self.palette.take();
    }

    /// Makes the views of the input nodes of the open graph again and keeps all
    /// others, and what the outputs carry: finding that out lowers the
    /// graph once more, too much for every frame of a drag.
    fn remake_input_views(&mut self) {
        let Some(mut views) = self.views.take() else {
            return;
        };
        for (id, node) in self.graph().nodes() {
            if matches!(node.kind, NodeKind::Input)
                && let Some(view) = self.make_view(id)
            {
                views.insert(id, view);
            }
        }
        self.views = OnceCell::from(views);
    }

    /// The graph which is being edited, to put a value into `input` of `node`. That
    /// keeps the views of the nodes, unless the value takes the place of a link, or
    /// the type of the node is unknown, so its pins are the inputs set on it.
    fn graph_for_value(&mut self, node: NodeId, input: &str) -> &mut Graph {
        let linked = matches!(self.graph().input_of(node, input), Some(Input::Link { .. }));
        let known = self.view(node).is_some_and(|view| view.known);
        let ports_of_its_own = matches!(
            self.graph().node(node).map(|node| &node.kind),
            Some(NodeKind::Node(_) | NodeKind::Graph(_))
        );
        match known && ports_of_its_own && !linked {
            true => self.graph_unshown_mut(),
            false => self.graph_mut(),
        }
    }

    /// The names of all graphs of the document.
    pub fn graphs(&self) -> Vec<String> {
        self.library
            .iter()
            .map(|graph| graph.name.clone())
            .collect()
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    /// Switches to editing another graph. Returns whether there is one
    /// with that name.
    pub fn open(&mut self, name: &str) -> bool {
        let known = self.library.get(name).is_some();
        if known {
            self.current = name.into();
            self.forget_views();
            self.refresh();
        }
        known
    }

    /// Adds an empty graph, opens it and returns its name.
    pub fn new_graph(&mut self) -> String {
        let name = (1..)
            .map(|number| match number {
                1 => "graph".to_string(),
                _ => format!("graph {number}"),
            })
            .find(|name| self.library.get(name).is_none())
            .unwrap();
        // What it takes and what it gives, to link to.
        let mut graph = Graph::new(name.clone());
        let input = graph.add_node(NodeKind::Input);
        let output = graph.add_node(NodeKind::Output);
        Self::place(&mut graph, &[(input, [40., 120.]), (output, [600., 120.])]);
        self.keep(|library, _| Part::graph(library, &name));
        self.library.insert(graph);
        self.open(&name);
        name
    }

    /// Everything which can be added to the current graph as a node:
    /// the nodes of the registry, and the other graphs of the document
    /// as long as they do not use this one themselves.
    /// Sorted by category and label, so that what belongs together is
    /// next to each other.
    pub fn palette(&self) -> &[PaletteEntry] {
        self.palette.get_or_init(|| self.make_palette())
    }

    fn make_palette(&self) -> Vec<PaletteEntry> {
        let ids = self.registry.palette();
        let mut nodes: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let meta = self.meta.node(id);
                PaletteEntry {
                    label: meta.map_or_else(|| id.to_string(), |meta| meta.label.to_string()),
                    category: meta.map_or("Other", |meta| meta.category).to_string(),
                    kind: NodeKind::Node(id.into()),
                }
            })
            .collect();
        nodes.sort_by(|a, b| (&a.category, &a.label).cmp(&(&b.category, &b.label)));
        let ends = [
            ("Input", NodeKind::Input),
            ("Output", NodeKind::Output),
            ("Join", NodeKind::Join),
        ]
        .map(|(label, kind)| PaletteEntry {
            label: label.into(),
            category: "Graph".into(),
            kind,
        });
        let graphs = self
            .library
            .iter()
            .filter(|graph| !self.library.uses(&graph.name, &self.current))
            .map(|graph| PaletteEntry {
                label: graph.name.clone(),
                category: "Graph".into(),
                kind: NodeKind::Graph(graph.name.clone()),
            });
        nodes.into_iter().chain(ends).chain(graphs).collect()
    }

    /// What is known of a type for people.
    pub fn type_meta(&self, ty: &TypeInfo) -> Option<&TypeMeta> {
        self.meta.ty(ty.name)
    }

    /// The kinds of what a pin carries, or takes.
    pub fn kinds(&self, port: &PortView) -> Vec<Kind> {
        if !port.parts.is_empty() {
            let kinds = port.parts.iter().map(|part| self.type_meta(&part.ty));
            return kinds.map_while(|meta| Some(meta?.kind)).collect();
        }
        match port.ty {
            PinType::Exact(ty) => self
                .type_meta(&ty)
                .map(|meta| meta.kind)
                .into_iter()
                .collect(),
            PinType::Trait(tr) => self.kinds_named(tr.name),
            PinType::Unknown => Vec::new(),
        }
    }

    /// The kinds of the type or trait called `name`.
    fn kinds_named(&self, name: &str) -> Vec<Kind> {
        match (self.meta.ty(name), self.meta.tr(name)) {
            (Some(ty), _) => vec![ty.kind],
            (None, Some(tr)) => tr.kinds.to_vec(),
            (None, None) => Vec::new(),
        }
    }

    /// What a pin carries, as people see it.
    pub fn kind_text(&self, port: &PortView) -> KindText {
        Kind::text_of(&self.kinds(port))
    }

    /// Node `id` of the open graph as it is shown: its pins, and what they
    /// are called and do.
    pub fn view(&self, id: NodeId) -> Option<&NodeView> {
        let views = self.views.get_or_init(|| {
            let ids = self.graph().nodes().map(|(id, _)| id);
            ids.filter_map(|id| Some((id, self.make_view(id)?)))
                .collect()
        });
        views.get(&id)
    }

    fn make_view(&self, id: NodeId) -> Option<NodeView> {
        let mut view = self.pins(id)?;
        let graph = self.graph();
        let kind = &graph.node(id)?.kind;
        view.doc = self.node_doc(kind);
        for (side, ports) in [
            (Side::Input, &mut view.inputs),
            (Side::Output, &mut view.outputs),
        ] {
            for port in ports {
                (port.label, port.doc) = self.port_text(graph, id, side, &port.name, 0);
            }
        }
        Some(view)
    }

    /// What `port` of node `id` of the open graph is called.
    fn port_label(&self, id: NodeId, side: Side, port: &str) -> String {
        self.port_text(self.graph(), id, side, port, 0).0
    }

    /// What a node of `kind` does, as markdown.
    fn node_doc(&self, kind: &NodeKind) -> String {
        match kind {
            NodeKind::Node(id) => self
                .meta
                .node(id)
                .map_or_else(String::new, |meta| markdown(meta.doc)),
            NodeKind::Graph(name) => self
                .library
                .get(name)
                .and_then(|graph| graph.about.doc.clone())
                .unwrap_or_default(),
            NodeKind::Input => "The parameters of the graph: what it takes where another graph \
                uses it. Each is set there, or starts at its default."
                .into(),
            NodeKind::Output => "The outputs of the graph: what another graph which uses it gets, \
                and what the preview shows of the graph as a whole."
                .into(),
            NodeKind::Join => "Puts what is linked to it one after the other, as one value. \
                Whatever comes after it can not tell that it was several: joined curves \
                are a list of curves, joined points one list of points."
                .into(),
        }
    }

    /// What `port` of node `id` of `graph` is called and how it is used:
    /// the note on the node if there is one, else what describes the node.
    /// A graph used as a node says so for its parameters and outputs, or
    /// they are described like the ports they come from.
    fn port_text(
        &self,
        graph: &Graph,
        id: NodeId,
        side: Side,
        port: &str,
        depth: u32,
    ) -> (String, String) {
        let Some(node) = graph.node(id) else {
            return (label_of(port), String::new());
        };
        if port == NEW_PORT
            && matches!(
                node.kind,
                NodeKind::Input | NodeKind::Output | NodeKind::Join
            )
        {
            let doc = match node.kind {
                NodeKind::Input => "Link to an input to make it a new parameter of the graph.",
                NodeKind::Join => "Link an output to it to join it after the others.",
                _ => "Link an output to it to make it a new output of the graph.",
            };
            return (NEW_PORT.into(), doc.into());
        }
        let notes = match side {
            Side::Input => &node.meta.inputs,
            Side::Output => &node.meta.outputs,
        };
        let note = notes.get(port);
        let (label, doc) = match &node.kind {
            NodeKind::Node(node) => self
                .meta
                .node(node)
                .and_then(|meta| match side {
                    Side::Input => meta.inputs.iter().find(|p| p.name == port),
                    Side::Output => meta.outputs.iter().find(|p| p.name == port),
                })
                .map_or_else(
                    || (label_of(port), String::new()),
                    |meta| (meta.label(), markdown(meta.doc)),
                ),
            // Graphs can not use themselves, the depth only guards against
            // a library which was edited by hand.
            NodeKind::Graph(name) if depth < 32 => match self.library.get(name) {
                Some(inner) => {
                    let (note, source) = match side {
                        Side::Input => (
                            inner.about.params.get(port),
                            inner
                                .param_source(port)
                                .map(|(node, port)| (node, Side::Input, port)),
                        ),
                        Side::Output => (
                            inner.about.outputs.get(port),
                            inner
                                .outputs()
                                .iter()
                                .find(|output| output.name == port)
                                .map(|output| (output.node, Side::Output, output.output.as_str())),
                        ),
                    };
                    let doc = note.and_then(|note| note.doc.clone()).unwrap_or_else(|| {
                        source.map_or_else(String::new, |(node, side, port)| {
                            self.port_text(inner, node, side, port, depth + 1).1
                        })
                    });
                    // A parameter is called what the graph calls it.
                    let label = note
                        .and_then(|note| note.label.clone())
                        .unwrap_or_else(|| label_of(port));
                    (label, doc)
                }
                None => (label_of(port), String::new()),
            },
            NodeKind::Graph(_) => (label_of(port), String::new()),
            // A parameter and an output of this graph are described by their
            // note, or like the port they come from.
            NodeKind::Input | NodeKind::Output if depth < 32 => {
                let (note, source) = match node.kind {
                    NodeKind::Input => (
                        graph.about.params.get(port),
                        graph
                            .param_source(port)
                            .map(|(node, port)| (node, Side::Input, port)),
                    ),
                    _ => (
                        graph.about.outputs.get(port),
                        graph
                            .outputs()
                            .iter()
                            .find(|output| output.name == port)
                            .map(|output| (output.node, Side::Output, output.output.as_str())),
                    ),
                };
                let doc = note.and_then(|note| note.doc.clone()).unwrap_or_else(|| {
                    source.map_or_else(String::new, |(node, side, port)| {
                        self.port_text(graph, node, side, port, depth + 1).1
                    })
                });
                (
                    note.and_then(|note| note.label.clone())
                        .unwrap_or_else(|| label_of(port)),
                    doc,
                )
            }
            NodeKind::Input | NodeKind::Output => (label_of(port), String::new()),
            // A part is called after what is linked to it.
            NodeKind::Join => match side {
                Side::Output => ("Joined".into(), "All parts, one after the other.".into()),
                Side::Input => {
                    let label = match node.inputs.get(port) {
                        Some(Input::Link { node, output, .. }) => {
                            let source = self
                                .pins(*node)
                                .map_or_else(|| label_of(output), |view| view.title);
                            format!("{port}. {source}: {}", label_of(output))
                        }
                        _ => label_of(port),
                    };
                    (label, format!("Part {port} of the join."))
                }
            },
        };
        (
            note.and_then(|note| note.label.clone()).unwrap_or(label),
            note.and_then(|note| note.doc.clone()).unwrap_or(doc),
        )
    }

    /// A parameter of the open graph as a port: of its own type, or of the
    /// type of the first port it is linked to.
    fn param_view(&self, param: &GraphParam) -> PortView {
        let source = self
            .graph()
            .param_source(&param.name)
            .and_then(|(node, port)| {
                let view = self.pins(node)?;
                view.inputs.into_iter().find(|input| input.name == port)
            });
        let ty = match &param.ty {
            Some(name) => self
                .registry
                .type_named(name)
                .map_or(PinType::Unknown, PinType::Exact),
            None => source.as_ref().map_or(PinType::Unknown, |port| {
                port.typed().map_or(port.ty, PinType::Exact)
            }),
        };
        let default = match (&param.default, &ty) {
            (Some(value), _) => value_words(value),
            (None, _) => source
                .as_ref()
                .map(|port| port.default.clone())
                .unwrap_or_default(),
        };
        let cardinality = param
            .cardinality
            .or(source.as_ref().map(|port| port.cardinality))
            .unwrap_or(Cardinality::Many);
        PortView {
            default,
            choices: source.map(|port| port.choices).unwrap_or_default(),
            ..PortView::new(param.name.clone(), ty, cardinality)
        }
    }

    /// The pins of node `id` of the open graph, without their text.
    fn pins(&self, id: NodeId) -> Option<NodeView> {
        let mut view = self.declared_pins(id)?;
        if self.graph().output_node() == Some(id) {
            for (pin, output) in view.inputs.iter_mut().zip(self.graph().outputs()) {
                pin.parts = self.carried(output.node, &output.output).to_vec();
            }
        }
        for pin in &mut view.outputs {
            pin.parts = self.carried(id, &pin.name).to_vec();
            // A node which takes any shape gives what it was given.
            match &pin.parts[..] {
                [] => {}
                [part] => (pin.ty, pin.cardinality) = (PinType::Exact(part.ty), part.cardinality),
                _ => pin.ty = PinType::Unknown,
            }
        }
        Some(view)
    }

    /// What `output` of `node` carries, nothing if the graph does not run that
    /// far.
    fn carried(&self, node: NodeId, output: &str) -> &[Carried] {
        let carried = self.carried.get_or_init(|| {
            let _span = crate::profile::span("document.carried");
            let session = self.session.lock().unwrap();
            self.graph().carried(Context {
                registry: &self.registry,
                programs: session.engine.programs(),
                graphs: &self.programs,
            })
        });
        carried
            .get(&node)
            .and_then(|outputs| outputs.iter().find(|(name, _)| name == output))
            .map_or(&[], |(_, parts)| parts)
    }

    /// The pins of a node by what it says of itself, wherever it is used.
    fn declared_pins(&self, id: NodeId) -> Option<NodeView> {
        let node = self.graph().node(id)?;
        let name = match &node.kind {
            NodeKind::Node(id) | NodeKind::Graph(id) => id.as_str(),
            NodeKind::Input => "Input",
            NodeKind::Output => "Output",
            NodeKind::Join => "Join",
        };
        let custom = node.meta.name.clone();

        // The parameters of the graph are the outputs of its input node, and
        // its outputs the inputs of the output node.
        match node.kind {
            NodeKind::Input => {
                let outputs = self
                    .graph()
                    .params()
                    .iter()
                    .map(|param| self.param_view(param))
                    .chain([new_port()])
                    .collect();
                return Some(NodeView {
                    title: custom.unwrap_or_else(|| name.into()),
                    doc: String::new(),
                    inputs: Vec::new(),
                    outputs,
                    known: true,
                });
            }
            NodeKind::Output => {
                let inputs = self
                    .graph()
                    .outputs()
                    .iter()
                    // It takes any type.
                    .map(|output| PortView::new(&*output.name, PinType::Unknown, Cardinality::Many))
                    .chain([new_port()])
                    .collect();
                return Some(NodeView {
                    title: custom.unwrap_or_else(|| name.into()),
                    doc: String::new(),
                    inputs,
                    outputs: Vec::new(),
                    known: true,
                });
            }
            NodeKind::Join => {
                return Some(self.join_pins(id, custom.unwrap_or_else(|| name.into())));
            }
            _ => {}
        }

        // Another graph shows up with its parameters and outputs as pins.
        if let NodeKind::Graph(graph) = &node.kind
            && let Some(program) = self.programs.get(graph)
        {
            let session = self.session.lock().unwrap();
            let program = session.engine.programs().get(*program);
            return Some(NodeView {
                title: custom.unwrap_or_else(|| graph.clone()),
                doc: String::new(),
                inputs: program
                    .visible_params()
                    .map(|param| PortView {
                        default: param.default.to_vec(),
                        ..PortView::new(
                            param.name.clone(),
                            PinType::Exact(program.slot(param.slot).ty),
                            program.slot(param.slot).cardinality,
                        )
                    })
                    .collect(),
                outputs: one_for_each_name(program.visible_outputs().map(|output| {
                    PortView::new(
                        output.name.clone(),
                        PinType::Exact(program.slot(output.slot).ty),
                        program.slot(output.slot).cardinality,
                    )
                })),
                known: true,
            });
        }
        let is_graph = matches!(node.kind, NodeKind::Graph(_));

        if let Some(generic) = self.registry.generic(name).filter(|_| !is_graph) {
            let port = |port: &oneiroi_core::node::GenericPort| PortView {
                default: port.default.words().into(),
                required: port.is_required(),
                default_ty: port
                    .default
                    .type_name()
                    .and_then(|name| self.registry.type_named(name)),
                choices: port
                    .choices
                    .iter()
                    .map(|choice| choice.to_string())
                    .collect(),
                ..PortView::new(port.name, port.ty.into(), port.cardinality)
            };
            return Some(NodeView {
                title: custom.unwrap_or_else(|| self.label(generic.id)),
                doc: String::new(),
                inputs: generic.inputs.iter().map(port).collect(),
                outputs: generic.outputs.iter().map(port).collect(),
                known: true,
            });
        }
        if let Some(def) = self.registry.get(name).filter(|_| !is_graph) {
            let port = |port: &oneiroi_core::node::PortDecl| PortView {
                default: port.default.words().into(),
                required: port.default.is_none(),
                choices: port
                    .choices
                    .iter()
                    .map(|choice| choice.to_string())
                    .collect(),
                ..PortView::new(port.name, PinType::Exact(port.ty), port.cardinality)
            };
            return Some(NodeView {
                title: custom.unwrap_or_else(|| self.label(def.id)),
                doc: String::new(),
                inputs: def.inputs.iter().map(port).collect(),
                outputs: def.outputs.iter().map(port).collect(),
                known: true,
            });
        }

        // Show what the file says about a node of an unknown type, so its links stay
        // visible and nothing is lost.
        let unknown = |name: &str| PortView::new(name, PinType::Unknown, Cardinality::Many);
        let mut outputs: Vec<String> = self
            .graph()
            .nodes()
            .flat_map(|(_, other)| other.inputs.values())
            .filter_map(|input| match input {
                Input::Link { node, output, .. } if *node == id => Some(output.clone()),
                _ => None,
            })
            .collect();
        outputs.sort();
        outputs.dedup();
        Some(NodeView {
            title: custom.unwrap_or_else(|| name.into()),
            doc: String::new(),
            inputs: node.inputs.keys().map(|name| unknown(name)).collect(),
            outputs: outputs.iter().map(|name| unknown(name)).collect(),
            known: false,
        })
    }

    /// The pins of a join: a part for each link, in their order, and a new
    /// one after them. Each shows what is linked to it, and the output what
    /// the first part is.
    fn join_pins(&self, id: NodeId, title: String) -> NodeView {
        let graph = self.graph();
        let source = |input: &Input| match input {
            Input::Link { node, output, .. } => self
                .pins(*node)?
                .outputs
                .into_iter()
                .find(|port| port.name == *output),
            _ => None,
        };
        let parts: Vec<PortView> = graph
            .join_inputs(id)
            .into_iter()
            .map(|(name, input)| {
                let source = source(input);
                PortView::new(
                    name,
                    source.as_ref().map_or(PinType::Unknown, |port| port.ty),
                    source
                        .as_ref()
                        .map_or(Cardinality::Many, |port| port.cardinality),
                )
            })
            .collect();
        // Parts of several types are a value of all of them, which nothing
        // tells about but what comes of it.
        let ty = match parts.first().map(|part| part.ty) {
            Some(first) if parts.iter().all(|part| part.ty == first) => first,
            _ => PinType::Unknown,
        };
        let joined = PortView::new(
            JOINED,
            ty,
            match ty {
                PinType::Exact(ty) if ty.parts => Cardinality::Grouped,
                _ if parts
                    .iter()
                    .any(|part| part.cardinality == Cardinality::Grouped) =>
                {
                    Cardinality::Grouped
                }
                _ => Cardinality::Many,
            },
        );
        NodeView {
            title,
            doc: String::new(),
            inputs: parts.into_iter().chain([new_port()]).collect(),
            outputs: vec![joined],
            known: true,
        }
    }

    /// Moves part `port` of join `node` up (`-1`) or down (`1`) among them.
    pub fn move_input(&mut self, node: NodeId, port: &str, by: isize) {
        let Ok(from) = port.parse::<usize>() else {
            return;
        };
        let to = from.saturating_add_signed(by).max(1);
        if self.graph_mut().move_input(node, from, to) {
            self.refresh();
        }
    }

    /// Whether `output` of `from` may be plugged into `input` of `to`.
    pub fn accepts(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        self.link(from, output, to, input).is_some()
    }

    /// Whether every copy is made into a shape of its own for the link from
    /// `output` of `from` to `input` of `to`, which takes memory for each.
    pub fn realizes(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        self.link(from, output, to, input) == Some(true)
    }

    /// Whether the link can be made, and if so whether it makes shapes of
    /// copies.
    fn link(&self, from: NodeId, output: &str, to: NodeId, input: &str) -> Option<bool> {
        let port = |id, name: &str, outputs: bool| {
            let view = self.view(id)?;
            let ports = if outputs { &view.outputs } else { &view.inputs };
            ports.iter().find(|port| port.name == name)
        };
        let (source, target) = (port(from, output, true)?, port(to, input, false)?);
        // A join takes values of any type, lowering says if they do not go
        // together.
        if self
            .graph()
            .node(to)
            .is_some_and(|node| node.kind == NodeKind::Join)
        {
            return Some(false);
        }
        let takes = |found: &TypeInfo| match target.ty {
            PinType::Exact(expected) => *found == expected,
            PinType::Trait(tr) => self.registry.implements(found, tr),
            PinType::Unknown => true,
        };
        let converts = |found: &TypeInfo| self.registry.conversion(found, takes).is_some();
        let several = source.parts.len() > 1;
        match source.ty {
            PinType::Exact(found) if !takes(&found) => {
                converts(&found).then_some(found.prototype.is_some())
            }
            _ if several => {
                let types = || source.parts.iter().map(|part| &part.ty);
                let fits = types().all(|ty| takes(ty) || converts(ty));
                fits.then(|| types().any(|ty| !takes(ty) && ty.prototype.is_some()))
            }
            // Only lowering can tell once a trait or an unknown node is involved.
            _ => Some(self.realized_together(to, input)),
        }
    }

    /// Whether the copies linked to `input` of a node are made into shapes as
    /// the node takes each of its inputs, but not all of them together: copies
    /// on points spread over a surface.
    fn realized_together(&self, node: NodeId, input: &str) -> bool {
        let Some(NodeKind::Node(id)) = self.graph().node(node).map(|node| &node.kind) else {
            return false;
        };
        let Some(generic) = self.registry.generic(id) else {
            return false;
        };
        let types: Option<Vec<TypeInfo>> = generic
            .inputs
            .iter()
            .map(
                |port| match (self.graph().input_of(node, port.name), port.ty) {
                    (_, PortType::Exact(ty)) => Some(ty),
                    (Some(Input::Link { node, output, .. }), PortType::Trait(_)) => {
                        match self.carried(*node, output) {
                            [part] => Some(part.ty),
                            _ => None,
                        }
                    }
                    _ => None,
                },
            )
            .collect();
        let at = generic.inputs.iter().position(|port| port.name == input);
        let (Some(types), Some(at)) = (types, at) else {
            return false;
        };
        types[at].prototype.is_some() && self.registry.resolve(generic, &types).is_none()
    }

    pub fn add_node(&mut self, id: &str, position: [f32; 2]) -> NodeId {
        self.add(NodeKind::Node(id.into()), position)
    }

    /// Adds a node from the [palette](Document::palette).
    pub fn add(&mut self, kind: NodeKind, position: [f32; 2]) -> NodeId {
        let graph = self.graph_mut();
        let node = graph.add_node(kind);
        graph.node_mut(node).unwrap().meta.position = position;
        // Without an output node, a graph shows what was added first.
        if graph.display.is_none() && graph.output_node().is_none() {
            graph.display = Some(node);
        }
        self.refresh();
        node
    }

    pub fn remove_nodes(&mut self, nodes: &[NodeId]) {
        for node in nodes {
            self.graph_mut().remove_node(*node);
        }
        self.refresh();
    }

    pub fn move_nodes(&mut self, nodes: &[NodeId], delta: [f32; 2]) {
        for node in nodes {
            if let Some(node) = self.graph_unshown_mut().node_mut(*node) {
                node.meta.position[0] += delta[0];
                node.meta.position[1] += delta[1];
            }
        }
    }

    /// The note on `port` of `node`, what it shows over what describes the
    /// node.
    pub fn note(&self, node: NodeId, side: Side, port: &str) -> Note {
        let notes = self.graph().node(node).map(|node| match side {
            Side::Input => &node.meta.inputs,
            Side::Output => &node.meta.outputs,
        });
        notes
            .and_then(|notes| notes.get(port))
            .cloned()
            .unwrap_or_default()
    }

    /// Gives `port` of `node` another name or documentation, or with an
    /// empty note takes them away again. Nothing has to run again for it.
    pub fn set_note(&mut self, node: NodeId, side: Side, port: &str, note: Note) {
        let note = Note {
            label: note.label.filter(|label| !label.trim().is_empty()),
            doc: note.doc.filter(|doc| !doc.trim().is_empty()),
        };
        if let Some(node) = self.graph_mut().node_mut(node) {
            match side {
                Side::Input => node.meta.set_input_note(port, note),
                Side::Output => node.meta.set_output_note(port, note),
            }
        }
    }

    /// What the open graph says about itself where it is used as a node.
    pub fn about(&self) -> &About {
        &self.graph().about
    }

    /// Changes what the open graph says about itself. Its parameters and
    /// outputs are by their names.
    pub fn set_about(&mut self, about: About) {
        self.graph_mut().about = about;
    }

    /// Returns whether the link was made. A link to the [new port](NEW_PORT)
    /// of the output node makes a new output of the graph, named after what
    /// is linked. One from that of an input node makes a new parameter, of
    /// the type of the input it goes to, which starts at what that input had.
    pub fn connect(&mut self, from: NodeId, output: &str, to: NodeId, input: &str) -> bool {
        if !self.accepts(from, output, to, input) {
            return false;
        }
        let kind = |node: NodeId| self.graph().node(node).map(|node| node.kind.clone());
        let (from_kind, to_kind) = (kind(from), kind(to));
        let (output, input) = (output.to_string(), input.to_string());
        let (output, input) = match (from_kind, to_kind) {
            (_, Some(NodeKind::Output)) if input == NEW_PORT => {
                let label = self.port_label(from, Side::Output, &output);
                let graph = self.graph();
                let name = unique(&name_after(&output, &label), |name| {
                    graph.outputs().iter().any(|o| o.name == name)
                });
                (output, name)
            }
            (Some(NodeKind::Input), _) if output == NEW_PORT => {
                let Some(port) = self
                    .view(to)
                    .and_then(|view| view.inputs.iter().find(|p| p.name == input))
                    .cloned()
                else {
                    return false;
                };
                let graph = self.graph_mut();
                let name = name_after(&input, &port.label);
                let name = unique(&name, |name| graph.param(name).is_some());
                let (ty, cardinality) = match port.ty {
                    PinType::Exact(ty) => (Some(ty.name.to_string()), Some(port.cardinality)),
                    _ => (None, None),
                };
                let default = match graph.input_of(to, &input) {
                    Some(Input::Value(value)) => Some(value.clone()),
                    _ => None,
                };
                let param = GraphParam {
                    ty,
                    cardinality,
                    default,
                    ..GraphParam::new(name.clone())
                };
                if graph.add_param(param).is_err() {
                    return false;
                }
                (name, input)
            }
            _ => (output, input),
        };
        let connected = self.graph_mut().connect(from, &output, to, &input).is_ok();
        if connected {
            self.refresh();
        }
        connected
    }

    /// Removes the link into `input` of `to` if it comes from `from`.
    pub fn disconnect(&mut self, from: NodeId, output: &str, to: NodeId, input: &str) {
        if self.graph().output_node() == Some(to) {
            let linked = self
                .graph()
                .outputs()
                .iter()
                .any(|o| o.name == input && o.node == from && o.output == output);
            if linked {
                self.reset(to, input);
            }
            return;
        }
        let linked = self
            .graph()
            .node(to)
            .and_then(|node| node.inputs.get(input));
        if matches!(linked, Some(Input::Link { node, output: o, .. }) if *node == from && o == output)
        {
            self.reset(to, input);
        }
    }

    /// The node the preview shows: the one picked, or else the output node.
    pub fn displayed(&self) -> Option<NodeId> {
        self.graph().display.or(self.graph().output_node())
    }

    /// Gives a parameter of the open graph another name. Returns whether
    /// it could have it.
    pub fn rename_param(&mut self, name: &str, to: &str) -> bool {
        let renamed =
            !to.trim().is_empty() && self.graph_mut().rename_param(name, to.trim()).is_ok();
        if renamed {
            self.refresh();
        }
        renamed
    }

    /// Moves a parameter up (`-1`) or down (`1`) among them.
    pub fn move_param(&mut self, name: &str, by: isize) {
        let Some(at) = self
            .graph()
            .params()
            .iter()
            .position(|param| param.name == name)
        else {
            return;
        };
        let _ = self
            .graph_mut()
            .move_param(name, at.saturating_add_signed(by));
        self.refresh();
    }

    pub fn remove_param(&mut self, name: &str) {
        self.graph_mut().remove_param(name);
        self.refresh();
    }

    /// Gives an output of the open graph another name. Returns whether it
    /// could have it.
    pub fn rename_output(&mut self, name: &str, to: &str) -> bool {
        let renamed =
            !to.trim().is_empty() && self.graph_mut().rename_output(name, to.trim()).is_ok();
        if renamed {
            self.refresh();
        }
        renamed
    }

    /// Moves an output up (`-1`) or down (`1`) among them.
    pub fn move_output(&mut self, name: &str, by: isize) {
        let Some(at) = self
            .graph()
            .outputs()
            .iter()
            .position(|output| output.name == name)
        else {
            return;
        };
        self.graph_mut()
            .move_output(name, at.saturating_add_signed(by));
        self.refresh();
    }

    pub fn remove_output(&mut self, name: &str) {
        self.graph_mut().remove_output(name);
        self.refresh();
    }

    /// Puts an input back to its default.
    pub fn reset(&mut self, node: NodeId, input: &str) {
        self.graph_mut().reset(node, input);
        self.refresh();
    }

    pub fn set_display(&mut self, node: Option<NodeId>) {
        self.graph_mut().display = node;
        self.refresh();
    }

    /// What an input holds as text, and whether that text can be edited: not for a
    /// linked input, nor for a type which has no text form.
    pub fn input_text(&self, node: NodeId, input: &str) -> Option<(String, bool)> {
        let view = self.view(node)?;
        let port = view.inputs.iter().find(|port| port.name == input)?;
        let stored = self.graph().node(node)?.inputs.get(input);
        match stored {
            Some(Input::Link { each: true, .. }) => return Some(("each element".into(), false)),
            Some(Input::Link { .. }) => {
                return Some(match self.graph().exposed_as(node, input) {
                    Some(name) => (format!("parameter `{name}`"), false),
                    None => ("linked".into(), false),
                });
            }
            Some(Input::Inline(inline)) => {
                let label = self
                    .meta
                    .node(&inline.node)
                    .map_or(inline.node.as_str(), |meta| meta.label);
                return Some((format!("{label}, drawn here"), false));
            }
            _ => {}
        }
        let Some(ty) = port.typed() else {
            return Some(("needs a link".into(), false));
        };
        // An image is named by the path of its file.
        if ty == IMAGE {
            return Some(match stored {
                Some(Input::Value(Value::Text(path))) => (path.clone(), true),
                _ => (String::new(), true),
            });
        }
        if components(&ty).is_none() {
            // Nothing can be typed in, so it is linked or it is nothing.
            let unset = match port.required || !port.default.is_empty() {
                true => "needs a link",
                false => crate::look::unlinked(port).unwrap_or("none"),
            };
            return Some((unset.into(), false));
        }
        Some(match stored {
            Some(Input::Value(value)) => (format_value(value), true),
            _ => (
                format_value(&words_to_value(&port.default, ty.scalar)),
                true,
            ),
        })
    }

    /// What parameter `name` of the open graph starts at, as text.
    pub fn param_text(&self, name: &str) -> Option<String> {
        let param = self.graph().param(name)?;
        let view = self.param_view(param);
        let scalar = match view.ty {
            PinType::Exact(ty) => ty.scalar,
            _ => return param.default.as_ref().map(format_value),
        };
        Some(format_value(&words_to_value(&view.default, scalar)))
    }

    /// Sets what parameter `name` of the open graph starts at from text.
    /// Returns whether the text was a value of its type.
    pub fn set_param(&mut self, name: &str, text: &str) -> bool {
        let Some(param) = self.graph().param(name) else {
            return false;
        };
        let view = self.param_view(param);
        let PinType::Exact(ty) = view.ty else {
            return false;
        };
        match parse_value(text, ty.scalar) {
            Some(value) => self.store(
                &Target::Param(name.into()),
                ty,
                view.cardinality,
                &value_words(&value),
            ),
            None => false,
        }
    }

    /// The type, cardinality and words of what `target` holds, if numbers can be
    /// typed into it: nothing is linked to it and its type is known.
    fn typed(&self, target: &Target) -> Option<(TypeInfo, Cardinality, Vec<u32>)> {
        match target {
            Target::Input(node, input) => {
                let view = self.view(*node)?;
                let port = view.inputs.iter().find(|port| port.name == *input)?;
                let ty = port.typed()?;
                // An image is a path, typed in as text, no number.
                if ty == IMAGE {
                    return None;
                }
                let words = match self.graph().node(*node)?.inputs.get(input) {
                    Some(Input::Link { .. } | Input::Inline(_)) => return None,
                    Some(Input::Value(value)) => value_words(value),
                    None => port.default.clone(),
                };
                Some((ty, port.cardinality, words))
            }
            Target::Param(name) => {
                let view = self.param_view(self.graph().param(name)?);
                let PinType::Exact(ty) = view.ty else {
                    return None;
                };
                Some((ty, view.cardinality, view.default))
            }
        }
    }

    /// Makes `target` hold `words`. Returns whether they are elements of its
    /// type, and as many as it takes.
    fn store(
        &mut self,
        target: &Target,
        ty: TypeInfo,
        cardinality: Cardinality,
        words: &[u32],
    ) -> bool {
        if !words.len().is_multiple_of(ty.words as usize)
            || (cardinality == Cardinality::One && words.len() != ty.words as usize)
        {
            return false;
        }
        let value = words_to_value(words, ty.scalar);
        match target {
            Target::Input(node, input) => {
                let before = self.typed(target).map(|(.., words)| words.len());
                let graph = self.graph_for_value(*node, input);
                if graph.set(*node, input, value).is_err() {
                    return false;
                }
                // A list of numbers makes a list of what comes of it.
                if before != Some(words.len()) {
                    self.forget_views();
                }
            }
            Target::Param(name) => {
                let Some(param) = self.graph_unshown_mut().param_mut(name) else {
                    return false;
                };
                let alike = param.default.as_ref().is_some_and(|before| {
                    std::mem::discriminant(before) == std::mem::discriminant(&value)
                        && value_words(before).len() == words.len()
                });
                param.default = Some(value);
                match alike {
                    // Other numbers in the same places change what the pins
                    // of the input show, and nothing which comes of them.
                    true => self.remake_input_views(),
                    false => self.forget_views(),
                }
            }
        }
        self.refresh();
        true
    }

    /// What `target` holds, number by number, if it can be typed into.
    /// An input to pick from is picked from instead.
    pub fn fields(&self, target: &Target) -> Option<Fields> {
        let (ty, cardinality, words) = self.typed(target)?;
        if let Target::Input(node, input) = target
            && self.input_choice(*node, input).is_some()
        {
            return None;
        }
        let components = components(&ty)?;
        let elements = words
            .chunks_exact(components.len())
            .map(|element| {
                element
                    .iter()
                    .zip(&components)
                    .map(|(word, c)| format_word(*word, c.scalar))
                    .collect()
            })
            .collect();
        Some(Fields {
            components,
            elements,
            cardinality,
        })
    }

    /// Sets one number of one element of `target` from text. Returns
    /// whether the text is a number of its kind.
    pub fn set_component(
        &mut self,
        target: &Target,
        element: usize,
        component: usize,
        text: &str,
    ) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let Some(components) = components(&ty) else {
            return false;
        };
        let (Some(c), Some(word)) = (
            components.get(component),
            words.get_mut(element * components.len() + component),
        ) else {
            return false;
        };
        match parse_word(text, c.scalar) {
            Some(parsed) if parsed == *word => true,
            Some(parsed) => {
                *word = parsed;
                self.store(target, ty, cardinality, &words)
            }
            None => false,
        }
    }

    /// Adds an element to the end of a list: a copy of the last one, or of
    /// the first of its default, or zeros.
    pub fn add_element(&mut self, target: &Target) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let size = ty.words as usize;
        if cardinality == Cardinality::One {
            return false;
        }
        let default = match target {
            Target::Input(node, input) => self
                .view(*node)
                .and_then(|view| view.inputs.iter().find(|port| port.name == *input))
                .map(|port| port.default.clone())
                .unwrap_or_default(),
            Target::Param(_) => Vec::new(),
        };
        let element = match (words.len() >= size, default.len() >= size) {
            (true, _) => words[words.len() - size..].to_vec(),
            (false, true) => default[..size].to_vec(),
            (false, false) => vec![0; size],
        };
        words.extend(element);
        self.store(target, ty, cardinality, &words)
    }

    /// Takes element `element` out of a list.
    pub fn remove_element(&mut self, target: &Target, element: usize) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let size = ty.words as usize;
        if cardinality == Cardinality::One || (element + 1) * size > words.len() {
            return false;
        }
        words.drain(element * size..(element + 1) * size);
        self.store(target, ty, cardinality, &words)
    }

    /// The curve drawn at `input` of `node`, if it is one: the points of a
    /// Curve 2D node, or a Curve 2D drawn right at an input which takes a
    /// curve.
    pub fn curve_drawing(&self, node: NodeId, input: &str) -> Option<CurveDrawing> {
        let stored = &self.graph().node(node)?.inputs;
        let value = |port: &str, inputs: &dyn Fn(&str) -> Option<Value>| {
            let declared = CURVE_2D
                .inputs
                .iter()
                .find(|declared| declared.name == port)
                .unwrap();
            inputs(port).map_or_else(
                || declared.default.words().to_vec(),
                |value| value_words(&value),
            )
        };
        let drawing = |inputs: &dyn Fn(&str) -> Option<Value>, inline| {
            let points = value("points", inputs);
            let interpolation =
                value("interpolation", inputs).first().copied().unwrap_or(0) as usize;
            CurveDrawing {
                points: bytemuck::cast_slice::<u32, f32>(&points)
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&point| Vec2::from_array(point))
                    .collect(),
                interpolation: interpolation.min(INTERPOLATIONS.len() - 1),
                inline,
            }
        };
        let is_curve_2d =
            matches!(&self.graph().node(node)?.kind, NodeKind::Node(id) if id == CURVE_2D.id);
        if is_curve_2d && input == "points" {
            if matches!(stored.get("points"), Some(Input::Link { .. })) {
                return None;
            }
            let values = |port: &str| match stored.get(port) {
                Some(Input::Value(value)) => Some(value.clone()),
                _ => None,
            };
            return Some(drawing(&values, false));
        }
        match stored.get(input) {
            Some(Input::Inline(inline)) if inline.node == CURVE_2D.id => Some(drawing(
                &|port: &str| inline.inputs.get(port).cloned(),
                true,
            )),
            _ => None,
        }
    }

    /// Whether a curve could be drawn right at `input` of `node`: it takes
    /// a single curve, and nothing is linked to it or drawn there yet.
    pub fn can_draw_curve(&self, node: NodeId, input: &str) -> bool {
        let Some(port) = self
            .view(node)
            .and_then(|view| view.inputs.iter().find(|port| port.name == input))
        else {
            return false;
        };
        let curve = matches!(port.ty, PinType::Exact(ty) if ty == CurveSegment::INFO);
        let free = self
            .graph()
            .node(node)
            .is_some_and(|node| !node.inputs.contains_key(input));
        curve && port.cardinality.items_of(true) == Items::One && free
    }

    /// Draws a curve right at `input` of `node`, flat at `1` from `x` of `0`
    /// to `1`, to edit from there.
    pub fn draw_curve(&mut self, node: NodeId, input: &str) -> bool {
        if !self.can_draw_curve(node, input) {
            return false;
        }
        self.set_curve(node, input, &[Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0)], 0)
    }

    /// Sets the curve drawn at `input` of `node`, see [`Document::curve_drawing`].
    pub fn set_curve(
        &mut self,
        node: NodeId,
        input: &str,
        points: &[Vec2],
        interpolation: usize,
    ) -> bool {
        let flat = Value::F32(points.iter().flat_map(|point| point.to_array()).collect());
        let interpolation = Value::U32(vec![interpolation.min(INTERPOLATIONS.len() - 1) as u32]);
        let is_curve_2d = matches!(
            self.graph().node(node).map(|node| &node.kind),
            Some(NodeKind::Node(id)) if id == CURVE_2D.id
        );
        let done = match is_curve_2d && input == "points" {
            true => {
                let points = self.graph_for_value(node, "points");
                points.set(node, "points", flat).is_ok()
                    && self
                        .graph_for_value(node, "interpolation")
                        .set(node, "interpolation", interpolation)
                        .is_ok()
            }
            false => {
                let inline = Inline::new(CURVE_2D.id)
                    .with("points", flat)
                    .with("interpolation", interpolation);
                self.graph_for_value(node, input)
                    .set_inline(node, input, inline)
                    .is_ok()
            }
        };
        if done {
            self.refresh();
        }
        done
    }

    /// The gizmo of `node`, if it has one: what the viewport draws of its
    /// inputs to drag. Inputs which are linked are none of its business.
    pub fn gizmo(&self, node: NodeId) -> Option<Gizmo> {
        let (meta, inputs) = self.gizmo_inputs(node)?;
        Some((meta.show)(&inputs))
    }

    /// The gizmo of `node` and the inputs it shows, as words.
    fn gizmo_inputs(&self, node: NodeId) -> Option<(GizmoMeta, GizmoInputs)> {
        let NodeKind::Node(id) = &self.graph().node(node)?.kind else {
            return None;
        };
        let meta = *self.meta.gizmo(id)?;
        let stored = &self.graph().node(node)?.inputs;
        let mut inputs = GizmoInputs::new();
        for port in &self.view(node)?.inputs {
            let words = match stored.get(&port.name) {
                Some(Input::Value(value)) => value_words(value),
                None => port.default.clone(),
                Some(Input::Link { .. } | Input::Inline(_)) => continue,
            };
            inputs = inputs.with(port.name.clone(), words);
        }
        Some((meta, inputs))
    }

    /// Drags `handle` of the gizmo of `node` to `to`: sets the inputs the
    /// gizmo says. Returns whether anything changed.
    pub fn drag_gizmo(&mut self, node: NodeId, handle: &Handle, to: GizmoPoint) -> bool {
        let Some((meta, inputs)) = self.gizmo_inputs(node) else {
            return false;
        };
        let mut changed = false;
        for edit in (meta.drag)(&inputs, handle, to) {
            let Some(ty) = self
                .view(node)
                .and_then(|view| view.inputs.iter().find(|port| port.name == edit.port))
                .and_then(PortView::typed)
            else {
                continue;
            };
            if inputs.get(edit.port) == Some(edit.words.as_slice()) {
                continue;
            }
            changed |= self
                .graph_for_value(node, edit.port)
                .set(node, edit.port, words_to_value(&edit.words, ty.scalar))
                .is_ok();
        }
        if changed {
            self.refresh();
        }
        changed
    }

    /// What an input to pick from can say, and which of it is picked, if
    /// it is one and nothing is linked to it.
    pub fn input_choice(&self, node: NodeId, input: &str) -> Option<(Vec<String>, usize)> {
        let view = self.view(node)?;
        let port = view.inputs.iter().find(|port| port.name == input)?;
        if port.choices.is_empty() {
            return None;
        }
        let picked = match self.graph().node(node)?.inputs.get(input) {
            Some(Input::Link { .. }) => return None,
            Some(Input::Value(Value::U32(value))) => value.first().copied(),
            _ => port.default.first().copied(),
        };
        let last = port.choices.len() - 1;
        Some((
            port.choices.clone(),
            (picked.unwrap_or(0) as usize).min(last),
        ))
    }

    /// Picks `choice` for an input to pick from. Returns whether it is one
    /// of its choices.
    pub fn choose(&mut self, node: NodeId, input: &str, choice: &str) -> bool {
        let Some((choices, _)) = self.input_choice(node, input) else {
            return false;
        };
        match choices.iter().position(|known| known == choice) {
            Some(index) => self.set_input(node, input, &index.to_string()),
            None => false,
        }
    }

    /// Sets an input from text. Returns whether the text was a value of
    /// the type of the input.
    pub fn set_input(&mut self, node: NodeId, input: &str, text: &str) -> bool {
        let port = self.view(node).and_then(|view| {
            let port = view.inputs.iter().find(|port| port.name == input)?;
            Some((port.typed()?, port.cardinality))
        });
        let Some((ty, cardinality)) = port else {
            return false;
        };
        if ty == IMAGE {
            let path = Value::Text(text.trim().to_string());
            if self
                .graph_for_value(node, input)
                .set(node, input, path)
                .is_err()
            {
                return false;
            }
            self.refresh();
            return true;
        }
        match parse_value(text, ty.scalar) {
            Some(value) => self.store(
                &Target::Input(node, input.into()),
                ty,
                cardinality,
                &value_words(&value),
            ),
            None => false,
        }
    }

    /// Why the image an input names could not be loaded, if it was tried.
    pub fn image_error(&self, node: NodeId, input: &str) -> Option<String> {
        let Some(Input::Value(Value::Text(path))) = self.graph().input_of(node, input) else {
            return None;
        };
        let session = self.session.lock().unwrap();
        let mut errors = session.image_errors.iter();
        let (_, error) = errors.find(|(broken, _)| **broken == **path)?;
        Some(error.clone())
    }

    /// The image of the light around the preview is lit with, the sky if
    /// there is none.
    pub fn environment(&self) -> Option<&EnvironmentImage> {
        self.library.environment.as_ref()
    }

    /// Lights the preview with something else. Nothing of a graph runs
    /// again for it.
    pub fn set_environment(&mut self, environment: Option<EnvironmentImage>) {
        self.keep(|library, _| Part::Environment(library.environment.clone()));
        self.session.lock().unwrap().environment = environment.clone();
        self.library.environment = environment;
    }

    /// The engine and what it shows, for the preview to run and draw.
    pub fn session(&self) -> Arc<Mutex<Session>> {
        self.session.clone()
    }

    /// Lowers the displayed node again and plans what has to run for it.
    /// Everything which did not change is found in the store and is not
    /// computed twice. Running happens in the [`Session`].
    fn refresh(&mut self) {
        let _span = crate::profile::span("document.refresh");
        self.error = None;
        let mut session = self.session.lock().unwrap();
        let session = &mut *session;
        session.instance = None;

        // The graphs used as nodes first, unless they are there already.
        let lowering = crate::profile::span("refresh.lower graphs");
        let graph = self.library.get(&self.current).unwrap();
        let mut uses: Vec<String> = graph.dependencies().map(str::to_string).collect();
        uses.sort_unstable();
        uses.dedup();
        let lowered_for = Some((self.current.clone(), uses));
        if self.lowered_for != lowered_for {
            (self.programs, self.library_errors) = self.library.lower_used(
                &self.current,
                &self.registry,
                session.engine.programs_mut(),
            );
            self.lowered_for = lowered_for;
        }
        drop(lowering);
        let keep: Vec<_> = self.programs.values().copied().collect();

        // What the preview can not draw goes through a conversion into
        // something it can, if there is one.
        let drawable = |ty: &TypeInfo| self.registry.drawable(ty).is_some();
        let lowering = crate::profile::span("refresh.lower preview");
        let lowered = graph.display.or(graph.output_node()).map(|display| {
            graph.lower_preview(
                Context {
                    registry: &self.registry,
                    programs: session.engine.programs(),
                    graphs: &self.programs,
                },
                display,
                drawable,
            )
        });
        drop(lowering);
        let program = match lowered {
            Some(Ok(program)) => program,
            Some(Err(error)) => {
                self.error = Some(error);
                session.engine.programs_mut().retain(keep);
                return session.show(PreviewContent::Nothing, Vec::new());
            }
            None => {
                session.engine.programs_mut().retain(keep);
                return session.show(PreviewContent::Nothing, Vec::new());
            }
        };

        let id = match session.engine.programs().find(program.hash) {
            Some(id) => id,
            None => session.engine.add_program(program),
        };
        // Drop what the graphs lowered to before the edit.
        session
            .engine
            .programs_mut()
            .retain(keep.into_iter().chain([id]));

        let planning = crate::profile::span("refresh.plan");
        let mut instance = session.engine.instantiate(id);
        // Drop what was planned before the edit.
        session.engine.discard();
        session.engine.plan([&mut instance]);
        drop(planning);
        session.ran = 0;
        session.ran_on_gpu = 0;
        session.overflows.clear();

        // What can be shown of the outputs: a value which can be drawn as
        // it is if there is one, a mesh otherwise.
        let program = session.engine.programs().get(id);
        let output = |name: &str, ty: TypeInfo| {
            let output = &program.outputs[program.output_index(name)?];
            (program.slot(output.slot).ty == ty)
                .then(|| session.engine.output_key(&instance, name))
                .flatten()
        };
        let DrawItems { drawn, materials } =
            DrawItems::of(&session.engine, &self.registry, &instance);
        let drawn = (!drawn.is_empty()).then_some(PreviewContent::Items(drawn));
        let mesh = || {
            Some(PreviewContent::Mesh {
                positions: output("positions", Vec3::INFO)?,
                indices: output("indices", u32::INFO)?,
                normals: output("normals", Vec3::INFO),
            })
        };
        let shown = drawn.or_else(mesh).unwrap_or(PreviewContent::Nothing);

        session.instance = Some(instance);
        session.show(shown, materials);
    }

    /// The mesh of the displayed node, if it has one. This runs whatever
    /// is still planned.
    pub fn mesh(&self) -> Option<PreviewMesh> {
        let mut session = self.session.lock().unwrap();
        let scene = session.scene().clone();
        session.mesh(&scene)
    }

    pub fn shown(&self) -> PreviewContent {
        self.session.lock().unwrap().scene().shown.clone()
    }

    pub fn error(&self) -> Option<&LowerError> {
        self.error.as_ref()
    }

    /// What is wrong with `graph` in the words its nodes are shown in: which
    /// socket of which node, what it takes and what it got.
    fn explain(&self, graph: &Graph, error: &LowerError) -> String {
        let kind = |name: &str| Kind::text_of(&self.kinds_named(name));
        let exact = |name: &str| {
            let meta = self.meta.ty(name);
            meta.map_or(name.to_string(), |meta| meta.label.to_lowercase())
        };
        let port = match (&error.port, &error.kind) {
            (Some(port), _) => Some(port),
            (
                None,
                LowerErrorKind::Build(
                    BuildError::Type { port, .. }
                    | BuildError::Trait { port, .. }
                    | BuildError::Cardinality { port, .. },
                ),
            ) => Some(port),
            _ => None,
        };
        let title = |id: NodeId| {
            let node = graph.node(id)?;
            Some(match (&node.meta.name, &node.kind) {
                (Some(name), _) => name.clone(),
                (None, NodeKind::Node(id)) => self.label(id),
                (None, NodeKind::Graph(name)) => name.clone(),
                (None, NodeKind::Input) => "Input".into(),
                (None, NodeKind::Output) => "Output".into(),
                (None, NodeKind::Join) => "Join".into(),
            })
        };
        let label = port.map(|port| match error.node {
            Some(id) => self.port_text(graph, id, Side::Input, port, 0).0,
            None => label_of(port),
        });
        let at = match (label, error.node.and_then(title)) {
            (Some(label), Some(title)) => format!("{label} of {title}"),
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => String::new(),
        };
        let mismatch = |expected: &str, found: &str| {
            let (takes, got) = (kind(expected), kind(found));
            let note = |name| self.meta.ty(name).map_or("", |meta| meta.note);
            match takes.label == got.label {
                false => format!("takes {}, and this is {}", takes.noun, got.noun),
                // Of the same kind, so only what sets them apart helps.
                true if note(expected) != note(found) && !note(found).is_empty() => {
                    format!("does not take {} {}", got.plural, note(found))
                }
                true => format!(
                    "takes a {}, and this is a {}",
                    exact(expected),
                    exact(found)
                ),
            }
        };
        let says = match &error.kind {
            LowerErrorKind::NeedsLink => "needs something linked to it".into(),
            LowerErrorKind::NotOne | LowerErrorKind::Build(BuildError::Cardinality { .. }) => {
                "takes only one, and this is a list".into()
            }
            LowerErrorKind::Value { expected } => match self.meta.ty(expected) {
                Some(_) => format!("can not read this as {}", kind(expected).plural),
                None => "needs a known type".into(),
            },
            LowerErrorKind::Build(
                BuildError::Type {
                    expected, found, ..
                }
                | BuildError::Trait {
                    expected, found, ..
                },
            ) => mismatch(expected, found),
            LowerErrorKind::Build(BuildError::Unresolved { .. }) => {
                "can not take these together".into()
            }
            LowerErrorKind::Build(BuildError::JoinNothing) => "has nothing to join".into(),
            LowerErrorKind::Build(BuildError::JoinTypes {
                expected, found, ..
            }) => format!(
                "can not join {} and {}",
                kind(expected).plural,
                kind(found).plural
            ),
            LowerErrorKind::UnknownOutput { node, output } => {
                let from = title(*node).unwrap_or_else(|| "its node".into());
                format!("is linked to `{output}`, which {from} does not have")
            }
            _ => {
                let said = LowerError {
                    node: None,
                    port: None,
                    kind: error.kind.clone(),
                }
                .to_string();
                return match at.is_empty() {
                    true => said,
                    false => format!("{at}: {said}"),
                };
            }
        };
        match at.is_empty() {
            true => says,
            false => format!("{at} {says}"),
        }
    }

    /// What the preview has to say beyond its numbers: why nothing or
    /// not all of it is shown. What is planned runs here if the preview
    /// did not get to it yet, so what is said is what happened.
    pub fn message(&self) -> Option<String> {
        let overflow = {
            let mut session = self.session.lock().unwrap();
            session.run();
            session.overflows.first().cloned()
        };
        if let Some(overflow) = overflow {
            return Some(format!(
                "`{}` ran for {} of {} elements, the rest is left out",
                overflow.program, overflow.max, overflow.elements
            ));
        }
        if let Some(error) = &self.error {
            // A graph which is used here and broken itself says more
            // than that it could not be found.
            if let LowerErrorKind::UnknownGraph(name) = &error.kind
                && let Some(inner) = self.library_errors.iter().find(
                    |inner| matches!(inner, LibraryError::Lower { graph, .. } if graph == name),
                )
            {
                return Some(match inner {
                    LibraryError::Lower { graph, error } => match self.library.get(graph) {
                        Some(inner) => format!("in `{graph}`, {}", self.explain(inner, error)),
                        None => inner.to_string(),
                    },
                    LibraryError::Unknown(_) | LibraryError::Cycle(_) => inner.to_string(),
                });
            }
            return Some(self.explain(self.graph(), error));
        }
        if let Some(error) = self.session.lock().unwrap().complaint() {
            return Some(error);
        }
        // Looked at in place: this is asked every frame.
        let nothing = matches!(
            self.session.lock().unwrap().scene.shown,
            PreviewContent::Nothing
        );
        match (nothing, self.displayed()) {
            (false, _) => None,
            (true, Some(_)) => Some("the displayed node has nothing to show".into()),
            (true, None) => Some("no node is displayed".into()),
        }
    }

    /// How many nodes ran for what is shown since it was last planned,
    /// running what is still planned first.
    pub fn ran(&self) -> usize {
        let mut session = self.session.lock().unwrap();
        session.run();
        session.ran
    }

    /// Whether a node runs for each element of what is linked to `input`.
    pub fn is_each(&self, node: NodeId, input: &str) -> bool {
        matches!(
            self.graph().input_of(node, input),
            Some(Input::Link { each: true, .. })
        )
    }

    /// Whether a node can run for each element of an input: it is another
    /// graph and something is linked there.
    pub fn can_be_each(&self, node: NodeId, input: &str) -> bool {
        let graph = matches!(
            self.graph().node(node).map(|n| &n.kind),
            Some(NodeKind::Graph(_))
        );
        graph && matches!(self.graph().input_of(node, input), Some(Input::Link { .. }))
    }

    /// Lets a node which is another graph run for each element of what is
    /// linked to `input`, or once for all of it again.
    pub fn toggle_each(&mut self, node: NodeId, input: &str) {
        if self.can_be_each(node, input) {
            let each = !self.is_each(node, input);
            self.graph_mut().set_each(node, input, each);
            self.refresh();
        }
    }

    /// Whether an input is linked to a parameter of the graph.
    pub fn is_exposed(&self, node: NodeId, input: &str) -> bool {
        self.graph().exposed_as(node, input).is_some()
    }

    /// Links an input to a parameter of the graph named after the input, which is
    /// made if there is none, or makes it a plain value again: the default of the
    /// parameter. A parameter which then has no links and no type of its own is
    /// removed. Any other link stays as it is. Returns whether anything changed.
    pub fn toggle_exposed(&mut self, node: NodeId, input: &str) -> bool {
        let named = name_after(input, &self.port_label(node, Side::Input, input));
        let graph = self.graph_mut();
        let changed = match (
            graph.exposed_as(node, input).map(str::to_string),
            graph.input_of(node, input).cloned(),
        ) {
            (Some(name), _) => {
                let param = graph.param(&name).cloned();
                match param.as_ref().and_then(|param| param.default.clone()) {
                    Some(value) => graph.set(node, input, value).is_ok(),
                    None => graph.reset(node, input).is_some(),
                };
                if graph.param_source(&name).is_none()
                    && param.is_some_and(|param| param.ty.is_none())
                {
                    graph.remove_param(&name);
                }
                true
            }
            // A link, or a node drawn right at the input, is no value.
            (None, Some(Input::Link { .. } | Input::Inline(_))) => false,
            (None, Some(Input::Value(value))) => {
                graph.expose(node, input, &named, Some(value)).is_ok()
            }
            (None, None) => graph.expose(node, input, &named, None).is_ok(),
        };
        if changed {
            self.refresh();
        }
        changed
    }

    /// Whether an output of a node is an output of the whole graph.
    pub fn is_output(&self, node: NodeId, output: &str) -> bool {
        self.graph()
            .outputs()
            .iter()
            .any(|declared| declared.node == node && declared.output == output)
    }

    /// Makes an output of a node an output of the whole graph, which is
    /// what other graphs see of it, or takes it away again.
    pub fn toggle_output(&mut self, node: NodeId, output: &str) {
        let declared = self
            .graph()
            .outputs()
            .iter()
            .find(|declared| declared.node == node && declared.output == output)
            .map(|declared| declared.name.clone());
        let named = name_after(output, &self.port_label(node, Side::Output, output));
        let graph = self.graph_mut();
        match declared {
            Some(name) => graph.remove_output(&name),
            None => {
                let name = unique(&named, |name| {
                    graph.outputs().iter().any(|output| output.name == name)
                });
                let _ = graph.add_output(&name, node, output);
                // The outputs are what is linked to the output node.
                if graph.output_node().is_none() {
                    let right = graph
                        .nodes()
                        .map(|(_, node)| node.meta.position[0])
                        .fold(0.0, f32::max);
                    let top = graph.node(node).map_or(0.0, |node| node.meta.position[1]);
                    let added = graph.add_node(NodeKind::Output);
                    graph.node_mut(added).unwrap().meta.position = [right + 260.0, top];
                }
            }
        }
        self.refresh();
    }

    /// Saves all graphs of the document as one file.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), FileError> {
        self.library.save(path)
    }

    /// Opens a file, also one of a single graph.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FileError> {
        Library::load(path).map(|library| Self::with_library(library, ""))
    }

    /// What is saved in a file.
    pub fn to_json(&self) -> String {
        self.library.to_json()
    }

    #[cfg(test)]
    fn reopened(&self) -> Self {
        Self::with_library(Library::from_json(&self.to_json()).unwrap(), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(document: &Document) -> [NodeId; 3] {
        let find = |id: &str| {
            document
                .graph()
                .nodes()
                .find(|(_, node)| node.kind == NodeKind::Node(id.into()))
                .unwrap()
                .0
        };
        [
            find("curve.nurbs"),
            find("curve.circle"),
            find("curve.sweep"),
        ]
    }

    /// A mesh of the sweep of the example. It is in no palette, but a
    /// file can still name it.
    fn add_mesh(document: &mut Document) -> NodeId {
        let [_, _, sweep] = nodes(document);
        let mesh = document.add_node("surface.mesh", [540.0, 110.0]);
        assert!(document.connect(sweep, "surface", mesh, "surface"));
        mesh
    }

    /// The example with a mesh node shown.
    fn meshed() -> (Document, [NodeId; 4]) {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        // The surface was looked at before, so it is there already.
        document.ran();
        let mesh = add_mesh(&mut document);
        document.set_display(Some(mesh));
        (document, [curve, circle, sweep, mesh])
    }

    #[test]
    fn the_example_shows_its_surface() {
        let document = Document::example();
        // Nothing is picked, so the output node shows the surface.
        assert_eq!(document.graph().display, None);
        assert_eq!(document.displayed(), document.graph().output_node());

        // The sweep is drawn as it is: only the curve, the circle and the
        // sweep run, and nobody makes a mesh.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("a surface can be drawn");
        };
        let DrawItem { key, drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "tube_patch");
        assert_eq!((document.message(), document.ran()), (None, 3));
        assert!(document.mesh().is_none() && document.error().is_none());

        // Saying how many nodes ran runs them, if the preview did not.
        let session = document.session();
        let mut session = session.lock().unwrap();
        assert_eq!(session.run(), 0);
        // One patch for each of the 5 segments of the curve.
        let patches = session.engine_mut().fetch_key::<u32>(key).unwrap().len() / 42;
        // One for each of its 5 segments, and its 2 caps.
        assert_eq!(patches, 5 + 2);
        let (center, radius) = session.bounds().unwrap();
        assert!(radius > 3.0 && (center.y - 3.5).abs() < 0.5);
    }

    /// Bounds are asked for in every frame which casts shadows: only a value
    /// which was not shown before is looked at, and the sphere is around
    /// those which were as well.
    #[test]
    fn bounds_look_at_each_value_once() {
        use std::cell::Cell;

        thread_local!(static LOOKED: Cell<usize> = const { Cell::new(0) });
        // A sphere for each kind of value, far from that of the other.
        fn segments(_: &[u32]) -> Option<Sphere> {
            LOOKED.set(LOOKED.get() + 1);
            Some((Vec3::new(-10.0, 0.0, 0.0), 1.0))
        }
        fn patches(_: &[u32]) -> Option<Sphere> {
            LOOKED.set(LOOKED.get() + 1);
            Some((Vec3::new(10.0, 0.0, 0.0), 1.0))
        }

        let mut document = Document::example();
        let [curve, _, sweep] = nodes(&document);
        let mut drawn = |node, bounds| {
            document.set_display(Some(node));
            document.session().lock().unwrap().run();
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("it can be drawn");
            };
            let mut drawn = drawn[0];
            drawn.drawable.bounds = bounds;
            drawn
        };
        let curve = drawn(curve, segments);
        let sweep = drawn(sweep, patches);

        let session = document.session();
        let mut session = session.lock().unwrap();
        let mut bounds = |shown: &[&DrawItem]| {
            let shown = shown.iter().map(|drawn| **drawn).collect();
            session.show(PreviewContent::Items(shown), Vec::new());
            let before = LOOKED.get();
            let (center, radius) = session.bounds().unwrap();
            assert_eq!(session.bounds(), Some((center, radius)));
            (center.x, radius > 10.0, LOOKED.get() - before)
        };
        assert_eq!(bounds(&[&curve]), (-10.0, false, 1));
        assert_eq!(bounds(&[&curve, &sweep]), (0.0, true, 1));
        assert_eq!(bounds(&[&sweep]), (10.0, false, 0));
        // What is not shown anymore is forgotten.
        assert_eq!(bounds(&[&curve, &sweep]), (0.0, true, 1));
    }

    /// A document whose nodes run on a graphics device, or `None` without
    /// one which can, which fails where CI has one.
    fn document_on_the_gpu() -> Option<Document> {
        use iced::wgpu;

        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = oneiroi_wgpu::instance_backends();
        descriptor.flags = oneiroi_wgpu::instance_flags();
        let instance = wgpu::Instance::new(descriptor);
        let device = pollster::block_on(async {
            let adapter = instance.request_adapter(&Default::default()).await.ok()?;
            let descriptor = wgpu::DeviceDescriptor {
                required_features: adapter.features() & oneiroi_wgpu::FEATURES,
                required_limits: adapter.limits(),
                ..Default::default()
            };
            adapter.request_device(&descriptor).await.ok()
        });
        let supported = device.filter(|(device, _)| oneiroi_wgpu::GpuExecutor::supports(device));
        let Some((device, queue)) = supported else {
            let set = |name| std::env::var_os(name).is_some_and(|value| value != "0");
            let excused = std::env::var_os("ONEIROI_REQUIRE_BINDING_ARRAYS")
                .is_some_and(|value| value == "0");
            assert!(!set("ONEIROI_REQUIRE_GPU") || excused, "no device to test");
            return None;
        };
        let document = Document::example();
        {
            let mut session = document.session.lock().unwrap();
            let executor = session.engine_mut().executor_mut();
            executor.attach(device, queue);
            executor.gpu_mut().unwrap().set_small_on_cpu(0);
        }
        Some(document)
    }

    /// What a frame does: hands over its work, which the device then does.
    fn finish_frame(document: &Document) {
        let mut session = document.session.lock().unwrap();
        let (store, executor) = session.engine_mut().parts_mut();
        let gpu = executor.gpu_mut().unwrap();
        gpu.sync(store);
        gpu.wait();
    }

    /// Copies are drawn once the CPU knows the shape they refer to, and a
    /// mesh once it has it. Until then the scene before is drawn, all of
    /// whose values stay in the store. Scenes a drag makes in the meantime
    /// do not keep the one on its way from being drawn.
    #[test]
    fn the_scene_before_is_drawn_until_the_next_arrived() {
        let Some(mut document) = document_on_the_gpu() else {
            return;
        };
        let [_, _, sweep] = nodes(&document);
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let copies = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", copies, "points"));
        assert!(document.connect(sphere, "surface", copies, "shape"));

        let drawn = |document: &Document| {
            let mut session = document.session.lock().unwrap();
            let scene = session.scene_to_draw();
            // As if the store was full.
            session.engine_mut().end_frame(0);
            session.engine_mut().end_frame(0);
            let store = session.engine_mut().store();
            assert!(scene.keys().all(|key| store.contains(key)));
            (scene.shown.clone(), session.awaiting())
        };
        // Nothing has to be known of a surface to draw it.
        document.set_display(Some(sweep));
        let surface = document.shown();
        assert_eq!(drawn(&document), (surface.clone(), false));

        document.set_display(Some(copies));
        let first = document.shown();
        assert_eq!(drawn(&document), (surface, true));
        assert!(document.set_input(sphere, "radius", "2"));
        let second = document.shown();
        assert!(first != second);
        finish_frame(&document);
        assert_eq!(drawn(&document), (first.clone(), true));
        finish_frame(&document);
        assert_eq!(drawn(&document), (second.clone(), false));
        // Drawn with the second radius, not the first.
        {
            let mut session = document.session.lock().unwrap();
            let PreviewContent::Items(drawn) = &second else {
                panic!("copies are drawn");
            };
            let (elements, groups) = drawn[0].shape.unwrap();
            let summary = session.shape_summary(&drawn[0].drawable, elements, groups);
            // Around the box of the sphere of radius 2.
            assert!((summary.unwrap().spheres[0][3] - 2.0 * 3.0f32.sqrt()).abs() < 1e-3);
        }

        // A mesh node runs on the CPU, so any value only the GPU has stands
        // in for a mesh made there.
        let PreviewContent::Items(values) = &second else {
            panic!("copies are drawn");
        };
        let mesh = PreviewContent::Mesh {
            positions: values[0].key,
            indices: values[0].key,
            normals: None,
        };
        let mut session = document.session.lock().unwrap();
        session.show(mesh.clone(), Vec::new());
        drop(session);
        assert_eq!(drawn(&document), (second, true));
        finish_frame(&document);
        assert_eq!(drawn(&document), (mesh, false));
    }

    /// Around the ground and what stands on it, however the copies there are
    /// scaled and turned: the shadows are drawn for this sphere.
    #[test]
    fn bounds_of_scattered_copies_go_as_far_as_they_do() {
        let mut document = Document::example();
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let placed = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", placed, "points"));
        assert!(document.connect(sphere, "surface", placed, "shape"));
        for (node, port, value) in [
            (plane, "width", "6"),
            (plane, "depth", "8"),
            (sphere, "radius", "1"),
            (placed, "scale", "0.5"),
        ] {
            assert!(document.set_input(node, port, value), "{port}");
        }
        document.set_display(Some(placed));
        let mut radius = |port: &str, value: &str| {
            assert!(document.set_input(placed, port, value), "{port}");
            document.session().lock().unwrap().bounds().unwrap().1
        };
        let alike = radius("seed", "1");
        // At least from the middle to a corner, and half of the sphere.
        assert!(alike > 5.5 && alike < 12.0, "{alike}");
        assert_eq!(radius("random_turn", "180"), alike);
        assert_eq!(radius("random_scale", "0.9"), alike);
        assert!(radius("scale", "4") > alike + 3.0);
    }

    /// Values only the GPU has are asked for and nothing waits for them.
    /// What is shown in the meantime does not start over: the sphere around
    /// what was shown before arrives first, then the current one.
    #[test]
    fn bounds_follow_what_the_gpu_makes_without_waiting() {
        let Some(mut document) = document_on_the_gpu() else {
            return;
        };
        let [curve, _, sweep] = nodes(&document);
        let expected = |node| {
            let mut document = Document::example();
            document.set_display(Some(node));
            document.session.lock().unwrap().bounds().unwrap()
        };
        let close = |found: Option<Sphere>, node| {
            let ((a, r), (b, s)) = (found.expect("it arrived"), expected(node));
            assert!(
                a.distance(b) < 1e-2 && (r - s).abs() < 1e-2,
                "{a} {r}, {b} {s}"
            );
        };
        let bounds = |document: &Document| {
            let mut session = document.session.lock().unwrap();
            (session.bounds(), session.last_bounds(), session.awaiting())
        };

        document.set_display(Some(curve));
        assert_eq!(bounds(&document), (None, None, true));
        document.set_display(Some(sweep));
        finish_frame(&document);
        let (now, last, awaiting) = bounds(&document);
        assert!(now.is_none() && awaiting);
        close(last, curve);
        finish_frame(&document);
        let (now, last, awaiting) = bounds(&document);
        assert!(now == last && !awaiting);
        close(now, sweep);
        assert!((expected(curve).1 - expected(sweep).1).abs() > 0.1);
    }

    #[test]
    fn a_mesh_node_shows_its_mesh() {
        let (document, _) = meshed();
        let mesh = document.mesh().unwrap();
        // 5 segments and 2 caps, each a grid of the same size.
        assert!(!mesh.positions.is_empty() && mesh.positions.len() % 7 == 0);
        assert!(mesh.normals.is_some());
        // Only the mesh was new, the surface was there from before.
        assert_eq!((document.message(), document.ran()), (None, 1));
        assert!(document.session().lock().unwrap().bounds().unwrap().1 > 3.0);
    }

    #[test]
    fn an_image_is_named_by_the_path_of_its_file() {
        let (mut document, _) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        assert_eq!(
            document.input_text(texture, "image").unwrap(),
            (String::new(), true)
        );
        assert_eq!(document.image_error(texture, "image"), None);
        // A path, not numbers: no fields, any text, and saved as text.
        let target = Target::Input(texture, "image".into());
        assert!(document.fields(&target).is_none());
        assert!(document.set_input(texture, "image", " textures/bricks 2.png "));
        assert_eq!(
            document.input_text(texture, "image").unwrap(),
            ("textures/bricks 2.png".into(), true)
        );
        let json = document.to_json();
        assert!(json.contains("textures/bricks 2.png"), "{json}");
    }

    #[test]
    fn an_unlinked_uv_is_told_to_be_the_surface_uv() {
        let (mut document, [_, _, sweep, _]) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        let tip = |document: &Document, node, name: &str| {
            let view = document.view(node).unwrap();
            let port = view.inputs.iter().find(|port| port.name == name).unwrap();
            crate::look::input_tip(document, port)
        };
        assert_eq!(
            document.input_text(texture, "uv").unwrap(),
            ("Surface UV".into(), false)
        );
        assert!(tip(&document, texture, "uv").contains("without a link it is the Surface UV"));
        // Other inputs which are left out are still nothing.
        assert!(tip(&document, sweep, "scale").contains("does without it"));
    }

    #[test]
    fn only_images_which_are_still_read_are_complained_about() {
        let (mut document, [_, _, sweep, _]) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        let output = document.add_node("material.output", [0.0, 0.0]);
        let set = document.add_node("material.set", [0.0, 0.0]);
        let uv = document.add_node("material.surface_uv", [0.0, 0.0]);
        assert!(document.connect(uv, "uv", texture, "uv"));
        assert!(document.connect(texture, "color", output, "base_color"));
        assert!(document.connect(output, "material", set, "material"));
        assert!(document.connect(sweep, "surface", set, "shape"));
        document.set_display(Some(set));
        document.set_input(texture, "image", "gone.png");
        assert_eq!(document.message(), None);

        // As the preview finds out while it draws.
        let broken = [
            ("gone.png", "gone.png: not found"),
            ("old.png", "old.png: bad"),
        ];
        document.session().lock().unwrap().image_errors = broken
            .map(|(path, error)| (path.into(), error.to_string()))
            .to_vec();
        assert_eq!(document.message().unwrap(), "gone.png: not found");
        assert_eq!(
            document.image_error(texture, "image").unwrap(),
            "gone.png: not found"
        );
        // Another file is picked: the old one is nobody's problem.
        document.set_input(texture, "image", "there.png");
        assert_eq!(document.image_error(texture, "image"), None);
        assert_eq!(document.message(), None);
    }

    #[test]
    fn the_light_is_saved_and_changes_nothing_a_graph_makes() {
        let mut document = Document::example();
        document.ran();
        let generation = document.session().lock().unwrap().scene().generation;
        let mut image = EnvironmentImage::new("light/studio.hdr");
        image.intensity = 250.0;
        document.set_environment(Some(image.clone()));
        {
            let session = document.session();
            let mut session = session.lock().unwrap();
            assert_eq!(session.environment, Some(image.clone()));
            assert_eq!((session.run(), session.scene().generation), (0, generation));
        }
        // It comes back with the file, for the preview too.
        let loaded = document.reopened();
        assert_eq!(loaded.environment(), Some(&image));
        assert_eq!(loaded.session().lock().unwrap().environment, Some(image));

        document.set_environment(None);
        assert_eq!(document.session().lock().unwrap().environment, None);
        assert!(!document.to_json().contains("environment"));
    }

    #[test]
    fn numbers_which_can_be_per_pixel_are_typed_in_like_any() {
        let (mut document, _) = meshed();
        let math = document.add_node("value.math", [0.0, 0.0]);
        // The pin takes a number or a number per pixel, and what is typed in
        // is a number.
        let a = document.view(math).unwrap().inputs[0].clone();
        assert!(matches!(a.ty, PinType::Trait(_)));
        assert_eq!(a.typed(), Some(f32::INFO));
        assert_eq!(document.input_text(math, "a").unwrap(), ("0".into(), true));
        assert!(document.set_input(math, "a", "1.5, 2"));
        assert_eq!(
            document.input_text(math, "a").unwrap(),
            ("1.5, 2".into(), true)
        );
        assert!(!document.set_input(math, "a", "tiny"));

        let output = document.add_node("material.output", [0.0, 0.0]);
        assert!(document.set_input(output, "base_color", "0.1, 0.2, 0.3"));
        // A single color: every pixel has the same.
        assert!(!document.set_input(output, "base_color", "0.1, 0.2, 0.3, 1, 1, 1"));
        // A port which only a link gives a type has nothing to type in.
        let noise = document.add_node("value.noise", [0.0, 0.0]);
        assert_eq!(
            document.input_text(noise, "vectors").unwrap(),
            ("needs a link".into(), false)
        );
    }

    /// A surface with a material is drawn with it, and its constants are
    /// outputs which the preview finds: a value typed in is one of them,
    /// and typing in another changes only that, not the shader.
    #[test]
    fn a_surface_is_shown_with_its_material() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        assert!(document.set_input(output, "base_color", "0.1, 0.2, 0.3"));
        document.set_display(Some(set));

        let shown = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            assert_eq!(drawn.len(), 1);
            assert_eq!(drawn[0].drawable.ty.name, "tube_patch");
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            let material = session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap();
            // The constants of three words.
            let mut colors = Vec::new();
            for &key in &material.constants {
                let words = session.engine_mut().fetch_key::<u32>(key).unwrap();
                if let [x, y, z] = *words {
                    colors.push(Vec3::new(
                        f32::from_bits(x),
                        f32::from_bits(y),
                        f32::from_bits(z),
                    ));
                }
            }
            (material.structure, colors)
        };
        let (structure, colors) = shown(&document);
        // The base colour and the light it gives off, nothing.
        assert_eq!(colors, [Vec3::new(0.1, 0.2, 0.3), Vec3::ZERO]);

        assert!(document.set_input(output, "base_color", "1, 0, 0"));
        assert_eq!(shown(&document), (structure, vec![Vec3::X, Vec3::ZERO]));
    }

    /// A material of single values or of where on its patch a pixel is is
    /// baked, each image as large as the pattern in it is fine; one of
    /// where in the world a pixel is never.
    #[test]
    fn a_material_of_its_surface_uv_is_baked() {
        use oneiroi_core::material::{BAKE_MAX_SIZE, BAKE_MIN_SIZE, BAKE_SIZE};
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        document.set_display(Some(set));
        let bake = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap()
                .bake
                .map(|plan| plan.sizes)
        };
        assert_eq!(bake(&document), Some([1, 1, 1]));
        let uv = document.add_node("material.surface_uv", [300.0, 300.0]);
        assert!(document.connect(uv, "uv", output, "base_color"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 1, 1]));
        // Noise of the uv: four texels and a bit to a cell of its finest
        // octave, 5 x 2^2 cells, so 113 rounded up.
        let noise = document.add_node("value.noise", [300.0, 200.0]);
        assert!(document.connect(uv, "uv", noise, "vectors"));
        assert!(document.connect(noise, "values", output, "perceptual_roughness"));
        assert!(document.set_input(noise, "scale", "5"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 128, 1]));
        assert!(document.set_input(noise, "scale", "40"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 1024, 1]));
        assert!(document.set_input(noise, "detail", "6"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, BAKE_MAX_SIZE, 1]));
        // A scale worked out by the graph is only known on the GPU.
        let math = document.add_node("value.math", [100.0, 200.0]);
        assert!(document.connect(math, "values", noise, "scale"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, BAKE_SIZE, 1]));
        let position = document.add_node("material.position", [300.0, 400.0]);
        assert!(document.connect(position, "position", output, "emissive"));
        assert_eq!(bake(&document), None);
    }

    /// Material Output says whether its material is baked: `live` never,
    /// `bake` always, outside the budget; neither changes its shader, and
    /// neither bakes one which reads more of the pixel.
    #[test]
    fn material_output_says_whether_it_is_baked() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let uv = document.add_node("material.surface_uv", [300.0, 300.0]);
        assert!(document.connect(uv, "uv", output, "base_color"));
        document.set_display(Some(set));
        let shown = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            let material = session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap();
            (material.structure, material.bake.map(|plan| plan.forced))
        };
        let (structure, auto) = shown(&document);
        assert_eq!(auto, Some(false));
        assert!(document.choose(output, "baking", "live"));
        assert_eq!(shown(&document), (structure, None));
        assert!(document.choose(output, "baking", "bake"));
        assert_eq!(shown(&document), (structure, Some(true)));
        let position = document.add_node("material.position", [300.0, 400.0]);
        assert!(document.connect(position, "position", output, "emissive"));
        assert_eq!(shown(&document).1, None);
    }

    /// Noise of the UV in meters which tiles is baked as one tile: a tile
    /// of 4 cells of noise of scale 2 is 2 meters wide, 2 x 2 x 2^2 cells
    /// of its finest octave, at a bit over 4 texels each: 91, rounded up.
    /// Noise which does not tile stays live.
    #[test]
    fn noise_of_meters_which_tiles_is_baked_as_a_tile() {
        use oneiroi_core::material::BakeDomain;
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let meters = document.add_node("material.uv_meters", [100.0, 300.0]);
        let noise = document.add_node("value.noise", [300.0, 200.0]);
        assert!(document.connect(meters, "uv", noise, "vectors"));
        assert!(document.connect(noise, "values", output, "perceptual_roughness"));
        assert!(document.set_input(noise, "scale", "2"));
        document.set_display(Some(set));
        let bake = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap()
                .bake
                .map(|plan| (plan.domain, plan.period, plan.sizes))
        };
        assert_eq!(bake(&document), None);
        assert!(document.set_input(noise, "tile", "4"));
        assert_eq!(
            bake(&document),
            Some((BakeDomain::Meters, 2.0, [1, 128, 1]))
        );
    }

    /// A join of a surface with a material and the same without is drawn
    /// as the two slices of one value: each is its own part of it, drawn
    /// with its own material.
    #[test]
    fn a_join_of_two_materials_is_shown_in_runs() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let join = document.add(NodeKind::Join, [900.0, 110.0]);
        assert!(document.connect(set, "shape", join, NEW_PORT));
        assert!(document.connect(sweep, "surface", join, NEW_PORT));
        document.set_display(Some(join));
        assert!(document.error().is_none(), "{:?}", document.error());

        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("surfaces can be drawn");
        };
        assert_eq!(drawn.len(), 2);
        assert!(drawn[0].material.is_some());
        assert_eq!(drawn[1].material, None);
        assert_ne!(drawn[0].key, drawn[1].key);
        let session = document.session();
        let mut session = session.lock().unwrap();
        session.run();
        let engine = session.engine_mut();
        let slices: Vec<Vec<u32>> = drawn
            .iter()
            .map(|drawn| engine.fetch_key::<u32>(drawn.key).unwrap().to_vec())
            .collect();
        assert!(!slices[0].is_empty());
        assert_eq!(slices[0], slices[1]);
        // One after the other in one page: the preview draws both in one
        // view, a draw for each shader.
        let store = engine.parts_mut().0;
        assert_eq!(
            oneiroi_wgpu::items::slices_of(&drawn, |key| store.get(key)),
            [0..2]
        );
    }

    #[test]
    fn edits_show_up_in_the_preview() {
        let (mut document, [curve, circle, sweep, mesh]) = meshed();
        let before = document.session().lock().unwrap().scene().generation;

        let fine = document.mesh().unwrap().positions.len();
        assert!(document.set_input(mesh, "tolerance", "0.05"));
        assert_ne!(
            before,
            document.session().lock().unwrap().scene().generation
        );
        assert!(document.mesh().unwrap().positions.len() < fine);
        // The surface is what it was, only its mesh had to be made again.
        assert_eq!(document.ran(), 1);

        // Text which is not a value of the input changes nothing.
        let after = document.session().lock().unwrap().scene().generation;
        assert!(!document.set_input(mesh, "tolerance", "tiny"));
        // A single value, not a list.
        assert!(!document.set_input(mesh, "tolerance", "0.1, 0.2"));
        assert!(!document.set_input(curve, "points", "1, 2, 3"));
        assert!(!document.set_input(sweep, "profile", "1"));
        assert_eq!(document.session().lock().unwrap().scene().generation, after);

        assert_eq!(
            document.input_text(circle, "radius").unwrap(),
            ("0.25".into(), true)
        );
        assert_eq!(
            document.input_text(mesh, "tolerance").unwrap(),
            ("0.05".into(), true)
        );
        assert_eq!(
            document.input_text(sweep, "spine").unwrap(),
            ("linked".into(), false)
        );
        assert_eq!(
            document.input_text(sweep, "profile").unwrap(),
            ("linked".into(), false)
        );
        document.reset(sweep, "profile");
        assert_eq!(
            document.input_text(sweep, "profile").unwrap(),
            ("needs a link".into(), false)
        );
        // A curve can not be typed in: the scale is nothing without a link,
        // and the spine can not do without one.
        assert_eq!(
            document.input_text(sweep, "scale").unwrap(),
            ("none".into(), false)
        );
        document.reset(sweep, "spine");
        assert_eq!(
            document.input_text(sweep, "spine").unwrap(),
            ("needs a link".into(), false)
        );
    }

    #[test]
    fn required_inputs_are_told_from_optional_ones() {
        let document = Document::example();
        let [curve, _, sweep] = nodes(&document);
        let required = |node, name: &str| {
            let view = document.view(node).unwrap();
            let port = view.inputs.iter().find(|port| port.name == name).unwrap();
            (port.required, crate::look::optional(port))
        };
        // Linked or not, the spine and the profile are needed, the scale
        // and the knots are not, and the ends always have one.
        assert_eq!(required(sweep, "spine"), (true, false));
        assert_eq!(required(sweep, "profile"), (true, false));
        assert_eq!(required(sweep, "scale"), (false, true));
        assert_eq!(required(sweep, "ends"), (false, false));
        assert_eq!(required(curve, "points"), (true, false));
        assert_eq!(required(curve, "knots"), (false, true));
    }

    #[test]
    fn a_missing_required_input_breaks_its_node() {
        let mut document = Document::example();
        let [curve, _, sweep] = nodes(&document);
        assert!(document.error().is_none(), "{:?}", document.error());
        document.reset(sweep, "spine");
        let error = document.error().unwrap();
        assert_eq!(
            (error.node, error.port.as_deref()),
            (Some(sweep), Some("spine"))
        );
        assert!(matches!(error.kind, LowerErrorKind::NeedsLink));
        assert!(document.connect(curve, "segments", sweep, "spine"));
        assert!(document.error().is_none(), "{:?}", document.error());
    }

    #[test]
    fn edits_do_not_pile_up_programs() {
        let (mut document, [_, _, _, mesh]) = meshed();
        for step in 1..20 {
            assert!(document.set_input(mesh, "tolerance", &(step as f32 * 0.01).to_string()));
        }
        // The one of the preview, the graph uses no others.
        let programs = |document: &Document| {
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.engine_mut().programs().len()
        };
        assert_eq!(programs(&document), 1);

        // The palace also has one for each graph it uses, however indirect.
        let mut document = Document::example();
        assert!(document.open("palace"));
        let used = document
            .graphs()
            .iter()
            .filter(|name| *name != "palace" && document.library.uses("palace", name))
            .count();
        assert!(used > 1);
        assert_eq!(programs(&document), used + 1);
        let (node, handle) = document
            .graph()
            .nodes()
            .find_map(|(id, _)| Some((id, document.gizmo(id)?.handles.first()?.clone())))
            .unwrap();
        for step in 1..20 {
            assert!(document.drag_gizmo(node, &handle, [step as f32, 0.0, 0.0]));
        }
        assert_eq!(programs(&document), used + 1);
    }

    #[test]
    fn links_are_checked_and_can_be_undone() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let mesh = add_mesh(&mut document);

        // A radius is not a profile and a curve is not a number.
        assert!(!document.connect(curve, "segments", circle, "radius"));
        assert!(!document.connect(mesh, "positions", sweep, "profile"));
        // A curve is a profile too, and only a surface can become a mesh.
        assert!(document.accepts(curve, "segments", sweep, "profile"));
        assert!(document.accepts(sweep, "surface", mesh, "surface"));
        assert!(!document.accepts(curve, "segments", mesh, "surface"));
        // A link back would be a cycle.
        assert!(!document.connect(mesh, "positions", mesh, "surface"));

        document.disconnect(circle, "circle", sweep, "profile");
        assert_eq!(document.shown(), PreviewContent::Nothing);
        assert_eq!(
            document.message().unwrap(),
            "Profile of Sweep needs something linked to it"
        );
        assert_eq!(document.error().unwrap().node, Some(sweep));

        assert!(document.connect(circle, "circle", sweep, "profile"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)) && document.error().is_none());
    }

    #[test]
    fn any_node_can_be_displayed() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let mesh = add_mesh(&mut document);

        // A curve and a circle are shown as the lines they are. The sweep
        // was never looked at, so only the curve had to run.
        document.set_display(Some(curve));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("a curve can be drawn");
        };
        assert_eq!(drawn[0].drawable.ty.name, "cubic_nurbs_segment");
        assert_eq!((document.message(), document.ran()), (None, 1));
        document.set_display(Some(circle));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        assert!(document.session().lock().unwrap().bounds().unwrap().1 > 0.2);

        // Frames are neither a line nor a surface nor a mesh.
        let frames = document.add_node("curve.sample", [0.0, 0.0]);
        document.connect(curve, "segments", frames, "segments");
        document.set_display(Some(frames));
        assert_eq!(document.shown(), PreviewContent::Nothing);
        assert_eq!(
            document.message().as_deref(),
            Some("the displayed node has nothing to show")
        );

        document.set_display(Some(mesh));
        assert!(matches!(document.shown(), PreviewContent::Mesh { .. }));
        document.set_display(Some(sweep));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));

        // Without it the output node is shown again, which has nothing.
        document.remove_nodes(&[sweep]);
        assert_eq!(document.graph().display, None);
        assert_eq!(document.displayed(), document.graph().output_node());
        assert_eq!(
            document.message().as_deref(),
            Some("the displayed node has nothing to show")
        );
    }

    #[test]
    fn nodes_are_shown_as_the_registry_describes_them() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let mesh = add_mesh(&mut document);

        let view = document.view(sweep).unwrap();
        assert_eq!(view.title, "Sweep");
        let ports = |ports: &[PortView]| -> Vec<_> {
            ports
                .iter()
                .map(|p| (p.name.clone(), p.ty.name()))
                .collect()
        };
        assert_eq!(
            ports(&view.inputs),
            [
                ("spine".to_string(), "cubic_nurbs_segment"),
                ("profile".to_string(), "profile"),
                ("ends".to_string(), "u32"),
                ("scale".to_string(), "cubic_nurbs_segment")
            ]
        );
        // What comes out is known by what went in: a circle along a curve.
        assert_eq!(
            ports(&view.outputs),
            [("surface".to_string(), "tube_patch")]
        );
        assert_eq!(document.view(mesh).unwrap().outputs.len(), 4);

        let labels: Vec<_> = document.palette().iter().map(|e| e.to_string()).collect();
        assert_eq!(
            labels,
            [
                "Curve / Arc",
                "Curve / Circle",
                "Curve / Curve 2D",
                "Curve / NURBS Curve",
                "Curve / Polyline",
                "Curve / Rectangle",
                "Curve / Sample Curve",
                "Curve / Sweep",
                "Curve / Translate Curve",
                "Instance / Instance on Points",
                "Instance / Transform",
                "Material / Image Texture",
                "Material / Instance Position",
                "Material / Material Output",
                "Material / Normal",
                "Material / Part",
                "Material / Position",
                "Material / Random per Instance",
                "Material / Set Material",
                "Material / Standard Material",
                "Material / Surface UV",
                "Material / Triplanar Texture",
                "Material / UV in Meters",
                "Points / Distribute Points",
                "Points / Points on Circle",
                "Points / Points on Grid",
                "Points / Points on Line",
                "Surface / Cone",
                "Surface / Cylinder",
                "Surface / Disk",
                "Surface / Loft",
                "Surface / Plane",
                "Surface / Revolve",
                "Surface / Sphere",
                "Surface / Torus",
                "Value / Combine XYZ",
                "Value / Distance",
                "Value / Map Range",
                "Value / Math",
                "Value / Mix",
                "Value / Noise",
                "Value / Numbers",
                "Value / Random Value",
                "Value / Separate XYZ",
                "Value / Vector Math",
                "Value / Vectors",
                "Graph / Input",
                "Graph / Output",
                "Graph / Join",
                "Graph / apple tree",
                "Graph / baluster",
                "Graph / bay",
                "Graph / blossom",
                "Graph / branch",
                "Graph / cherry tree",
                "Graph / column",
                "Graph / fence",
                "Graph / instances",
                "Graph / leaf",
                "Graph / meadow",
                "Graph / palace",
                "Graph / portico",
                "Graph / roof ring",
                "Graph / wildflower",
                "Graph / window",
                "Graph / wing"
            ]
        );

        let added = document.add_node("curve.sample", [10.0, 20.0]);
        assert_eq!(
            document.graph().node(added).unwrap().meta.position,
            [10.0, 20.0]
        );
        document.move_nodes(&[added], [5.0, -5.0]);
        assert_eq!(
            document.graph().node(added).unwrap().meta.position,
            [15.0, 15.0]
        );
    }

    fn radius(document: &Document) -> f32 {
        document.session().lock().unwrap().bounds().unwrap().1
    }

    #[test]
    fn pins_are_coloured_by_what_they_carry() {
        let document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let hue = |node, output: bool| {
            let view = document.view(node).unwrap();
            let port = if output {
                &view.outputs[0]
            } else {
                &view.inputs[1]
            };
            document.kind_text(port).hue
        };
        // A circle is stored as something else than a NURBS curve, and both are
        // curves. So is what goes into a sweep.
        let amber = Kind::Curve.text().hue;
        assert_eq!(hue(curve, true), amber);
        assert_eq!(hue(circle, true), amber);
        assert_eq!(hue(sweep, false), amber);
        assert_eq!(document.kind_text(&new_port()).label, "Anything");
    }

    #[test]
    fn ports_are_described_by_notes_over_their_nodes() {
        let mut document = Document::example();
        let [curve, _, sweep] = nodes(&document);

        let view = document.view(curve).unwrap();
        assert_eq!(view.title, "NURBS Curve");
        assert!(view.doc.starts_with("A smooth curve"), "{}", view.doc);
        let points = &view.inputs[0];
        assert_eq!(
            (points.name.as_str(), points.label.as_str()),
            ("points", "Control points")
        );
        assert!(points.doc.contains("weight"), "{}", points.doc);

        // A note changes what is shown.
        document.set_note(
            sweep,
            Side::Input,
            "spine",
            Note {
                label: Some("Path".into()),
                doc: Some("Where the tube *goes*.".into()),
            },
        );
        let spine = document.view(sweep).unwrap().inputs[0].clone();
        assert_eq!(
            (spine.label.as_str(), spine.doc.as_str()),
            ("Path", "Where the tube *goes*.")
        );

        // An empty one takes it away again.
        document.set_note(
            sweep,
            Side::Input,
            "spine",
            Note {
                label: Some(" ".into()),
                doc: None,
            },
        );
        assert_eq!(document.note(sweep, Side::Input, "spine"), Note::default());
        assert_eq!(document.view(sweep).unwrap().inputs[0].label, "Spine");
    }

    #[test]
    fn a_graph_as_a_node_is_described_by_what_is_inside() {
        let mut document = Document::example();
        document.new_graph();
        let circle = document.add_node("curve.circle", [0.0, 0.0]);
        assert!(document.toggle_exposed(circle, "radius"));
        document.toggle_output(circle, "circle");

        document.open("tube");
        let used = document.add(NodeKind::Graph("graph".into()), [0.0, 0.0]);
        let view = document.view(used).unwrap();
        // Without notes, like the ports the parameters and outputs come from.
        assert_eq!(view.doc, "");
        assert_eq!(view.inputs[0].label, "Radius");
        assert_eq!(view.inputs[0].doc, "The radius.");

        // A note inside wins over the node, and one of the graph over both.
        document.open("graph");
        document.set_note(
            circle,
            Side::Input,
            "radius",
            Note {
                label: None,
                doc: Some("How round.".into()),
            },
        );
        document.open("tube");
        assert_eq!(document.view(used).unwrap().inputs[0].doc, "How round.");
        document.open("graph");
        let mut about = document.about().clone();
        about.doc = Some("A circle of its own.".into());
        about.set_param_note(
            "radius",
            Note {
                label: Some("Size".into()),
                doc: Some("How large.".into()),
            },
        );
        document.set_about(about);
        document.open("tube");
        let view = document.view(used).unwrap();
        assert_eq!(view.doc, "A circle of its own.");
        assert_eq!(
            (view.inputs[0].label.as_str(), view.inputs[0].doc.as_str()),
            ("Size", "How large.")
        );
        assert_eq!(view.outputs[0].doc, "The circle.");

        // And a note on the node in this graph wins over all of them.
        document.set_note(
            used,
            Side::Input,
            "radius",
            Note {
                label: Some("Thickness".into()),
                doc: None,
            },
        );
        let view = document.view(used).unwrap();
        assert_eq!(
            (view.inputs[0].label.as_str(), view.inputs[0].doc.as_str()),
            ("Thickness", "How large.")
        );

        let mut loaded = document.reopened();
        loaded.open("tube");
        assert_eq!(loaded.view(used), document.view(used));
    }

    #[test]
    fn graphs_are_nodes_in_other_graphs() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let thin = radius(&document);

        // A graph of its own for the profile: a circle whose radius is a
        // parameter and which is what the graph gives.
        let profile = document.new_graph();
        assert_eq!((profile.as_str(), document.current()), ("graph", "graph"));
        let circle = document.add_node("curve.circle", [0.0, 0.0]);
        assert!(document.set_input(circle, "radius", "0.5"));
        assert!(document.toggle_exposed(circle, "radius"));
        document.toggle_output(circle, "circle");
        assert!(document.is_exposed(circle, "radius") && document.is_output(circle, "circle"));

        // Back in the first graph it can be picked like any node.
        assert!(document.open("tube"));
        let entry = document
            .palette()
            .iter()
            .find(|entry| entry.to_string() == "Graph / graph")
            .unwrap();
        let used = document.add(entry.kind.clone(), [0.0, 0.0]);
        let view = document.view(used).unwrap();
        assert_eq!((view.title.as_str(), view.known), ("graph", true));
        assert_eq!(view.inputs[0].name, "radius");
        assert_eq!(view.outputs[0].ty.name(), "circle");
        assert_eq!(document.input_text(used, "radius").unwrap().0, "0.5");

        // Its circle is a profile, and a thicker one than before.
        assert!(document.connect(used, "circle", sweep, "profile"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        let thick = radius(&document);
        assert!(thick > thin + 0.2, "{thick} {thin}");
        assert!(document.set_input(used, "radius", "0.25"));
        assert!((radius(&document) - thin).abs() < 1e-3);

        // An edit inside the other graph is seen here.
        document.reset(used, "radius");
        document.open("graph");
        assert!(document.is_exposed(circle, "radius"));
        assert!(document.set_param("radius", "1"));
        assert_eq!(document.param_text("radius").as_deref(), Some("1"));
        document.open("tube");
        assert!(radius(&document) > thick);

        // A graph can not be put into one which it is used by.
        document.open("graph");
        assert!(
            document
                .palette()
                .iter()
                .all(|entry| entry.kind != NodeKind::Graph("tube".into()))
        );

        // One program per graph and the one of the preview, however many
        // edits there were.
        let graphs = document.graphs().len();
        let session = document.session();
        assert!(session.lock().unwrap().engine_mut().programs().len() <= graphs + 1);
        drop(session);

        // All of it survives its file.
        let loaded = document.reopened();
        assert_eq!(
            loaded.graphs(),
            [
                "apple tree",
                "baluster",
                "bay",
                "blossom",
                "branch",
                "cherry tree",
                "column",
                "fence",
                "graph",
                "instances",
                "leaf",
                "meadow",
                "palace",
                "portico",
                "roof ring",
                "tube",
                "wildflower",
                "window",
                "wing"
            ]
        );
        let mut loaded = loaded;
        loaded.open("tube");
        assert!(radius(&loaded) > thick);
    }

    #[test]
    fn a_graph_can_run_for_each_element() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);

        // A graph which sweeps a circle of any radius along the curve.
        let name = document.new_graph();
        let inner_curve = document.add_node("curve.nurbs", [0.0, 0.0]);
        let points: Vec<String> = (0..8)
            .flat_map(|i| {
                [
                    ((i % 2) as f32).to_string(),
                    i.to_string(),
                    "0".into(),
                    "1".into(),
                ]
            })
            .collect();
        assert!(document.set_input(inner_curve, "points", &points.join(",")));
        let knots: Vec<_> = clamped_uniform_knots(8)
            .iter()
            .map(f32::to_string)
            .collect();
        assert!(document.set_input(inner_curve, "knots", &knots.join(",")));
        let inner_circle = document.add_node("curve.circle", [0.0, 0.0]);
        document.toggle_exposed(inner_circle, "radius");
        let inner_sweep = document.add_node("curve.sweep", [0.0, 0.0]);
        assert!(document.connect(inner_curve, "segments", inner_sweep, "spine"));
        assert!(document.connect(inner_circle, "circle", inner_sweep, "profile"));
        document.toggle_output(inner_sweep, "surface");

        // Back in the first graph, three tubes of three radii.
        document.open("tube");
        let radii = document.add_node("value.f32", [0.0, 0.0]);
        assert!(document.set_input(radii, "values", "0.1, 0.2, 0.3"));
        let tubes = document.add(NodeKind::Graph(name), [0.0, 0.0]);
        assert!(document.connect(radii, "values", tubes, "radius"));
        assert!(document.can_be_each(tubes, "radius") && !document.can_be_each(sweep, "spine"));
        document.toggle_each(tubes, "radius");
        assert!(document.is_each(tubes, "radius"));
        assert_eq!(
            document.input_text(tubes, "radius").unwrap().0,
            "each element"
        );

        document.set_display(Some(tubes));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the tubes are a surface");
        };
        let DrawItem { key, drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "tube_patch");
        // The numbers, the curve once, and a circle and a sweep for each.
        assert_eq!((document.message(), document.ran()), (None, 8));
        let session = document.session();
        let patches = session
            .lock()
            .unwrap()
            .engine_mut()
            .fetch_key::<u32>(key)
            .unwrap()
            .len()
            / 42;
        // Three tubes, each of the five segments of the curve and two caps.
        assert_eq!(patches, 3 * (5 + 2));
        drop(session);

        // Once for all of it again, which is one tube of the first radius.
        document.toggle_each(tubes, "radius");
        assert!(!document.is_each(tubes, "radius"));
        let _ = (curve, circle);
    }

    #[test]
    fn a_broken_graph_says_what_is_wrong_where_it_is_used() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);

        let name = document.new_graph();
        let inner = document.add_node("curve.sweep", [0.0, 0.0]);
        document.toggle_output(inner, "surface");
        document.open("tube");
        let used = document.add(NodeKind::Graph(name), [0.0, 0.0]);
        document.set_display(Some(used));

        // The sweep in there has no profile, which is the real problem.
        let message = document.message().unwrap();
        assert_eq!(
            message,
            "in `graph`, Spine of Sweep needs something linked to it"
        );
        assert!(!document.view(used).unwrap().known);

        // Everything else keeps working.
        document.set_display(Some(sweep));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
    }

    #[test]
    fn outputs_and_parameters_can_be_taken_back() {
        let mut document = Document::example();
        let [_, circle, sweep] = nodes(&document);

        // The surface is an output of the example already.
        document.toggle_output(circle, "circle");
        let names: Vec<_> = document
            .graph()
            .outputs()
            .iter()
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(names, ["surface", "circle"]);
        document.toggle_output(sweep, "surface");
        assert!(!document.is_output(sweep, "surface") && document.is_output(circle, "circle"));

        // The value an input had is what the parameter starts with, and
        // what it goes back to.
        assert!(document.toggle_exposed(circle, "radius"));
        assert_eq!(
            document.input_text(circle, "radius").unwrap(),
            ("parameter `radius`".into(), false)
        );
        assert_eq!(document.param_text("radius").as_deref(), Some("0.25"));
        assert!(document.toggle_exposed(circle, "radius"));
        // Nothing takes the parameter anymore, so it is gone.
        assert!(document.graph().param("radius").is_none());
        assert!(!document.is_exposed(circle, "radius"));
        assert_eq!(document.input_text(circle, "radius").unwrap().0, "0.25");
        // A link is not a value to expose.
        assert!(!document.toggle_exposed(sweep, "spine"));
    }

    /// The second example puts rings onto points along its curve.
    /// The graphs of [`Document::example`], by name.
    const EXAMPLES: [&str; 18] = [
        "apple tree",
        "baluster",
        "bay",
        "blossom",
        "branch",
        "cherry tree",
        "column",
        "fence",
        "instances",
        "leaf",
        "meadow",
        "palace",
        "portico",
        "roof ring",
        "tube",
        "wildflower",
        "window",
        "wing",
    ];

    #[test]
    fn the_examples_run() {
        let mut document = Document::example();
        assert_eq!(document.graphs(), EXAMPLES);
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        // The palace through every graph it uses, down to a window.
        for graph in ["instances", "palace", "wing", "window"] {
            assert!(document.open(graph));
            assert!(
                document.error().is_none(),
                "{graph}: {:?}",
                document.error()
            );
            assert!(
                matches!(document.shown(), PreviewContent::Items(_)),
                "{graph}"
            );
        }
    }

    #[test]
    fn an_object_of_many_parts_is_one_pin() {
        let mut document = Document::example();
        assert!(document.open("meadow"));
        assert!(document.error().is_none(), "{:?}", document.error());
        let tree = document
            .graph()
            .nodes()
            .find(|(_, node)| node.kind == NodeKind::Graph("cherry tree".into()))
            .unwrap()
            .0;
        let outputs = &document.view(tree).unwrap().outputs;
        assert_eq!(outputs.len(), 1, "{outputs:?}");
        assert_eq!(outputs[0].name, "tree");
        // Every part of it is drawn: 7 of the cherries and 9 of the
        // apple trees, next to the ground, the grass, 3 of a flower and the
        // fallen petals.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("{:?}", document.shown());
        };
        assert_eq!(drawn.len(), 7 + 9 + 6);
    }

    #[test]
    fn a_document_survives_its_file() {
        let document = Document::example();
        let mut loaded = document.reopened();
        assert_eq!(loaded.graphs(), EXAMPLES);
        assert!(loaded.open("tube"));
        assert_eq!(loaded.graph(), document.graph());
        // The same graph is the same work, so it shows the very same value.
        assert_eq!(loaded.shown(), document.shown());

        // A node nobody knows is still shown with its links.
        let mut graph = document.graph().clone();
        let [curve, _, _] = nodes(&document);
        let unknown = graph.add("someone_elses.node");
        graph.connect(curve, "segments", unknown, "curve").unwrap();
        let loaded = Document::new(graph);
        let view = loaded.view(unknown).unwrap();
        assert!(!view.known);
        assert_eq!(view.inputs[0].name, "curve");
    }

    #[test]
    fn an_input_to_pick_from_offers_its_choices() {
        use oneiroi_core::node::{NodeDef, PortDecl};
        static PICK: NodeDef = NodeDef {
            id: "test.pick",
            version: 0,
            inputs: &[PortDecl::new::<u32>("mode").choices(&["first", "second", "third"])],
            outputs: &[PortDecl::new::<u32>("mode")],
            cpu: |inputs, outputs| outputs.set(0, &[inputs.choice(0) as u32]),
            gpu: &[],
        };
        let mut document = Document::example();
        document.registry.register(&PICK);
        let node = document.add(NodeKind::Node("test.pick".into()), [0.0, 0.0]);

        let first = vec!["first".to_string(), "second".into(), "third".into()];
        assert_eq!(
            document.input_choice(node, "mode"),
            Some((first.clone(), 0))
        );
        assert!(document.choose(node, "mode", "third"));
        assert_eq!(document.input_choice(node, "mode"), Some((first, 2)));
        assert!(!document.choose(node, "mode", "fourth"));
        // Other inputs have nothing to pick from.
        let [curve, ..] = nodes(&document);
        assert_eq!(document.input_choice(curve, "points"), None);
    }

    #[test]
    fn what_can_not_be_drawn_is_shown_through_a_conversion() {
        use oneiroi_core::node::{GenericNode, GenericPort, NodeDef, PortDecl};
        use oneiroi_nodes::primitive::Circle;
        // Numbers as circles of that radius, only for this test.
        static AS_CIRCLES: GenericNode = GenericNode {
            id: "test.as_circles",
            inputs: &[GenericPort::exact::<f32>("values")],
            outputs: &[GenericPort::exact::<Circle>("circles")],
        };
        static F32_AS_CIRCLES: NodeDef = NodeDef {
            id: "test.as_circles.f32",
            version: 0,
            inputs: &[PortDecl::new::<f32>("values")],
            outputs: &[PortDecl::new::<Circle>("circles")],
            cpu: |inputs, outputs| {
                let circles: Vec<_> = inputs
                    .get::<f32>(0)
                    .iter()
                    .map(|r| Circle::new(*r))
                    .collect();
                outputs.set(0, &circles);
            },
            gpu: &[],
        };
        let mut document = Document::example();
        let value = document.add_node("value.f32", [0.0, 0.0]);
        document.set_display(Some(value));
        assert!(matches!(document.shown(), PreviewContent::Nothing));

        document
            .registry
            .register_variant(&AS_CIRCLES, &F32_AS_CIRCLES);
        document.registry.add_conversion(&AS_CIRCLES);
        document.set_display(Some(value));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the numbers are not drawn as circles");
        };
        let DrawItem { drawable, .. } = drawn[0];
        assert_eq!(drawable.ty, Circle::INFO);
        // A link into a port which takes circles goes through it as well.
        // That makes no copies, so it looks like any link.
        let [_, _, sweep] = nodes(&document);
        assert!(document.accepts(value, "values", sweep, "profile"));
        assert!(!document.realizes(value, "values", sweep, "profile"));
    }

    #[test]
    fn links_say_where_copies_become_shapes() {
        let mut document = Document::example();
        assert!(document.open("meadow"));
        let node = |document: &Document, id: &str, nth: usize| {
            let kind = NodeKind::Node(id.into());
            let mut nodes = document
                .graph()
                .nodes()
                .filter(|(_, node)| node.kind == kind);
            nodes.nth(nth).unwrap().0
        };
        // Grass on the plane takes nothing, petals on the shade of placed disks do.
        let realized: Vec<(NodeId, String)> = document
            .graph()
            .nodes()
            .flat_map(|(id, node)| {
                node.inputs
                    .iter()
                    .map(move |(name, input)| (id, name, input))
            })
            .filter_map(|(id, name, input)| match input {
                Input::Link { node, output, .. } => document
                    .realizes(*node, output, id, name)
                    .then(|| (id, name.clone())),
                _ => None,
            })
            .collect();
        let [(spread, port)] = &realized[..] else {
            panic!("{realized:?}");
        };
        let is_spread = NodeKind::Node("distribute.points".into());
        assert_eq!(document.graph().node(*spread).unwrap().kind, is_spread);
        assert_eq!(port, "shape");

        // Placed shapes on points are only referred to. On points spread over a
        // surface they have to be made first, though either input takes its own.
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let moved = document.add_node("instance.transform", [0.0, 0.0]);
        let placed = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(sphere, "surface", moved, "shape"));
        assert!(document.connect(moved, "instances", placed, "shape"));
        assert!(!document.realizes(moved, "instances", placed, "shape"));
        let points = node(&document, "distribute.points", 0);
        assert!(document.connect(points, "points", placed, "points"));
        assert!(document.realizes(moved, "instances", placed, "shape"));
        assert!(!document.realizes(points, "points", placed, "points"));
    }

    #[test]
    fn errors_are_in_the_words_of_the_sockets() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        // As a file can hold a link which the editor would not make.
        let message = |document: &mut Document, from: (NodeId, &str), to: (NodeId, &str)| {
            let before = document.graph().clone();
            let graph = document.graph_mut();
            graph.connect(from.0, from.1, to.0, to.1).unwrap();
            graph.display = Some(to.0);
            document.refresh();
            let message = document.message().unwrap();
            *document.graph_mut() = before;
            document.refresh();
            message
        };
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let sphere = (sphere, "surface");
        assert_eq!(
            message(&mut document, sphere, (sweep, "profile")),
            "Profile of Sweep takes a curve, and this is a surface"
        );
        let radii = document.add_node("value.f32", [0.0, 0.0]);
        assert!(document.set_input(radii, "values", "1, 2"));
        assert_eq!(
            message(&mut document, (radii, "values"), (circle, "radius")),
            "Radius of Circle takes only one, and this is a list"
        );
        assert_eq!(
            message(&mut document, sphere, (curve, "points")),
            "Control points of NURBS Curve takes points, and this is a surface"
        );
        // Of the same kind, but only a material knows it.
        let noise = document.add_node("value.noise", [0.0, 0.0]);
        let at = document.add_node("material.position", [0.0, 0.0]);
        assert!(document.connect(at, "position", noise, "vectors"));
        let said = message(&mut document, (noise, "values"), (circle, "radius"));
        assert_eq!(said, "Radius of Circle does not take numbers per pixel");
    }

    #[test]
    fn what_a_graph_shows_is_named_after_the_socket() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        document.toggle_output(curve, "segments");
        document.toggle_output(sweep, "surface");
        let names = |document: &Document| -> Vec<String> {
            let outputs = document.graph().outputs().iter();
            outputs.map(|output| output.name.clone()).collect()
        };
        // It showed its surface before, which is taken away again.
        assert_eq!(names(&document), ["curve"]);
        // An input is named so as well. A name which says the same stays as code
        // knows it.
        document.disconnect(curve, "segments", sweep, "spine");
        assert!(document.toggle_exposed(sweep, "spine"));
        assert!(document.toggle_exposed(circle, "radius"));
        assert!(document.toggle_exposed(curve, "points"));
        let params: Vec<_> = document.graph().params().iter().map(|p| &p.name).collect();
        assert_eq!(params, ["spine", "radius", "control points"]);
    }

    #[test]
    fn a_rectangle_is_shown_as_its_curve() {
        let mut document = Document::example();
        let rectangle = document.add_node("curve.rectangle", [0.0, 0.0]);
        document.set_display(Some(rectangle));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the rectangle is not drawn");
        };
        let DrawItem { drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "cubic_nurbs_segment");
        assert!(document.error().is_none());
    }

    /// Spheres on points spread over a plane are drawn as copies a view
    /// makes for itself, of the plane it says how to evaluate, and framed
    /// around the plane.
    #[test]
    fn copies_on_spread_points_are_drawn_where_they_are_seen() {
        let mut document = Document::example();
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        assert!(document.set_input(plane, "width", "8"));
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let placed = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", placed, "points"));
        assert!(document.connect(sphere, "surface", placed, "shape"));
        document.set_display(Some(placed));
        assert!(document.error().is_none(), "{:?}", document.error());
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the copies are not drawn");
        };
        let DrawItem {
            drawable,
            shape,
            source,
            ..
        } = drawn[0];
        let types = drawable.scatter.expect("drawn as copies on points");
        assert_eq!(types.source.name, "plane");
        assert_eq!(types.copies.name, "instances<sphere>");
        assert_eq!(source.map(|source| source.ty.name), Some("plane"));
        assert!(shape.is_some());

        let (center, radius) = document.session.lock().unwrap().bounds().unwrap();
        // Around the plane, 8 wide and 1 deep, and the spheres of radius 1
        // on it, loosely: a box around the spheres around each.
        assert!(center.length() < 1e-3, "{center}");
        assert!((4.03 + 1.0..12.0).contains(&radius), "{radius}");
    }

    #[test]
    fn the_new_ports_make_parameters_and_outputs() {
        let mut document = Document::example();
        let [_, circle, sweep] = nodes(&document);
        let output = document.graph().output_node().unwrap();
        let input = document.add(NodeKind::Input, [0.0, 0.0]);
        assert!(
            document
                .view(input)
                .unwrap()
                .outputs
                .iter()
                .any(|port| port.name == NEW_PORT)
        );

        // The circle becomes a second output, next to the surface: the output
        // node shows both, each drawn as it is.
        assert!(document.connect(circle, "circle", output, NEW_PORT));
        let names: Vec<_> = document
            .graph()
            .outputs()
            .iter()
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(names, ["surface", "circle"]);
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the outputs are not drawn");
        };
        let types: Vec<_> = drawn.iter().map(|drawn| drawn.drawable.ty.name).collect();
        assert_eq!(types, ["tube_patch", "circle"]);
        assert_eq!(document.message(), None);
        // Named after the output, with a number when that is taken.
        assert!(document.connect(sweep, "surface", output, NEW_PORT));
        assert_eq!(document.graph().outputs()[2].name, "surface 2");

        // The radius becomes a parameter of its type, which starts at the
        // radius the circle had.
        assert!(document.connect(input, NEW_PORT, circle, "radius"));
        let param = document.graph().param("radius").unwrap();
        assert_eq!(
            (param.ty.as_deref(), param.cardinality),
            (Some("f32"), Some(Cardinality::One))
        );
        assert_eq!(document.param_text("radius").as_deref(), Some("0.25"));
        assert!(document.is_exposed(circle, "radius"));
        assert!(document.set_param("radius", "0.5"));
        assert!(!document.set_param("radius", "nope"));

        assert!(document.rename_param("radius", "size"));
        assert!(!document.rename_param("size", " "));
        assert_eq!(document.graph().exposed_as(circle, "radius"), Some("size"));
        assert!(document.rename_output("surface 2", "again"));
        document.move_output("again", -1);
        let names: Vec<_> = document
            .graph()
            .outputs()
            .iter()
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(names, ["surface", "again", "circle"]);
        document.remove_output("again");
        document.remove_param("size");
        assert!(!document.is_exposed(circle, "radius"));
        // Taking an output back is cutting its link.
        document.disconnect(circle, "circle", output, "circle");
        assert_eq!(document.graph().outputs().len(), 1);
    }

    #[test]
    fn a_new_graph_has_an_input_and_an_output() {
        let mut document = Document::example();
        document.new_graph();
        assert!(
            document.graph().input_node().is_some() && document.graph().output_node().is_some()
        );
        assert_eq!(document.displayed(), document.graph().output_node());
        assert_eq!(document.shown(), PreviewContent::Nothing);
    }

    #[test]
    fn the_fence_is_shown_as_a_whole() {
        let mut document = Document::example();
        assert!(document.open("fence"));
        assert!(document.error().is_none(), "{:?}", document.error());
        // Its output node shows every part of it at once, each made once and
        // put where it goes: the rails, the posts and their caps, and the
        // pickets.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the fence is not drawn");
        };
        assert_eq!(drawn.len(), 8);
        assert_eq!(
            drawn.iter().filter(|drawn| drawn.shape.is_some()).count(),
            8
        );
        assert!(document.set_param("length", "6"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
    }

    #[test]
    fn types_are_typed_in_by_their_components() {
        use oneiroi_nodes::curve::{ControlPoint, EvaluatedFrame, nurbs::CurveSegment};

        let labels = |ty: &TypeInfo| {
            components(ty).map(|all| all.into_iter().map(|c| c.label).collect::<Vec<_>>())
        };
        assert_eq!(labels(&f32::INFO), Some(vec![String::new()]));
        assert_eq!(
            labels(&Vec3::INFO),
            Some(vec!["x".into(), "y".into(), "z".into()])
        );
        assert_eq!(components(&u32::INFO).unwrap()[0].scalar, Scalar::U32);
        // The position is the only vector, so its numbers are its axes.
        assert_eq!(
            labels(&ControlPoint::INFO),
            Some(vec!["x".into(), "y".into(), "z".into(), "weight".into()])
        );
        // Curves and frames are linked, never typed in.
        assert_eq!(labels(&CurveSegment::INFO), None);
        assert_eq!(labels(&EvaluatedFrame::INFO), None);
    }

    #[test]
    fn inputs_are_typed_in_number_by_number() {
        let (mut document, [curve, circle, sweep, mesh]) = meshed();
        let points = Target::Input(curve, "points".into());
        let fields = document.fields(&points).unwrap();
        assert_eq!(
            (fields.components.len(), fields.cardinality),
            (4, Cardinality::Many)
        );
        let count = fields.elements.len();
        assert!(count >= 4);

        // One number of one point.
        assert!(document.set_component(&points, 1, 2, "0.75"));
        assert_eq!(document.fields(&points).unwrap().elements[1][2], "0.75");
        let generation = document.session().lock().unwrap().scene().generation;
        assert!(!document.set_component(&points, 1, 2, "0.7x"));
        assert!(!document.set_component(&points, 1, 2, "inf"));
        assert!(!document.set_component(&points, count, 0, "1"));
        // The same number again changes nothing.
        assert!(document.set_component(&points, 1, 2, "0.750"));
        assert_eq!(
            document.session().lock().unwrap().scene().generation,
            generation
        );

        // Another point copies the last one, and points can be taken out.
        assert!(document.add_element(&points));
        let elements = document.fields(&points).unwrap().elements;
        assert_eq!(
            (elements.len(), &elements[count]),
            (count + 1, &elements[count - 1])
        );
        assert!(document.remove_element(&points, 1));
        assert!(!document.remove_element(&points, count));
        assert_eq!(document.fields(&points).unwrap().elements.len(), count);

        // A single number has no elements to add or take out.
        let tolerance = Target::Input(mesh, "tolerance".into());
        assert_eq!(
            document.fields(&tolerance).unwrap().cardinality,
            Cardinality::One
        );
        assert!(!document.add_element(&tolerance) && !document.remove_element(&tolerance, 0));
        assert!(document.set_component(&tolerance, 0, 0, "0.05"));
        assert_eq!(document.input_text(mesh, "tolerance").unwrap().0, "0.05");

        // A link is no number, and a choice is picked instead.
        assert!(
            document
                .fields(&Target::Input(sweep, "spine".into()))
                .is_none()
        );
        assert!(
            document
                .fields(&Target::Input(sweep, "ends".into()))
                .is_none()
        );

        // What a parameter starts at is typed in the same way.
        assert!(document.toggle_exposed(circle, "radius"));
        let radius = Target::Param("radius".into());
        assert_eq!(document.fields(&radius).unwrap().elements, [["0.25"]]);
        assert!(document.set_component(&radius, 0, 0, "0.5"));
        assert_eq!(document.param_text("radius").as_deref(), Some("0.5"));
    }

    #[test]
    fn a_curve_is_drawn_right_at_an_input() {
        let (mut document, [_, _, sweep, _]) = meshed();
        // Nothing scales the sweep of the example yet, so a curve can be
        // drawn there, flat at 1 to start with.
        assert!(document.curve_drawing(sweep, "scale").is_none());
        assert!(document.can_draw_curve(sweep, "scale"));
        assert!(!document.can_draw_curve(sweep, "spine"));
        let before = document.session().lock().unwrap().scene().generation;
        assert!(document.draw_curve(sweep, "scale"));
        let drawing = document.curve_drawing(sweep, "scale").unwrap();
        assert_eq!(
            (drawing.points.len(), drawing.interpolation, drawing.inline),
            (2, 0, true)
        );
        assert!(!document.can_draw_curve(sweep, "scale"));
        assert_eq!(
            document.input_text(sweep, "scale").unwrap(),
            ("Curve 2D, drawn here".into(), false)
        );

        // Down to a point: the surface changes.
        let points = [
            Vec2::new(0.0, 1.0),
            Vec2::new(0.5, 0.8),
            Vec2::new(1.0, 0.0),
        ];
        assert!(document.set_curve(sweep, "scale", &points, 1));
        assert_ne!(
            document.session().lock().unwrap().scene().generation,
            before
        );
        assert!(document.error().is_none(), "{:?}", document.error());
        let drawing = document.curve_drawing(sweep, "scale").unwrap();
        assert_eq!(
            (drawing.points, drawing.interpolation),
            (points.to_vec(), 1)
        );
        // As straight lines, the curve is drawn through its points.
        let line = document.curve_drawing(sweep, "scale").unwrap().line();
        assert!(
            points
                .iter()
                .all(|point| line.iter().any(|drawn| drawn.distance(*point) < 1e-4))
        );

        // Put back, there is nothing drawn there anymore.
        document.reset(sweep, "scale");
        assert!(document.curve_drawing(sweep, "scale").is_none());
    }

    #[test]
    fn a_curve_2d_node_is_drawn_too() {
        let mut document = Document::example();
        let curve = document.add_node("curve.curve_2d", [0.0, 0.0]);
        // At its default: flat at 1.
        let drawing = document.curve_drawing(curve, "points").unwrap();
        assert_eq!(
            (drawing.points, drawing.inline),
            (vec![Vec2::new(0.0, 1.0), Vec2::ONE], false)
        );
        assert!(document.curve_drawing(curve, "interpolation").is_none());
        assert!(document.set_curve(curve, "points", &[Vec2::ZERO, Vec2::new(1.0, 2.0)], 2));
        assert_eq!(document.input_choice(curve, "interpolation").unwrap().1, 2);
        assert_eq!(
            document.curve_drawing(curve, "points").unwrap().points[1],
            Vec2::new(1.0, 2.0)
        );
    }

    #[test]
    fn a_gizmo_drags_what_a_node_is_made_of() {
        let (mut document, [curve, circle, sweep, _]) = meshed();
        // The control points of the curve, joined as its control polygon.
        let gizmo = document.gizmo(curve).unwrap();
        let count = document
            .fields(&Target::Input(curve, "points".into()))
            .unwrap()
            .elements
            .len();
        assert_eq!(gizmo.handles.len(), count);
        assert_eq!(gizmo.guides.len(), 1);

        let before = document.session().lock().unwrap().scene().generation;
        let handle = gizmo.handles[2].clone();
        assert!(document.drag_gizmo(curve, &handle, [1.0, 2.0, 3.0]));
        assert_ne!(
            document.session().lock().unwrap().scene().generation,
            before
        );
        assert_eq!(
            document.gizmo(curve).unwrap().handles[2].at,
            [1.0, 2.0, 3.0]
        );
        let point = &document
            .fields(&Target::Input(curve, "points".into()))
            .unwrap()
            .elements[2];
        assert_eq!(point[..3], ["1", "2", "3"]);
        // Dragged to where it is, nothing changes.
        let handle = document.gizmo(curve).unwrap().handles[2].clone();
        assert!(!document.drag_gizmo(curve, &handle, [1.0, 2.0, 3.0]));

        // A circle's radius, and a sweep has no gizmo.
        let radius = document.gizmo(circle).unwrap().handles[0].clone();
        assert!(document.drag_gizmo(circle, &radius, [0.5, 0.0, 0.0]));
        assert_eq!(document.input_text(circle, "radius").unwrap().0, "0.5");
        assert!(document.gizmo(sweep).is_none());

        // A linked input is not the gizmo's to show.
        let points = document.add_node("value.vec3", [0.0, 0.0]);
        let line = document.add_node("curve.polyline", [0.0, 0.0]);
        assert!(document.connect(points, "values", line, "points"));
        assert!(document.gizmo(line).unwrap().handles.is_empty());
        assert_eq!(document.gizmo(points).unwrap().handles.len(), 1);
    }

    /// What is kept from edit to edit has to be what a document which was
    /// just opened makes of the same graphs.
    fn assert_like_new(document: &Document, edit: &str) {
        let mut new = document.reopened();
        assert!(new.open(document.current()));
        for (id, _) in document.graph().nodes() {
            assert_eq!(document.view(id), new.view(id), "{edit}: node {id:?}");
        }
        let entries = |document: &Document| -> Vec<String> {
            document.palette().iter().map(|e| e.to_string()).collect()
        };
        assert_eq!(entries(document), entries(&new), "{edit}");
        // By their content keys, so also what is inside them.
        assert!(document.shown() == new.shown(), "{edit}");
        assert_eq!(document.error(), new.error(), "{edit}");
    }

    #[test]
    fn what_is_kept_between_edits_is_what_a_new_document_makes() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        assert_like_new(&document, "nothing");

        let handle = document.gizmo(curve).unwrap().handles[2].clone();
        assert!(document.drag_gizmo(curve, &handle, [1.0, 2.0, 3.0]));
        assert!(document.views.get().is_some(), "a drag keeps the views");
        assert_like_new(&document, "a gizmo");
        document.move_nodes(&[curve], [5.0, 5.0]);
        assert!(document.views.get().is_some(), "a move keeps the views");
        assert!(document.set_input(circle, "radius", "0.4"));
        assert_like_new(&document, "a value");

        // A join is named after what is linked to it.
        let join = document.add(NodeKind::Join, [0.0, 0.0]);
        assert!(document.connect(circle, "circle", join, NEW_PORT));
        assert_like_new(&document, "a link");
        let note = Note {
            label: Some("Around".into()),
            doc: None,
        };
        document.set_note(sweep, Side::Input, "profile", note);
        assert_like_new(&document, "a note");

        // A parameter is like the input it is linked to, until a value
        // takes the place of the link.
        assert!(document.toggle_exposed(circle, "radius"));
        assert_like_new(&document, "a parameter");
        assert!(document.set_param("radius", "0.6"));
        assert!(
            document.carried.get().is_some(),
            "another number keeps what the outputs carry"
        );
        assert_like_new(&document, "another number for a parameter");
        let radius = document.graph_for_value(circle, "radius");
        assert!(radius.set(circle, "radius", 0.3f32).is_ok());
        document.refresh();
        assert_like_new(&document, "a value in place of a link");
        document.remove_nodes(&[join]);
        assert_like_new(&document, "a node less");
    }

    /// Whatever is edited, taking it back gives the same graphs, views and
    /// preview as before, and making it again the same as after.
    #[test]
    fn every_edit_is_taken_back_and_made_again() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let handle = document.gizmo(curve).unwrap().handles[2].clone();
        type Change<'a> = &'a dyn Fn(&mut Document);
        let edits: [(&str, Change); 12] = [
            ("add", &|d| _ = d.add_node("curve.circle", [1.0, 2.0])),
            ("move", &|d| d.move_nodes(&[circle, sweep], [5.0, 5.0])),
            ("value", &|d| assert!(d.set_input(circle, "radius", "0.4"))),
            ("gizmo", &|d| {
                assert!(d.drag_gizmo(curve, &handle, [1.0, 2.0, 3.0]));
            }),
            ("expose", &|d| assert!(d.toggle_exposed(circle, "radius"))),
            ("parameter", &|d| assert!(d.set_param("radius", "0.6"))),
            ("cut", &|d| d.disconnect(circle, "circle", sweep, "profile")),
            ("link", &|d| {
                assert!(d.connect(circle, "circle", sweep, "profile"));
            }),
            ("show", &|d| d.set_display(Some(circle))),
            ("note", &|d| {
                let label = Some("Around".into());
                let note = Note { label, doc: None };
                d.set_note(sweep, Side::Input, "profile", note);
            }),
            ("delete", &|d| d.remove_nodes(&[curve, circle])),
            ("new graph", &|d| _ = d.new_graph()),
        ];
        let state = |d: &Document| (d.to_json(), d.current().to_string());
        let mut states = vec![state(&document)];
        for (name, edit) in &edits {
            document.begin(None);
            edit(&mut document);
            document.end();
            assert_ne!(states.last(), Some(&state(&document)), "{name}");
            states.push(state(&document));
        }
        for (index, (name, _)) in edits.iter().enumerate().rev() {
            assert!(document.undo(), "{name}");
            assert_eq!(state(&document), states[index], "{name}");
            assert_like_new(&document, name);
        }
        assert!(!document.undo());
        for (index, (name, _)) in edits.iter().enumerate() {
            assert!(document.redo(), "{name}");
            assert_eq!(state(&document), states[index + 1], "{name}");
            assert_like_new(&document, name);
        }
        assert!(!document.redo());
    }

    /// The graph view unlinks when a link is picked up, and links when it is
    /// dropped on another pin.
    #[test]
    fn a_link_moved_to_another_pin_is_one_step() {
        let mut document = Document::example();
        let [_, circle, sweep] = nodes(&document);
        let before = document.to_json();
        document.begin(Some(Edit::Links));
        document.disconnect(circle, "circle", sweep, "profile");
        document.end();
        document.begin(Some(Edit::Links));
        assert!(document.connect(circle, "circle", sweep, "spine"));
        document.end();
        assert!(document.undo());
        assert_eq!(document.to_json(), before);
        assert!(!document.can_undo());
    }

    /// A graph used by the open one is another one after its edit was taken
    /// back while the open one was on the screen.
    #[test]
    fn taking_an_edit_back_reaches_the_graphs_which_use_it() {
        let mut document = Document::example();
        let user = document.new_graph();
        assert!(document.open("tube"));
        let circle = nodes(&document)[1];
        assert!(document.open(&user));
        let used = document.add(NodeKind::Graph("tube".into()), [0.0, 0.0]);
        document.set_display(Some(used));
        assert_like_new(&document, "used");
        let before = document.shown();

        assert!(document.open("tube"));
        document.begin(None);
        assert!(document.set_input(circle, "radius", "0.4"));
        document.end();
        assert!(document.open(&user));
        assert!(document.shown() != before);

        assert!(document.undo());
        assert_eq!(document.current(), "tube", "where it was made");
        assert!(document.open(&user));
        assert!(document.shown() == before);
    }

    #[test]
    fn graphs_used_as_nodes_are_lowered_again_when_they_changed() {
        let mut document = Document::example();
        assert!(document.open("palace"));
        assert_like_new(&document, "opened");
        let (user, used) = document
            .graph()
            .nodes()
            .find_map(|(id, node)| match &node.kind {
                NodeKind::Graph(name) => Some((id, name.clone())),
                _ => None,
            })
            .unwrap();

        // An edit of the graph which uses them lowers none of them again.
        let before = document.programs.clone();
        let input = document
            .view(user)
            .unwrap()
            .inputs
            .iter()
            .find(|port| document.input_text(user, &port.name).is_some_and(|t| t.1))
            .map(|port| port.name.clone())
            .unwrap();
        let shown = document.shown();
        assert!(document.set_input(user, &input, "1.75"));
        assert_eq!(document.programs, before);
        assert!(document.shown() != shown);
        assert_like_new(&document, "a value of a graph");

        // One inside a graph it uses does, seen once it is open again.
        let shown = document.shown();
        assert!(document.open(&used));
        let param = document.graph().params()[0].name.clone();
        assert!(document.rename_param(&param, "renamed"));
        assert_like_new(&document, "inside");
        assert!(document.open("palace"));
        assert_ne!(document.programs, before);
        assert!(document.shown() != shown);
        assert_like_new(&document, "opened again");

        // Another graph as a node is lowered as it is added.
        document.add(NodeKind::Graph("tube".into()), [0.0, 0.0]);
        assert!(document.programs.contains_key("tube"));
        assert_like_new(&document, "a graph more");
    }

    #[test]
    fn values_are_read_and_written_as_text() {
        assert_eq!(
            parse_value("1, 2.5  3", Scalar::F32),
            Some(Value::F32(vec![1.0, 2.5, 3.0]))
        );
        assert_eq!(
            parse_value("4,5", Scalar::U32),
            Some(Value::U32(vec![4, 5]))
        );
        assert_eq!(parse_value("-1", Scalar::U32), None);
        assert_eq!(parse_value("", Scalar::F32), Some(Value::F32(vec![])));
        assert_eq!(format_value(&Value::F32(vec![0.5, 2.0])), "0.5, 2");
    }

    #[test]
    fn a_join_grows_a_pin_for_every_part_of_any_type() {
        let mut document = Document::example();
        let [curve, circle, _] = nodes(&document);
        let join = document.add(NodeKind::Join, [0.0, 0.0]);
        let names = |document: &Document| -> Vec<String> {
            let view = document.view(join).unwrap();
            view.inputs.iter().map(|port| port.name.clone()).collect()
        };
        assert_eq!(names(&document), [NEW_PORT]);

        assert!(document.connect(curve, "segments", join, NEW_PORT));
        assert!(document.connect(curve, "segments", join, NEW_PORT));
        assert_eq!(names(&document), ["1", "2", NEW_PORT]);
        // The output is what the parts are: curves, a list of them.
        let view = document.view(join).unwrap();
        assert_eq!(document.kinds(&view.outputs[0]), [Kind::Curve]);
        assert_eq!(view.outputs[0].cardinality, Cardinality::Grouped);
        assert!(
            view.inputs[0].label.contains("NURBS Curve"),
            "{}",
            view.inputs[0].label
        );

        // Anything can be joined: curves and a circle are drawn as both, and
        // the output carries both.
        assert!(document.connect(circle, "circle", join, NEW_PORT));
        document.set_display(Some(join));
        assert!(document.error().is_none(), "{:?}", document.error());
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("curves and circles can be drawn");
        };
        assert_eq!(drawn.len(), 2);
        assert_eq!(document.view(join).unwrap().outputs[0].ty, PinType::Unknown);

        // Moved to the front and taken out again, the others close up.
        document.move_input(join, "3", -2);
        assert!(matches!(
            document.graph().input_of(join, "1"),
            Some(Input::Link { node, .. }) if *node == circle
        ));
        document.reset(join, "1");
        assert_eq!(names(&document), ["1", "2", NEW_PORT]);
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("curves can be drawn");
        };
        assert_eq!(drawn.len(), 1);
    }
}
