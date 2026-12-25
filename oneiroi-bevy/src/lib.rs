//! Runs oneiroi graphs inside bevy.
//!
//! Add the [`OneiroiPlugin`] and spawn an [`OneiroiGraph`] with a
//! [`Transform`]: a graph of a file, as the editor saves it. Programs built
//! in Rust go into the [`Oneiroi`] resource, and [`OneiroiInstance`]s of them
//! are spawned. Both run on the device Bevy draws with, and every output which
//! can be drawn as it is, a surface, a curve or copies of them, is drawn in
//! Bevy's main pass right from where it was computed: with as much detail as
//! there is to see, and the materials of its graph in the light of Bevy, with
//! every light, environment map and fog its own meshes have. The images
//! materials read are assets of Bevy, by their path.
//!
//! An instance with [`ShowAsMesh`] is given a [`Mesh3d`] instead, made of the
//! outputs named by [`POSITIONS`] and [`INDICES`]: for everything only Bevy's
//! own meshes have, at the cost of the way over the CPU. So is an instance
//! with nothing to draw as it is, and every instance while there is no
//! device.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
    render::renderer::{RenderDevice, RenderQueue},
};
use oneiroi::{
    engine::{Engine, Instance, ParamError},
    gpu::DeferredExecutor,
    graph::{Library, LibraryError},
    node::NodeRegistry,
    program::{Program, ProgramId, ProgramSet},
    store::ContentKey,
    types::DataType,
};

mod bakes;
mod copies;
mod global;
mod graph;
mod light;
#[cfg(test)]
mod pictures;
mod render;
mod shadows;
mod shown;
mod sight;
mod textures;

/// For the benchmark: what the last prepare systems took on the CPU.
pub static CAMERA_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static SHADOW_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct PrepareTime(&'static std::sync::atomic::AtomicU64, std::time::Instant);

impl PrepareTime {
    fn start(into: &'static std::sync::atomic::AtomicU64) -> Self {
        Self(into, std::time::Instant::now())
    }
}

impl Drop for PrepareTime {
    fn drop(&mut self) {
        let time = self.1.elapsed().as_nanos() as u64;
        self.0.store(time, std::sync::atomic::Ordering::Relaxed);
    }
}

pub use graph::{GraphLibrary, GraphLibraryLoader, LoadError, OneiroiGraph};
use shown::{Known, Shown};
use textures::Textures;

/// `vec3` output with one position per vertex.
pub const POSITIONS: &str = "positions";
/// `u32` output with three indices per triangle.
pub const INDICES: &str = "indices";
/// Optional `vec3` output with one normal per vertex.
pub const NORMALS: &str = "normals";
/// Optional `vec2` output with one texture coordinate per vertex.
pub const UVS: &str = "uvs";

pub struct OneiroiPlugin;

impl Plugin for OneiroiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Oneiroi>()
            .init_asset::<GraphLibrary>()
            .init_asset_loader::<GraphLibraryLoader>()
            .add_systems(
                PostUpdate,
                (graph::instantiate_graphs, evaluate_instances).chain(),
            );
        light::build(app);
        textures::build(app);
        render::build(app);
        bakes::build(app);
        shadows::build(app);
    }
}

/// The keys of everything a mesh is made of. Equal keys mean equal meshes.
type MeshKey = [Option<ContentKey>; 4];

/// What the last frame cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OneiroiStats {
    pub instances: usize,
    /// How many nodes had to run. Zero while nothing changes.
    pub nodes_run: usize,
    /// How many different meshes all instances share.
    pub meshes: usize,
    /// How many instances are drawn as they are, without a mesh.
    pub drawn: usize,
}

#[derive(Resource)]
pub struct Oneiroi {
    engine: Engine<DeferredExecutor>,
    registry: NodeRegistry,
    /// The programs which were added by hand, which stay.
    added: Vec<ProgramId>,
    graphs: graph::Loaded,
    meshes: HashMap<MeshKey, Handle<Mesh>>,
    known: Known,
    textures: Textures,
    stats: OneiroiStats,
    /// How much coarser everything is drawn than what can be seen at arm's length.
    /// That already follows the scale of the window a camera draws into, so this is
    /// 1 for a desk. Who looks at a television from the sofa sees less: 2 to 3.
    pub coarseness: f32,
    /// How long the GPU may take for a frame, with everything Bevy draws in it: 16.6 ms
    /// for 60 frames a second. While it takes longer, everything of oneiroi is drawn up
    /// to twice as coarse as [`Oneiroi::coarseness`] says, and finer again once there is
    /// time. `None`, the default, never does.
    ///
    /// It is meant to be the time between two frames. A GPU with time to spare lowers
    /// its clock, so a much shorter budget would draw coarser for nothing. It
    /// needs a device with `TIMESTAMP_QUERY`, which Bevy asks for where there is one.
    pub frame_budget: Option<Duration>,
    /// How many 32-bit words of results are kept around before the ones
    /// nobody uses anymore are dropped.
    pub budget_words: u64,
    /// How many bytes of images materials are baked into at most. A material which
    /// only depends on where on a surface it is costs three reads then, however many
    /// nodes it has. 0 bakes only where a graph asks for it.
    pub bake_bytes: u64,
}

