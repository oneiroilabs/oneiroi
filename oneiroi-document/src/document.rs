//! The document itself: its graphs, which one is open, and what the host shows of it.
//! What can be done to it is in the modules below, by what an artist does.

use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    time::Instant,
};

use oneiroi_core::{node::NodeRegistry, program::ProgramId, types::TypeInfo};
use oneiroi_graph::{
    Carried, Context, EnvironmentImage, Graph, Input, Library, LibraryError, LowerError, NodeId,
    NodeKind,
    history::{History, Part},
};
use oneiroi_nodes::meta::MetaRegistry;

use crate::{Host, NodeView};

mod graphs;
mod handles;
mod inputs;
mod interface;
mod links;
mod nodes;
mod palette;
mod pins;
mod probe;
mod problems;
mod steps;
#[cfg(test)]
mod tests;
mod tips;

pub use graphs::GraphEntry;
pub use links::Link;
pub use palette::PaletteEntry;
use probe::Probe;
pub use steps::Edit;
use steps::Step;

/// The graphs which are edited, one of them open, and what `H` shows of it.
pub struct Document<H> {
    /// Every graph of the document. They can use each other as nodes.
    library: Library,
    /// The name of the graph which is being edited.
    current: String,
    history: History<Edit>,
    step: Option<Step>,
    /// The [state](History::state) which is saved, `None` if none is.
    saved: Option<u64>,
    /// Counts everything done which can change what is saved.
    edits: u64,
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
    host: H,
    error: Option<LowerError>,
    /// How the nodes of the current graph are shown, made when it is asked
    /// for. An edit which changes only values keeps it, see
    /// [`Document::graph_for_value`], any other forgets it.
    views: OnceCell<HashMap<NodeId, NodeView>>,
    /// What the outputs of the nodes carry, kept like `views`.
    carried: OnceCell<HashMap<NodeId, Vec<(String, Vec<Carried>)>>>,
    /// What can be added to the current graph, kept like `views`.
    palette: OnceCell<Vec<PaletteEntry>>,
    /// Every graph and who uses it, kept like `views`.
    graphs: OnceCell<Vec<GraphEntry>>,
    /// Finds out where gizmos are shown.
    probe: RefCell<Probe>,
    /// See [`Document::see_with`].
    seen_with: BTreeMap<String, Vec<u32>>,
}

/// The name of the first graph no other one uses, or of the first of all if they
/// use each other in a circle.
fn first_to_open(library: &Library) -> String {
    let used: HashSet<&str> = library.iter().flat_map(Graph::dependencies).collect();
    let mut unused = library.iter().filter(|graph| !used.contains(&*graph.name));
    let first = unused.next().or(library.iter().next());
    first.expect("there is a graph").name.clone()
}

impl<H: Host> Document<H> {
    /// A document of several graphs, with `current` opened. An empty
    /// library gets a graph to start with. Without one of that name it is one which
    /// no other uses, like a palace and not one of its windows.
    pub fn new(mut library: Library, current: &str, mut host: H) -> Self {
        if library.is_empty() {
            library.insert(Graph::new("untitled"));
        }
        let current = match library.get(current) {
            Some(graph) => graph.name.clone(),
            None => first_to_open(&library),
        };

        let mut registry = match host.draws_places() {
            true => NodeRegistry::with_places(),
            false => NodeRegistry::new(),
        };
        oneiroi_nodes::register(&mut registry);
        let mut meta = MetaRegistry::new();
        oneiroi_nodes::describe(&mut meta);
        host.light(library.environment.as_ref());
        let mut document = Self {
            library,
            current,
            history: History::default(),
            step: None,
            saved: Some(0),
            edits: 0,
            programs: HashMap::new(),
            library_errors: Vec::new(),
            lowered_for: None,
            registry,
            meta,
            host,
            error: None,
            views: OnceCell::new(),
            carried: OnceCell::new(),
            palette: OnceCell::new(),
            graphs: OnceCell::new(),
            probe: RefCell::default(),
            seen_with: BTreeMap::new(),
        };
        document.refresh();
        document
    }

    /// What shows the open graph.
    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Every graph, to save them.
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The nodes it knows.
    pub fn registry(&self) -> &NodeRegistry {
        &self.registry
    }

    /// To add nodes and types of its own. The next edit runs with them.
    pub fn registry_mut(&mut self) -> &mut NodeRegistry {
        self.forget_views();
        &mut self.registry
    }

    /// The graph which is being edited.
    pub fn graph(&self) -> &Graph {
        self.library
            .get(&self.current)
            .expect("the current graph is in the library")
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
        self.graphs.take();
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

    /// Takes over what somebody else made of the graphs, like the undo of an engine
    /// or a program which wrote the file. The same graph stays open if it is still
    /// there. The steps to take back are forgotten.
    pub fn replace(&mut self, mut library: Library) {
        if library.is_empty() {
            library.insert(Graph::new("untitled"));
        }
        if library.get(&self.current).is_none() {
            self.current = first_to_open(&library);
        }
        self.library = library;
        self.history = History::default();
        self.step = None;
        self.saved = Some(0);
        self.edits += 1;
        self.lowered_for = None;
        self.host.light(self.library.environment.as_ref());
        self.forget_views();
        self.refresh();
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
        self.host.light(environment.as_ref());
        self.library.environment = environment;
    }

    /// Lowers the displayed node again and lets the host show it.
    fn refresh(&mut self) {
        let start = Instant::now();
        self.error = None;

        // The graphs used as nodes first, unless they are there already.
        let graph = self.library.get(&self.current).unwrap();
        let mut uses: Vec<String> = graph.dependencies().map(str::to_string).collect();
        uses.sort_unstable();
        uses.dedup();
        let lowered_for = Some((self.current.clone(), uses));
        if self.lowered_for != lowered_for {
            (self.programs, self.library_errors) = self.host.programs_mut(|programs| {
                self.library
                    .lower_used(&self.current, &self.registry, programs)
            });
            self.lowered_for = lowered_for;
        }
        self.host.took("refresh.lower graphs", start.elapsed());

        // What the host can not draw goes through a conversion into
        // something it can, if there is one.
        let lowering = Instant::now();
        let drawable = |ty: &TypeInfo| self.registry.drawable(ty).is_some();
        let lowered = graph.display.or(graph.output_node()).map(|display| {
            self.host.programs(|programs| {
                graph.lower_preview(
                    Context {
                        registry: &self.registry,
                        programs,
                        graphs: &self.programs,
                    },
                    display,
                    drawable,
                )
            })
        });
        self.host.took("refresh.lower preview", lowering.elapsed());
        let program = match lowered {
            Some(Ok(program)) => Some(program),
            Some(Err(error)) => {
                self.error = Some(error);
                None
            }
            None => None,
        };
        // Drops what the graphs lowered to before the edit.
        let keep = self.programs.values().copied();
        self.host.show(program, keep, &self.registry);
        self.host.took("document.refresh", start.elapsed());
    }

    /// What is saved in a file.
    pub fn to_json(&self) -> String {
        self.library.to_json()
    }
}
