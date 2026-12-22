//! Graphs out of files, as assets of Bevy.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};

use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    prelude::*,
};
use oneiroi::{
    graph::{FormatError, Library},
    program::ProgramId,
};

use crate::{Oneiroi, OneiroiInstance};

/// The graphs of a file, as the editor saves them. Its files have no
/// extension of their own, so say what is loaded:
/// `asset_server.load::<GraphLibrary>("graph.json")`.
#[derive(Asset, TypePath, Debug, Clone, PartialEq, Deref, DerefMut)]
pub struct GraphLibrary(pub Library);

/// Loads a [`GraphLibrary`].
#[derive(Default, TypePath)]
pub struct GraphLibraryLoader;

/// Why the file of a [`GraphLibrary`] could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Encoding(std::str::Utf8Error),
    Format(FormatError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Encoding(error) => write!(f, "{error}"),
            Self::Format(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl AssetLoader for GraphLibraryLoader {
    type Asset = GraphLibrary;
    type Settings = ();
    type Error = LoadError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        _: &mut LoadContext<'_>,
    ) -> Result<GraphLibrary, LoadError> {
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .await
            .map_err(LoadError::Io)?;
        let json = std::str::from_utf8(&bytes).map_err(LoadError::Encoding)?;
        let library = Library::from_json(json).map_err(LoadError::Format)?;
        Ok(GraphLibrary(library))
    }
}

/// Shows a graph of a [`GraphLibrary`] where its entity is.
///
/// The entity gets an [`OneiroiInstance`] of it once the file is loaded.
/// Set parameters on that one, for which `Added<OneiroiInstance>` tells when
/// it is there. When the library changes, as when its file is saved again
/// and Bevy watches it with its feature `file_watcher`, the instance becomes one of the new graph and keeps
/// what was set. A graph which is broken then is reported, and the one before
/// stays.
#[derive(Component, Debug, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct OneiroiGraph {
    pub library: Handle<GraphLibrary>,
    /// The name of the graph in the library.
    pub name: String,
}

impl OneiroiGraph {
    pub fn new(library: Handle<GraphLibrary>, name: impl Into<String>) -> Self {
        Self {
            library,
            name: name.into(),
        }
    }
}

/// The programs of the graphs which are shown.
#[derive(Default)]
pub(crate) struct Loaded {
    /// `None` is a broken graph, which was reported.
    libraries: HashMap<AssetId<GraphLibrary>, HashMap<String, Option<ProgramId>>>,
    /// Every program above, and those before which still have instances.
    held: HashMap<ProgramId, Arc<()>>,
}

impl Loaded {
    /// What keeps `program` for as long as it lives, if it is of a graph.
    pub fn hold(&self, program: ProgramId) -> Option<Arc<()>> {
        self.held.get(&program).cloned()
    }
}

impl Oneiroi {
    /// The program of graph `name` of `library`, lowered the first time it
    /// is asked for.
    fn program_of(
        &mut self,
        id: AssetId<GraphLibrary>,
        library: &GraphLibrary,
        name: &str,
    ) -> Option<ProgramId> {
        let known = self.graphs.libraries.get(&id);
        if let Some(program) = known.and_then(|graphs| graphs.get(name)) {
            return *program;
        }
        let lowered = library.program(name, &self.registry, self.engine.programs_mut());
        let program = lowered
            .inspect_err(|error| error!("can not show the graph `{name}`: {error}"))
            .ok();
        if let Some(program) = program {
            self.graphs.held.entry(program).or_default();
        }
        let graphs = self.graphs.libraries.entry(id).or_default();
        graphs.insert(name.into(), program);
        program
    }

    /// Drops the programs of graphs which changed, once nothing is an
    /// instance of them.
    fn drop_old_programs(&mut self) {
        let Loaded { libraries, held } = &mut self.graphs;
        let current: HashSet<ProgramId> = libraries
            .values()
            .flat_map(|graphs| graphs.values().copied().flatten())
            .collect();
        held.retain(|id, holder| current.contains(id) || Arc::strong_count(holder) > 1);
        let roots = self.added.iter().chain(held.keys()).copied();
        self.engine.programs_mut().retain(roots);
    }
}

