//! The engine which runs the graph of a document, and what the preview shows of it.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::Duration,
};

use glam::{Mat3, Vec3};
use oneiroi_core::{
    engine::{Engine, Instance, Metrics, Overflow},
    node::{Drawable, NodeRegistry},
    program::{Program, ProgramId, ProgramSet},
    store::{ContentKey, MOST_BOUND_WORDS},
    tasks::RayonPool,
    types::{Bounds, DataType, ReferenceRow, ReferenceTable, ReferenceTotal, TypeInfo},
};
use oneiroi_document::Host;
use oneiroi_graph::EnvironmentImage;
use oneiroi_render::orbit::OrbitCamera;
use oneiroi_shaders::SCATTER_REFERENCE_WORDS;
use oneiroi_wgpu::{
    DeferredExecutor, DrawItem, DrawItems, ItemMaterial, LevelStats, PassTime, ShapeSummary,
};

use crate::environment::Light;
use crate::files::whole_path;
use crate::monitor::FrameTimes;

/// How many 32-bit words of results the preview keeps around.
const BUDGET_WORDS: u64 = 1 << 26;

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
    /// all of the values of one are there.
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
    pub(crate) fn keys(&self) -> impl Iterator<Item = ContentKey> {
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
        let values = self.materials.iter().flatten();
        drawn
            .iter()
            .map(|drawn| drawn.key)
            .chain(shapes.flat_map(|(elements, groups)| [elements, groups]))
            .chain(drawn.iter().filter_map(|drawn| drawn.total))
            .chain(mesh.into_iter().flatten().flatten())
            .chain(values.flat_map(|material| material.values.iter().copied()))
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
    /// Whether a material waits for its bake, which is drawn the first
    /// frame after its shader is made: drawn again until then.
    pub baking: bool,
    /// How many times coarser than what can be seen the preview draws to hold its
    /// budget, and whether it is drawn again as fine as can be seen once nothing
    /// moves.
    pub strain: f32,
    pub refining: bool,
    /// How often the graph ran.
    pub runs: u64,
    /// The graphs which ran for fewer elements than they were given.
    overflows: Vec<Overflow>,
    /// The shapes of the instances which are shown.
    summaries: Vec<Arc<ShapeSummary>>,
    /// Where what is shown is.
    bounds: SceneBounds,
    /// The camera the preview drew with last, which gizmos are drawn with.
    pub camera: Option<OrbitCamera>,
    /// How long the last frames took, for the performance monitor.
    pub times: FrameTimes,
    /// Why images of materials could not be loaded, by their path. Stays when no
    /// material shown reads the image.
    pub image_errors: Vec<(Arc<str>, String)>,
    /// Where the relative paths of images start: where the graph is saved.
    pub folder: PathBuf,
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
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// See [`Session::strain`].
    pub strain: f32,
}

/// Center and radius.
pub(crate) type Sphere = (Vec3, f32);

/// Where what is shown is. Most values are in a box which their node said, see
/// [`Engine::bounds`]. The others have to be read to find out, with every row of
/// their instances.
#[derive(Default)]
struct SceneBounds {
    /// Around all of it, for the generation of the session it was found for.
    scene: Option<(u64, Option<Sphere>)>,
    /// The scene whose values are on their way from the GPU, one at a time
    /// like [`Session::awaited`].
    awaited: Option<Arc<Scene>>,
    /// Around each value which had to be read.
    values: HashMap<BoundsKey, Bounds>,
}

/// The keys of a value and of the shape its references refer to.
type BoundsKey = (ContentKey, Option<(ContentKey, ContentKey)>);

/// A sphere around the box around `spheres`.
fn around(spheres: impl Iterator<Item = Sphere>) -> Option<Sphere> {
    let found = Box3::around(spheres)?;
    Some((found.center(), found.half().length()))
}