impl Default for Oneiroi {
    fn default() -> Self {
        let mut registry = match std::env::var_os("NO_PLACES") {
            Some(_) => NodeRegistry::new(),
            None => NodeRegistry::with_places(),
        };
        oneiroi::nodes::register(&mut registry);
        Self {
            engine: Engine::new(DeferredExecutor::default()),
            registry,
            added: Vec::new(),
            graphs: graph::Loaded::default(),
            meshes: HashMap::new(),
            known: Known::default(),
            textures: Textures::default(),
            stats: OneiroiStats::default(),
            coarseness: 1.0,
            frame_budget: None,
            // 256 MiB
            budget_words: 1 << 26,
            bake_bytes: oneiroi::gpu::bake::BAKE_BUDGET,
        }
    }
}

impl Oneiroi {
    /// Every node programs can be built from. The ones of `oneiroi-nodes`
    /// are in there from the start.
    pub fn registry(&self) -> &NodeRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut NodeRegistry {
        &mut self.registry
    }

    pub fn programs(&self) -> &ProgramSet {
        self.engine.programs()
    }

    pub fn add_program(&mut self, program: Program) -> ProgramId {
        let id = self.engine.add_program(program);
        self.added.push(id);
        id
    }

    /// The program of the graph `name` of a library which is no asset.
    pub fn add_graph(&mut self, library: &Library, name: &str) -> Result<ProgramId, LibraryError> {
        let id = library.program(name, &self.registry, self.engine.programs_mut())?;
        self.added.push(id);
        Ok(id)
    }

    /// A new instance with every parameter at its default.
    pub fn instantiate(&self, program: ProgramId) -> OneiroiInstance {
        OneiroiInstance {
            instance: self.engine.instantiate(program),
            program_holder: self.graphs.hold(program),
            mesh: None,
            shown: Shown::default(),
        }
    }

    pub fn set<T: DataType>(
        &mut self,
        instance: &mut OneiroiInstance,
        name: &str,
        value: &[T],
    ) -> Result<(), ParamError> {
        self.engine.set_param(&mut instance.instance, name, value)
    }

    /// Any output of an instance, as of the last frame. `None` while only
    /// the GPU has it: [`Oneiroi::request`] it, and read it some frames
    /// later.
    pub fn read<T: DataType>(&self, instance: &OneiroiInstance, name: &str) -> Option<&[T]> {
        self.engine.read(&instance.instance, name)
    }

    /// Asks the GPU for an output of an instance, for [`Oneiroi::read`]. Never
    /// waits for it.
    pub fn request(&mut self, instance: &OneiroiInstance, name: &str) {
        let key = self.engine.output_key(&instance.instance, name);
        let (store, executor) = self.engine.parts_mut();
        if let (Some(gpu), Some(key)) = (executor.gpu_mut(), key) {
            gpu.request(store, &[key]);
        }
    }

    pub fn engine(&self) -> &Engine<DeferredExecutor> {
        &self.engine
    }

    /// Runs programs on the device Bevy draws with from here on. What has a
    /// kernel is compiled on another thread, and runs on the CPU until then.
    fn attach(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        let executor = self.engine.executor_mut();
        executor.attach(device.wgpu_device().clone(), (**queue).clone());
        self.known.images = oneiroi::gpu::images::image_access(device.wgpu_device());
        if let Some(gpu) = executor.gpu_mut() {
            gpu.compile_in_background(self.registry.iter());
        }
    }

    pub fn stats(&self) -> OneiroiStats {
        self.stats
    }
}

/// An instance of a program, which shows its outputs where its entity is.
#[derive(Component)]
#[require(Transform, Visibility)]
pub struct OneiroiInstance {
    instance: Instance,
    /// Keeps its program while its graph changes.
    program_holder: Option<Arc<()>>,
    /// The mesh the entity currently shows.
    mesh: Option<MeshKey>,
    /// What the GPU draws of it.
    shown: Shown,
}

/// Shows an [`OneiroiInstance`] as a [`Mesh3d`], with the materials, lights
/// and shadows Bevy's meshes have.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct ShowAsMesh;

impl OneiroiInstance {
    pub fn program(&self) -> ProgramId {
        self.instance.program()
    }
}