/// Gives every [`OneiroiGraph`] which is new, or whose library is, an
/// instance of its graph. Costs nothing while neither changes.
pub(crate) fn instantiate_graphs(
    mut oneiroi: ResMut<Oneiroi>,
    libraries: Res<Assets<GraphLibrary>>,
    mut events: MessageReader<AssetEvent<GraphLibrary>>,
    mut entities: Query<(Entity, Ref<OneiroiGraph>, Option<&mut OneiroiInstance>)>,
    changed: Query<(), Changed<OneiroiGraph>>,
    mut commands: Commands,
) {
    let mut new = HashSet::new();
    let mut outdated = false;
    for event in events.read() {
        match *event {
            AssetEvent::Added { id } => {
                new.insert(id);
            }
            AssetEvent::Modified { id } => {
                new.insert(id);
                outdated |= oneiroi.graphs.libraries.remove(&id).is_some();
            }
            AssetEvent::Removed { id } => {
                outdated |= oneiroi.graphs.libraries.remove(&id).is_some();
            }
            AssetEvent::Unused { .. } | AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    if new.is_empty() && !outdated && changed.is_empty() {
        return;
    }

    for (entity, graph, instance) in &mut entities {
        let id = graph.library.id();
        if !graph.is_changed() && !new.contains(&id) {
            continue;
        }
        let Some(program) = libraries
            .get(id)
            .and_then(|library| oneiroi.program_of(id, library, &graph.name))
        else {
            continue;
        };
        match instance {
            Some(instance) if instance.program() == program => {}
            // What it shows stays until the new graph is there to be drawn.
            Some(mut instance) => {
                let engine = &mut oneiroi.engine;
                instance.instance = engine.instantiate_like(program, &instance.instance);
                instance.program_holder = oneiroi.graphs.hold(program);
            }
            None => {
                commands.entity(entity).insert(oneiroi.instantiate(program));
            }
        }
    }
    if outdated {
        oneiroi.drop_old_programs();
    }
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, time::Duration};

    use oneiroi::{
        graph::{Graph, GraphParam, NodeKind},
        node::Cardinality,
    };

    use super::*;
    use crate::OneiroiPlugin;

    /// A graph which gives `factor * 10 + offset`, or something broken.
    fn library(offset: Option<f32>) -> Library {
        let mut graph = Graph::new("sum");
        let input = graph.add_node(NodeKind::Input);
        for (name, default) in [("factor", 1.0), ("offset", offset.unwrap_or(0.0))] {
            let param = GraphParam {
                ty: Some("f32".into()),
                cardinality: Some(Cardinality::One),
                default: Some(default.into()),
                ..GraphParam::new(name)
            };
            graph.add_param(param).unwrap();
        }
        let node = match offset {
            Some(_) => "value.math",
            None => "someone_elses.node",
        };
        let (scaled, sum) = (graph.add(node), graph.add(node));
        // Multiply, where adding is the default.
        graph.set(scaled, "operation", 2u32).unwrap();
        graph.connect(input, "factor", scaled, "a").unwrap();
        graph.set(scaled, "b", 10.0f32).unwrap();
        graph.connect(scaled, "values", sum, "a").unwrap();
        graph.connect(input, "offset", sum, "b").unwrap();
        graph.add_output("sum", sum, "values").unwrap();
        let mut library = Library::new();
        library.insert(graph);
        library
    }

    fn app(assets: PathBuf) -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: assets.to_str().unwrap().into(),
                watch_for_changes_override: Some(true),
                ..default()
            },
            OneiroiPlugin,
        ))
        .init_asset::<Mesh>();
        app
    }

    fn load(app: &App, path: &'static str) -> Handle<GraphLibrary> {
        app.world().resource::<AssetServer>().load(path)
    }

    /// Updates until `done`, since files are read on other threads.
    fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
        for _ in 0..1000 {
            app.update();
            if done(app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("it never happened");
    }

    fn sum(app: &App, entity: Entity) -> Option<f32> {
        let instance = app.world().get::<OneiroiInstance>(entity)?;
        let oneiroi = app.world().resource::<Oneiroi>();
        oneiroi.read::<f32>(instance, "sum").map(|values| values[0])
    }

    fn set_factor(app: &mut App, entity: Entity, factor: f32) {
        app.world_mut()
            .resource_scope(|world, mut oneiroi: Mut<Oneiroi>| {
                let mut instance = world.get_mut::<OneiroiInstance>(entity).unwrap();
                oneiroi.set(&mut instance, "factor", &[factor]).unwrap();
            });
    }

    #[test]
    fn a_graph_is_shown_once_its_file_is_loaded_and_follows_the_file() {
        let folder = std::env::temp_dir().join(format!("oneiroi-bevy-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("graph.json");
        library(Some(5.0)).save(&path).unwrap();

        let mut app = app(folder.clone());
        let by_hand = app
            .world_mut()
            .resource_mut::<Oneiroi>()
            .add_graph(&library(Some(-1.0)), "sum")
            .unwrap();
        let handle = load(&app, "graph.json");
        let [plain, tuned, missing] = ["sum", "sum", "no such graph"].map(|name| {
            let graph = OneiroiGraph::new(handle.clone(), name);
            app.world_mut().spawn(graph).id()
        });
        wait(&mut app, |app| sum(app, plain).is_some());
        assert_eq!(sum(&app, plain), Some(15.0));
        assert!(app.world().get::<OneiroiInstance>(missing).is_none());
        let program = |app: &App, entity| {
            let instance = app.world().get::<OneiroiInstance>(entity);
            instance.unwrap().program()
        };
        let first = program(&app, plain);
        assert_eq!(program(&app, tuned), first);

        set_factor(&mut app, tuned, 3.0);
        app.update();
        assert_eq!(sum(&app, tuned), Some(35.0));

        // A new default counts where nothing was set, and what was set stays.
        library(Some(7.0)).save(&path).unwrap();
        wait(&mut app, |app| sum(app, plain) == Some(17.0));
        assert_eq!(sum(&app, tuned), Some(37.0));
        let second = program(&app, plain);
        let oneiroi = app.world().resource::<Oneiroi>();
        assert!(!oneiroi.programs().contains(first));
        assert!(oneiroi.programs().contains(by_hand));

        // Broken, what was there stays and can still be changed.
        library(None).save(&path).unwrap();
        wait(&mut app, |app| {
            let libraries = app.world().resource::<Assets<GraphLibrary>>();
            libraries.get(&handle).unwrap().0 == library(None)
        });
        app.update();
        set_factor(&mut app, tuned, 4.0);
        app.update();
        assert_eq!(sum(&app, tuned), Some(47.0));
        assert_eq!(program(&app, tuned), second);

        // The name can change as well.
        library(Some(1.0)).save(&path).unwrap();
        wait(&mut app, |app| sum(app, plain) == Some(11.0));
        app.world_mut()
            .get_mut::<OneiroiGraph>(missing)
            .unwrap()
            .name = "sum".into();
        app.update();
        assert_eq!(sum(&app, missing), Some(11.0));
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The file was saved by the editor's format once and is not made again
    /// with it, so this is about files of people as well.
    #[test]
    fn the_file_of_the_example_can_be_shown() {
        let mut app = app(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));
        let fence = OneiroiGraph::new(load(&app, "fence.json"), "fence");
        let fence = app.world_mut().spawn(fence).id();
        wait(&mut app, |app| {
            app.world().get::<OneiroiInstance>(fence).is_some()
        });
    }
}