/// A sphere around the groups within `spheres` where `references` put them.
fn references_around(references: ReferenceTable, spheres: &[[f32; 4]]) -> Option<Sphere> {
    let block: Vec<Sphere> = (references.rows.iter())
        .filter_map(|row| {
            let [x, y, z, radius] = *spheres.get(row.group as usize)?;
            (radius >= 0.0).then(|| put(row, (Vec3::new(x, y, z), radius)))
        })
        .collect();
    if references.places.is_empty() {
        return around(block.into_iter());
    }
    // As close as around every single reference, without looking at every one.
    let within = Box3::around(block.iter().copied())?;
    let blocks = |known: &mut Box3, place: &ReferenceRow| {
        (block.iter()).for_each(|sphere| known.add(put(place, *sphere)));
    };
    let mut known = Box3::EMPTY;
    if references.outer.is_empty() {
        reach(references.places, within, &mut known, blocks);
    } else {
        let mut all_places = Box3::EMPTY;
        (references.places.iter()).for_each(|place| all_places.join(within.placed(place)));
        reach(references.outer, all_places, &mut known, |known, outer| {
            let places: Vec<ReferenceRow> = (references.places.iter())
                .map(|place| outer.put(place))
                .collect();
            reach(&places, within, known, blocks);
        });
    }
    Some((known.center(), known.half().length()))
}

/// Adds what `rows` put somewhere to `known`, all of which is `within` a box before.
///
/// `add` looks at one of them closely, which may take long, so that is only done where the
/// box alone reaches further than what is known: many houses on a plane all reach as high,
/// but one says so for all.
fn reach(
    rows: &[ReferenceRow],
    within: Box3,
    known: &mut Box3,
    mut add: impl FnMut(&mut Box3, &ReferenceRow),
) {
    // Those which reach furthest come first, or a row of them would be looked at one after
    // the other, each a little further out.
    let mut furthest = [(f32::MIN, None); 6];
    for (index, row) in rows.iter().enumerate() {
        let Box3(min, max) = within.placed(row);
        for (side, reach) in [-min, max].iter().flat_map(Vec3::to_array).enumerate() {
            if reach > furthest[side].0 {
                furthest[side] = (reach, Some(index));
            }
        }
    }
    let furthest = furthest
        .iter()
        .filter_map(|(_, index)| Some(&rows[(*index)?]));
    for row in furthest.chain(rows) {
        let placed = within.placed(row);
        // What only is further out by rounding is not worth a look either.
        let rounded = Vec3::splat(placed.half().length() * 1e-5);
        if !known.has(Box3(placed.0 + rounded, placed.1 - rounded)) {
            add(known, row);
        }
    }
}

/// The least and the greatest corner of a box.
#[derive(Clone, Copy)]
struct Box3(Vec3, Vec3);

impl Box3 {
    const EMPTY: Self = Self(Vec3::MAX, Vec3::MIN);

    /// Around `spheres`, if there are any.
    fn around(spheres: impl Iterator<Item = Sphere>) -> Option<Self> {
        let mut found = Self::EMPTY;
        spheres.for_each(|sphere| found.add(sphere));
        (found.0.x <= found.1.x).then_some(found)
    }

    fn center(self) -> Vec3 {
        (self.0 + self.1) * 0.5
    }

    fn half(self) -> Vec3 {
        (self.1 - self.0) * 0.5
    }

    fn has(self, other: Self) -> bool {
        self.0.cmple(other.0).all() && self.1.cmpge(other.1).all()
    }

    fn join(&mut self, other: Self) {
        self.0 = self.0.min(other.0);
        self.1 = self.1.max(other.1);
    }

    fn add(&mut self, (center, radius): Sphere) {
        self.join(Self(center - radius, center + radius));
    }

    /// Around the box where `row` puts it.
    fn placed(self, row: &ReferenceRow) -> Self {
        let center = row.transform.point(self.center());
        let [x, y, z] = Mat3::from_quat(row.transform.rotation()).to_cols_array_2d();
        let half = self.half();
        let half = Vec3::from(x).abs() * half.x
            + Vec3::from(y).abs() * half.y
            + Vec3::from(z).abs() * half.z;
        let half = half * row.transform.scale.abs();
        Self(center - half, center + half)
    }
}