fn evaluate_instances(
    mut oneiroi: ResMut<Oneiroi>,
    mut assets: ResMut<Assets<Mesh>>,
    server: Res<AssetServer>,
    device: Option<Res<RenderDevice>>,
    queue: Option<Res<RenderQueue>>,
    mut instances: Query<(Entity, &mut OneiroiInstance, Has<ShowAsMesh>)>,
    mut commands: Commands,
) {
    let oneiroi = &mut *oneiroi;
    if let (None, Some(device), Some(queue)) = (oneiroi.engine.executor().gpu(), device, queue) {
        oneiroi.attach(&device, &queue);
    }

    // Evaluating is bookkeeping and not a change somebody else should see.
    let mut all: Vec<_> = instances.iter_mut().collect();
    let nodes_run = oneiroi.engine.evaluate(
        all.iter_mut()
            .map(|(_, instance, _)| &mut instance.bypass_change_detection().instance),
    );
    let (store, executor) = oneiroi.engine.parts_mut();
    if let Some(gpu) = executor.gpu_mut() {
        gpu.receive(store);
    }

    let mut used = HashSet::new();
    let mut drawn = 0;
    for (entity, instance, as_mesh) in &mut all {
        let instance = instance.bypass_change_detection();
        let on_gpu = oneiroi.engine.executor().gpu().is_some() && !*as_mesh;
        let engine = &mut oneiroi.engine;
        if on_gpu
            && instance
                .shown
                .follow(engine, &oneiroi.registry, &instance.instance)
        {
            let (store, executor) = engine.parts_mut();
            if let Some(gpu) = executor.gpu_mut() {
                instance.shown.request(store, gpu, &oneiroi.known);
            }
            drawn += 1;
            if instance.mesh.take().is_some() {
                commands.entity(*entity).remove::<Mesh3d>();
            }
            continue;
        }
        if !on_gpu {
            instance.shown = Shown::default();
        }
        oneiroi.show_mesh(*entity, instance, &mut assets, &mut commands);
        used.extend(instance.mesh);
    }

    // All of it is handed over at once, and then in the buffers it is drawn
    // from.
    let (store, executor) = oneiroi.engine.parts_mut();
    if let Some(gpu) = executor.gpu_mut() {
        gpu.sync(store);
        for (_, instance, _) in &mut all {
            let shown = &mut instance.bypass_change_detection().shown;
            let mut load = |texture: &_| oneiroi.textures.load(&server, texture);
            let registry = &oneiroi.registry;
            shown.place(store, gpu, &mut oneiroi.known, registry, &mut load);
        }
    }

    oneiroi.known.drop_unused();
    oneiroi.textures.drop_unused();
    oneiroi.meshes.retain(|key, _| used.contains(key));
    oneiroi.stats = OneiroiStats {
        instances: all.len(),
        nodes_run,
        meshes: oneiroi.meshes.len(),
        drawn,
    };
    oneiroi.engine.end_frame(oneiroi.budget_words);
}

impl Oneiroi {
    /// Shows `instance` as a mesh, once the CPU has all of it. Until then it
    /// shows the one before.
    fn show_mesh(
        &mut self,
        entity: Entity,
        instance: &mut OneiroiInstance,
        assets: &mut Assets<Mesh>,
        commands: &mut Commands,
    ) {
        let key = [POSITIONS, INDICES, NORMALS, UVS]
            .map(|name| self.engine.output_key(&instance.instance, name));
        if instance.mesh == Some(key) {
            return;
        }
        let (store, executor) = self.engine.parts_mut();
        let keys: Vec<ContentKey> = key.into_iter().flatten().collect();
        if let Some(gpu) = executor.gpu_mut()
            && keys
                .iter()
                .any(|&key| store.contains(key) && !store.is_resident(key))
        {
            gpu.request(store, &keys);
            return;
        }
        instance.mesh = Some(key);

        // Instances with equal results show the very same mesh.
        let handle = match self.meshes.get(&key) {
            Some(handle) => Some(handle.clone()),
            None => build_mesh(&self.engine, &instance.instance).map(|mesh| {
                let handle = assets.add(mesh);
                self.meshes.insert(key, handle.clone());
                handle
            }),
        };
        match handle {
            Some(handle) => commands.entity(entity).insert(Mesh3d(handle)),
            None => commands.entity(entity).remove::<Mesh3d>(),
        };
    }
}