/// Where `row` puts what is in a sphere.
fn put(row: &ReferenceRow, (center, radius): Sphere) -> Sphere {
    (
        row.transform.point(center),
        radius * row.transform.scale.abs(),
    )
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
    pub(crate) fn new() -> Self {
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
            strain: 1.0,
            refining: false,
            runs: 0,
            measures_gpu: false,
            drawn_with: None,
            triangles: None,
            turned_away: None,
            baking: false,
            overflows: Vec::new(),
            summaries: Vec::new(),
            bounds: SceneBounds::default(),
            camera: None,
            times: FrameTimes::default(),
            image_errors: Vec::new(),
            folder: PathBuf::new(),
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
            strain: self.strain,
            triangles: self.triangles.zip(self.turned_away),
        }
    }

    /// Material `index` of `scene`, see [`DrawItem::material`], and where each
    /// of its values is on the GPU: `None` until all are.
    pub fn material<'a>(
        &'a self,
        scene: &'a Scene,
        index: u32,
    ) -> Option<(
        &'a ItemMaterial,
        impl Iterator<Item = (&'a iced::wgpu::Buffer, oneiroi_core::store::Location)>,
    )> {
        let material = scene.materials.get(index as usize)?.as_ref()?;
        let gpu = self.engine.executor().gpu()?;
        let place = move |&key: &ContentKey| {
            let location = self.engine.store().get(key)?;
            Some((gpu.page(location.page)?, location))
        };
        let placed = material.values.iter().all(|key| place(key).is_some());
        placed.then(|| (material, material.values.iter().filter_map(place)))
    }

    /// Whether the graph names the file at `path` by `stored`.
    pub(crate) fn is_file(&self, path: &str, stored: &str) -> bool {
        *path == *whole_path(&self.folder, stored)
    }

    /// What the materials shown and their light are missing, if anything.
    pub(crate) fn complaint(&self) -> Option<String> {
        let read = |path: &Arc<str>| {
            let mut materials = self.scene.materials.iter().flatten();
            materials.any(|material| {
                let mut images = material.textures.iter();
                images.any(|image| self.is_file(path, &image.path))
            })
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

    pub(crate) fn show(&mut self, shown: PreviewContent, materials: Vec<Option<ItemMaterial>>) {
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
            // Shapes references stand for are summed up on the CPU, and meshes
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
        self.runs += 1;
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
            let summary = summary.with_quad(drawable, &words);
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
    fn references_bounds(
        &mut self,
        rows: ContentKey,
        total: Option<ContentKey>,
        drawable: &Drawable,
        elements: ContentKey,
        groups: ContentKey,
    ) -> Option<Sphere> {
        let spheres = self
            .shape_summary(drawable, elements, groups)?
            .spheres
            .clone();
        let total = ReferenceTotal::of_words(self.engine.fetch_key::<u32>(total?)?);
        let table = ReferenceTable::new(self.engine.fetch_key::<ReferenceRow>(rows)?, total);
        references_around(table, &spheres)
    }

    /// A sphere around references on points: around the shape the points are
    /// spread over, as far out as the largest reference reaches.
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
        // references: the largest scale they have, first of all.
        let stride = drawable.ty.words as usize;
        let source_words = source.ty.words as usize;
        let at = stride - SCATTER_REFERENCE_WORDS as usize;
        let mut sources = Vec::with_capacity(words.len() / stride * source_words);
        let mut scale = 0.0f32;
        for element in words.chunks_exact(stride) {
            sources.extend_from_slice(&element[..source_words]);
            scale = scale.max(f32::from_bits(element[at]).abs());
        }
        let (center, radius) = (source.bounds)(&sources)?;
        Some((center, radius + reach * scale))
    }

    /// The box of a value which is drawn, if it is known without reading it.
    fn known_bounds(&self, drawn: &DrawItem) -> Option<Bounds> {
        let read = self.bounds.values.get(&(drawn.key, drawn.shape));
        read.copied().or_else(|| self.engine.bounds(drawn.key))
    }

    /// A box around a value which is drawn. One which has to be read is read once for
    /// as long as it is shown.
    fn drawn_bounds(&mut self, drawn: &DrawItem) -> Option<Bounds> {
        if let Some(known) = self.known_bounds(drawn) {
            return Some(known);
        }
        let drawable = &drawn.drawable;
        let sphere = match (drawn.shape, drawn.source) {
            (None, _) => (drawable.bounds)(self.engine.fetch_key::<u32>(drawn.key)?),
            (Some((elements, groups)), Some(source)) => {
                self.scattered_bounds(drawn.key, drawable, &source, elements, groups)
            }
            (Some((elements, groups)), None) => {
                self.references_bounds(drawn.key, drawn.total, drawable, elements, groups)
            }
        };
        let bounds = sphere.map_or(Bounds::EMPTY, |(center, radius)| Bounds {
            min: center - radius,
            max: center + radius,
        });
        self.bounds.values.insert((drawn.key, drawn.shape), bounds);
        Some(bounds)
    }

    /// Center and radius of a sphere around what is shown, `None` around
    /// nothing. Never waits for the GPU: also `None` while values which had to be
    /// read are on their way, see [`Session::last_bounds`] for then.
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
                    .filter(|drawn| self.known_bounds(drawn).is_none())
                    .flat_map(|drawn| {
                        let shape = drawn.shape.map(|(elements, groups)| [elements, groups]);
                        [drawn.key].into_iter().chain(shape.into_iter().flatten())
                    })
                    .collect(),
                PreviewContent::Mesh { positions, .. } => match self.engine.bounds(*positions) {
                    Some(_) => Vec::new(),
                    None => vec![*positions],
                },
            };
            if !self.arrived(&keys) {
                self.bounds.awaited = Some(scene);
                return None;
            }
            let sphere = match &scene.shown {
                PreviewContent::Nothing => None,
                PreviewContent::Items(drawn) => (drawn.iter())
                    .filter_map(|drawn| self.drawn_bounds(drawn))
                    .fold(Bounds::EMPTY, Bounds::union)
                    .sphere(),
                PreviewContent::Mesh { positions, .. } => {
                    let bounds = self.engine.bounds(*positions).or_else(|| {
                        let positions = self.engine.fetch_key::<Vec3>(*positions)?;
                        Some(Bounds::around(positions.iter().copied()))
                    });
                    bounds.and_then(|bounds| bounds.sphere())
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

    /// The first graph which ran for fewer elements than it was given, once
    /// all that is planned ran.
    pub(crate) fn overflow(&mut self) -> Option<Overflow> {
        self.run();
        self.overflows.first().cloned()
    }

    /// The size in bytes of the largest value which is to be shown, but takes more than
    /// the device can draw.
    pub(crate) fn too_large(&self) -> Option<u64> {
        let PreviewContent::Items(drawn) = &self.drawn.shown else {
            return None;
        };
        let store = self.engine.store();
        let gpu = self.engine.executor().gpu()?;
        let sizes = drawn.iter().filter_map(|item| {
            let location = store.get(item.key)?;
            let fits = match item.shape {
                // Drawn in parts.
                Some(_) if !self.in_places(item) => gpu.page(location.page).is_some(),
                Some(_) => location.len <= MOST_BOUND_WORDS,
                None => gpu.whole_page(location.page).is_some(),
            };
            (!fits && gpu.has_page(location.page)).then_some(u64::from(location.len) * 4)
        });
        sizes.max()
    }

    /// Whether `item` is references which are kept as places of a block.
    fn in_places(&self, item: &DrawItem) -> bool {
        let store = self.engine.store();
        let total = item.total.and_then(|key| store.read::<u32>(key));
        total.is_some_and(|total| ReferenceTotal::of_words(total).places > 0)
    }

    /// How many nodes ran for what is shown, once all that is planned did.
    pub(crate) fn ran_all(&mut self) -> usize {
        self.run();
        self.ran
    }

    /// Plans what has to run for `program`, and shows it. Everything which did
    /// not change is found in the store and is not computed twice.
    fn plan(
        &mut self,
        program: Option<Program>,
        keep: impl Iterator<Item = ProgramId>,
        registry: &NodeRegistry,
    ) {
        self.instance = None;
        let Some(program) = program else {
            self.engine.programs_mut().retain(keep);
            return self.show(PreviewContent::Nothing, Vec::new());
        };
        let id = match self.engine.programs().find(program.hash) {
            Some(id) => id,
            None => self.engine.add_program(program),
        };
        self.engine.programs_mut().retain(keep.chain([id]));

        let planning = crate::profile::span("refresh.plan");
        let mut instance = self.engine.instantiate(id);
        // Drop what was planned before the edit.
        self.engine.discard();
        self.engine.plan([&mut instance]);
        drop(planning);
        self.ran = 0;
        self.ran_on_gpu = 0;
        self.overflows.clear();

        // What can be shown of the outputs: a value which can be drawn as
        // it is if there is one, a mesh otherwise.
        let program = self.engine.programs().get(id);
        let output = |name: &str, ty: TypeInfo| {
            let output = &program.outputs[program.output_index(name)?];
            (program.slot(output.slot).ty == ty)
                .then(|| self.engine.output_key(&instance, name))
                .flatten()
        };
        let DrawItems { drawn, materials } = DrawItems::of(&self.engine, registry, &instance);
        let drawn = (!drawn.is_empty()).then_some(PreviewContent::Items(drawn));
        let mesh = || {
            Some(PreviewContent::Mesh {
                positions: output("positions", Vec3::INFO)?,
                indices: output("indices", u32::INFO)?,
                normals: output("normals", Vec3::INFO),
            })
        };
        let shown = drawn.or_else(mesh).unwrap_or(PreviewContent::Nothing);

        self.instance = Some(instance);
        self.show(shown, materials);
    }
}

/// The session of a document, shared with the preview.
pub struct Shared(pub(crate) Arc<Mutex<Session>>);

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Session> {
        self.0.lock().unwrap()
    }
}

impl Host for Shared {
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R {
        read(self.lock().engine.programs())
    }

    fn programs_mut<R>(&mut self, write: impl FnOnce(&mut ProgramSet) -> R) -> R {
        write(self.lock().engine.programs_mut())
    }

    fn draws_places(&self) -> bool {
        true
    }

    fn show(
        &mut self,
        program: Option<Program>,
        keep: impl Iterator<Item = ProgramId>,
        registry: &NodeRegistry,
    ) {
        self.lock().plan(program, keep, registry);
    }

    fn light(&mut self, image: Option<&EnvironmentImage>) {
        self.lock().environment = image.cloned();
    }

    fn took(&self, what: &'static str, time: Duration) {
        crate::profile::record(what, time);
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_core::types::Similarity;

    use super::*;

    /// The sphere around places of a block is the one around each of the references, however
    /// they are turned: it says how large the shadow map is and what the camera frames.
    #[test]
    fn a_sphere_around_places_is_around_all_their_references() {
        let row = |index: usize, spread: f32| {
            let at = |salt: f32| (index as f32 * salt).sin() * spread;
            ReferenceRow {
                transform: Similarity::new(
                    glam::Quat::from_rotation_y(index as f32),
                    1.0 + at(0.7).abs() / spread,
                    Vec3::new(at(1.3), at(2.1) * 0.1, at(3.7)),
                ),
                group: index as u32 % 2,
                first: 0,
            }
        };
        // A group without anything in it as well.
        let spheres = [[0.5, 0.2, 0.0, 0.4], [0.0, 0.0, 0.0, -1.0]];
        let mut rows: Vec<ReferenceRow> = (0..60).map(|index| row(index, 50.0)).collect();
        rows.extend((0..40).map(|index| row(index, 3.0)));
        let total = ReferenceTotal {
            places: 60,
            block_rows: 40,
            ..Default::default()
        };
        same_around(&rows, total, &spheres);
        // The same places in a few others.
        let mut nested: Vec<ReferenceRow> = (0..12).map(|index| row(index, 200.0)).collect();
        nested.extend(rows);
        same_around(&nested, ReferenceTotal { outer: 12, ..total }, &spheres);
    }

    /// Finding the sphere looks at few blocks of many which stand on a plane: each may have
    /// thousands of rows, and there may be a million of them.
    #[test]
    fn few_places_say_how_far_all_of_them_reach() {
        let places: Vec<ReferenceRow> = (0..10_000)
            .map(|index| ReferenceRow {
                transform: Similarity::new(
                    glam::Quat::from_rotation_y((index % 4) as f32 * std::f32::consts::FRAC_PI_2),
                    1.0,
                    Vec3::new((index % 100) as f32, 0.0, (index / 100) as f32) * 20.0,
                ),
                group: 0,
                first: 0,
            })
            .collect();
        let within = Box3(Vec3::new(-4.0, 0.0, -3.0), Vec3::new(4.0, 7.0, 5.0));
        let (mut known, mut looked_at) = (Box3::EMPTY, 0);
        reach(&places, within, &mut known, |known, place| {
            looked_at += 1;
            known.join(within.placed(place));
        });
        let mut all = Box3::EMPTY;
        (places.iter()).for_each(|place| all.join(within.placed(place)));
        assert!(known.0.distance(all.0) < 1e-3 && known.1.distance(all.1) < 1e-3);
        assert!(looked_at < 20, "{looked_at}");
    }

    /// The references to `rows` are as close within a sphere as with a row for each.
    fn same_around(rows: &[ReferenceRow], total: ReferenceTotal, spheres: &[[f32; 4]]) {
        let table = ReferenceTable::new(rows, total);
        let references: Vec<ReferenceRow> = table.iter().collect();
        let (center, radius) = references_around(table, spheres).unwrap();
        let written_out = ReferenceTable::new(&references, ReferenceTotal::default());
        let (expected_center, expected) = references_around(written_out, spheres).unwrap();
        assert!(expected > 50.0);
        assert!(center.distance(expected_center) < 1e-5 * expected);
        assert!(
            (radius - expected).abs() < 1e-5 * expected,
            "{radius}, not {expected}"
        );
    }
}