fn build_mesh(engine: &Engine<DeferredExecutor>, instance: &Instance) -> Option<Mesh> {
    let arrays = |name| {
        engine
            .read::<oneiroi::glam::Vec3>(instance, name)
            .map(|values| values.iter().map(|v| v.to_array()).collect::<Vec<_>>())
    };
    let positions = arrays(POSITIONS)?;
    let indices = engine.read::<u32>(instance, INDICES)?.to_vec();
    let vertices = positions.len();

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_indices(Indices::U32(indices));

    if let Some(normals) = arrays(NORMALS).filter(|normals| normals.len() == vertices) {
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    }
    let uvs = engine.read::<oneiroi::glam::Vec2>(instance, UVS);
    if let Some(uvs) = uvs.filter(|uvs| uvs.len() == vertices) {
        let uvs: Vec<_> = uvs.iter().map(|uv| uv.to_array()).collect();
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    }
    Some(mesh)
}

#[cfg(test)]
mod tests {
    use oneiroi::nodes::curve::{ControlPoint, NURBS, nurbs::clamped_uniform_knots};
    use oneiroi::program::ProgramBuilder;

    use super::*;

    /// A fixed curve with the tube graph called on it.
    fn tube(oneiroi: &mut Oneiroi) -> ProgramId {
        let tube = oneiroi.add_program(oneiroi::nodes::curve::tube(oneiroi.registry()));

        let mut b = ProgramBuilder::new("test");
        let points = b.constant(
            &[
                [0., 0., 0., 1.],
                [1., 2., 0., 1.],
                [2., 0., 1., 1.],
                [3., 2., 0., 1.],
            ]
            .map(ControlPoint::from),
        );
        let knots = b.constant(&clamped_uniform_knots(4));
        let radius = b.param_one_of::<f32>("radius", 0.25);
        let tolerance = b.constant::<f32>(&[0.01]);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let outputs = b
            .call(
                oneiroi.programs(),
                tube,
                &[Some(segments), Some(radius), Some(tolerance)],
            )
            .unwrap();
        let program = oneiroi.programs().get(tube);
        let names: Vec<_> = program.outputs.iter().map(|o| o.name.clone()).collect();
        for (name, slot) in names.into_iter().zip(outputs) {
            b.output(name, slot);
        }
        oneiroi.add_program(b.finish())
    }

    fn app() -> (App, [Entity; 3]) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), OneiroiPlugin))
            .init_asset::<Mesh>();

        let mut oneiroi = app.world_mut().resource_mut::<Oneiroi>();
        let program = tube(&mut oneiroi);
        let instances = [(); 3].map(|_| oneiroi.instantiate(program));
        let entities = instances.map(|instance| app.world_mut().spawn(instance).id());
        (app, entities)
    }

    fn mesh(app: &App, entity: Entity) -> Handle<Mesh> {
        app.world().get::<Mesh3d>(entity).unwrap().0.clone()
    }

    fn set_radius(app: &mut App, entity: Entity, radius: f32) {
        let world = app.world_mut();
        let mut instance = world.entity_mut(entity).take::<OneiroiInstance>().unwrap();
        world
            .resource_mut::<Oneiroi>()
            .set(&mut instance, "radius", &[radius])
            .unwrap();
        world.entity_mut(entity).insert(instance);
    }

    #[test]
    fn equal_instances_share_one_mesh() {
        let (mut app, [a, b, c]) = app();
        app.update();

        let stats = app.world().resource::<Oneiroi>().stats();
        assert_eq!(
            stats,
            OneiroiStats {
                instances: 3,
                nodes_run: 4,
                meshes: 1,
                drawn: 0
            }
        );
        assert_eq!(mesh(&app, a), mesh(&app, b));
        assert_eq!(mesh(&app, a), mesh(&app, c));

        let meshes = app.world().resource::<Assets<Mesh>>();
        let tube = meshes.get(&mesh(&app, a)).unwrap();
        // A grid of as many rings and sides as the tolerance needs.
        assert!(tube.count_vertices() > 5 * 7);
        assert!(tube.attribute(Mesh::ATTRIBUTE_NORMAL).is_some());
        assert!(tube.attribute(Mesh::ATTRIBUTE_UV_0).is_some());
    }

    #[test]
    fn a_changed_instance_gets_its_own_mesh() {
        let (mut app, [a, b, _]) = app();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Oneiroi>().stats().nodes_run, 0);

        set_radius(&mut app, b, 0.5);
        app.update();
        let stats = app.world().resource::<Oneiroi>().stats();
        // A new circle is swept and meshed, the curve is still the same.
        assert_eq!((stats.nodes_run, stats.meshes), (3, 2));
        assert_ne!(mesh(&app, a), mesh(&app, b));

        // Once nobody shows a mesh anymore it is dropped again.
        set_radius(&mut app, b, 0.25);
        app.update();
        let stats = app.world().resource::<Oneiroi>().stats();
        assert_eq!((stats.nodes_run, stats.meshes), (0, 1));
        assert_eq!(mesh(&app, a), mesh(&app, b));
    }
}
