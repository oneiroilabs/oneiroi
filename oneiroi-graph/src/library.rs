//! Several graphs which can use each other.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

use oneiroi_core::{
    node::NodeRegistry,
    program::{ProgramId, ProgramSet},
    types::TypeInfo,
};

use crate::{Context, EditError, Graph, LowerError, NodeId};

#[derive(Debug, Clone, PartialEq)]
pub enum LibraryError {
    /// There is no graph with this name.
    Unknown(String),
    /// The graph uses itself, directly or through other graphs.
    Cycle(String),
    Lower {
        graph: String,
        error: LowerError,
    },
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(graph) => write!(f, "there is no graph `{graph}`"),
            Self::Cycle(graph) => write!(f, "the graph `{graph}` uses itself"),
            Self::Lower { graph, error } => write!(f, "graph `{graph}`, {error}"),
        }
    }
}

impl std::error::Error for LibraryError {}

/// An image of the light around, which an editor lights its preview with.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EnvironmentImage {
    /// Where its file is, from the folder the library is saved in unless
    /// it is absolute.
    pub path: String,
    /// How much brighter than it is stored it is drawn.
    #[serde(default = "EnvironmentImage::default_intensity")]
    pub intensity: f32,
}

impl EnvironmentImage {
    /// About what Bevy's examples use, for the exposure of 9.7 EV.
    pub const INTENSITY: f32 = 1000.0;

    fn default_intensity() -> f32 {
        Self::INTENSITY
    }

    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            intensity: Self::INTENSITY,
        }
    }
}

/// Graphs by their name.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Library {
    /// What an editor lights its preview with, its sky if there is none.
    /// No graph makes anything else because of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentImage>,
    graphs: BTreeMap<String, Graph>,
}

impl Library {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a graph under its name, replacing the one that had it before.
    pub fn insert(&mut self, graph: Graph) -> Option<Graph> {
        self.graphs.insert(graph.name.clone(), graph)
    }

    pub fn remove(&mut self, name: &str) -> Option<Graph> {
        self.graphs.remove(name)
    }

    pub fn get(&self, name: &str) -> Option<&Graph> {
        self.graphs.get(name)
    }

    /// A graph to edit. Its name must stay the one it was added under.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Graph> {
        self.graphs.get_mut(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Graph> {
        self.graphs.values()
    }

    pub fn len(&self) -> usize {
        self.graphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.graphs.is_empty()
    }

    /// Names the graph `from` `to`, and every node which is that graph along with
    /// it. Returns whether it did: not if there is no `from`, or a `to` already.
    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        if self.graphs.contains_key(to) {
            return false;
        }
        let Some(mut graph) = self.graphs.remove(from) else {
            return false;
        };
        graph.name = to.into();
        self.insert(graph);
        for graph in self.graphs.values_mut() {
            graph.rename_dependency(from, to);
        }
        true
    }

    /// Gives a parameter of the graph `graph` another name, which the links to it
    /// follow wherever that graph is a node. Without that graph nothing happens.
    pub fn rename_param(&mut self, graph: &str, from: &str, to: &str) -> Result<(), EditError> {
        if let Some(graph) = self.get_mut(graph) {
            graph.rename_param(from, to)?;
        }
        for user in self.graphs.values_mut() {
            user.rename_input_of(graph, from, to);
        }
        Ok(())
    }

    /// Like [`Library::rename_param`] for an output.
    pub fn rename_output(&mut self, graph: &str, from: &str, to: &str) -> Result<(), EditError> {
        if let Some(graph) = self.get_mut(graph) {
            graph.rename_output(from, to)?;
        }
        for user in self.graphs.values_mut() {
            user.rename_output_of(graph, from, to);
        }
        Ok(())
    }

    /// Lets `rename` change the path of every file which is named: images, and
    /// the light around. They are kept from the folder the library is saved in,
    /// so they change when it is saved in another one.
    pub fn rename_files(&mut self, mut rename: impl FnMut(&str) -> String) {
        for graph in self.graphs.values_mut() {
            graph.rename_files(&mut rename);
        }
        if let Some(environment) = &mut self.environment {
            environment.path = rename(&environment.path);
        }
    }

    /// Whether the graph `name` uses the graph `other`, however indirect.
    /// A graph also counts as using itself.
    pub fn uses(&self, name: &str, other: &str) -> bool {
        let mut seen = Vec::new();
        let mut open = vec![name];
        while let Some(name) = open.pop() {
            if name == other {
                return true;
            }
            if !seen.contains(&name) {
                seen.push(name);
                open.extend(
                    self.graphs
                        .get(name)
                        .into_iter()
                        .flat_map(Graph::dependencies),
                );
            }
        }
        false
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a library is plain data")
    }

    /// Reads a library back. A file which holds a single graph is read as
    /// a library of that one graph.
    pub fn from_json(json: &str) -> Result<Self, crate::FormatError> {
        let mut file: serde_json::Value =
            serde_json::from_str(json).map_err(crate::FormatError::Syntax)?;
        let mut library = Self::new();
        // Every graph is read on its own, which checks its version and
        // brings an older one up to date.
        match file.get_mut("graphs") {
            None => {
                library.insert(Graph::from_value(file)?);
            }
            Some(graphs) => {
                let graphs: BTreeMap<String, serde_json::Value> =
                    serde_json::from_value(graphs.take()).map_err(crate::FormatError::Syntax)?;
                for graph in graphs.into_values() {
                    library.insert(Graph::from_value(graph)?);
                }
                if let Some(environment) = file.get_mut("environment") {
                    library.environment = serde_json::from_value(environment.take())
                        .map_err(crate::FormatError::Syntax)?;
                }
            }
        }
        Ok(library)
    }

    /// The program of the graph `name`, for a host which runs it: lowers
    /// only that graph and the ones it uses. What is broken elsewhere in the
    /// library does not matter.
    pub fn program(
        &self,
        name: &str,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
    ) -> Result<ProgramId, LibraryError> {
        let mut lowered = HashMap::new();
        self.lower_graph(name, registry, programs, &mut lowered, &mut Vec::new())?;
        // A graph which is not in here is the only one left out silently.
        lowered
            .remove(name)
            .ok_or_else(|| LibraryError::Unknown(name.into()))
    }

    /// The program of what one node of the graph `name` gives, as
    /// [`Graph::lower_preview`] makes it.
    pub fn program_of(
        &self,
        name: &str,
        node: NodeId,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
        shown: impl Fn(&TypeInfo) -> bool,
    ) -> Result<ProgramId, LibraryError> {
        let graph = self
            .get(name)
            .ok_or_else(|| LibraryError::Unknown(name.into()))?;
        let (graphs, errors) = self.lower_used(name, registry, programs);
        let context = Context {
            registry,
            programs,
            graphs: &graphs,
        };
        let program = graph.lower_preview(context, node, shown);
        let program = program.map_err(|error| {
            // What is wrong with a graph it uses comes first, if that is why.
            errors
                .into_iter()
                .next()
                .unwrap_or_else(|| LibraryError::Lower {
                    graph: name.into(),
                    error,
                })
        })?;
        Ok(match programs.find(program.hash) {
            Some(id) => id,
            None => programs.add(program),
        })
    }

    /// Like [`Library::lower_into`], but a graph which is broken does not
    /// stop the others: every graph that can be lowered is, and what is
    /// wrong with the rest is returned next to them.
    pub fn lower_all(
        &self,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
    ) -> (HashMap<String, ProgramId>, Vec<LibraryError>) {
        self.lower_each(self.graphs.keys().map(String::as_str), registry, programs)
    }

    /// Like [`Library::lower_all`], but only the graphs `name` uses, and
    /// the ones those use: what it takes to lower that graph itself. An
    /// edit of `name` changes nothing about them.
    pub fn lower_used(
        &self,
        name: &str,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
    ) -> (HashMap<String, ProgramId>, Vec<LibraryError>) {
        let used = self.get(name).into_iter().flat_map(Graph::dependencies);
        self.lower_each(used, registry, programs)
    }

    fn lower_each<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
    ) -> (HashMap<String, ProgramId>, Vec<LibraryError>) {
        let mut lowered = HashMap::new();
        let mut errors = Vec::new();
        for name in names {
            let mut visiting = Vec::new();
            if let Err(error) =
                self.lower_graph(name, registry, programs, &mut lowered, &mut visiting)
                && !errors.contains(&error)
            {
                errors.push(error);
            }
        }
        (lowered, errors)
    }

    /// Lowers every graph into `programs`, each one after the graphs it uses, and
    /// returns which program belongs to which graph.
    ///
    /// A graph whose program is in `programs` already gets that one again, so
    /// lowering after an edit only adds programs for the graphs which do something
    /// else now. Moving a node around adds none.
    ///
    /// The programs from before the edit stay in `programs`. Drop them with
    /// [`ProgramSet::retain`], keeping what this returns and the programs which
    /// still have instances.
    pub fn lower_into(
        &self,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
    ) -> Result<HashMap<String, ProgramId>, LibraryError> {
        let mut lowered = HashMap::new();
        let mut visiting = Vec::new();
        for name in self.graphs.keys() {
            self.lower_graph(name, registry, programs, &mut lowered, &mut visiting)?;
        }
        Ok(lowered)
    }

    fn lower_graph(
        &self,
        name: &str,
        registry: &NodeRegistry,
        programs: &mut ProgramSet,
        lowered: &mut HashMap<String, ProgramId>,
        visiting: &mut Vec<String>,
    ) -> Result<(), LibraryError> {
        if lowered.contains_key(name) {
            return Ok(());
        }
        // A graph which is not in here is reported where it is used.
        let Some(graph) = self.graphs.get(name) else {
            return Ok(());
        };
        if visiting.iter().any(|open| open == name) {
            return Err(LibraryError::Cycle(name.into()));
        }

        visiting.push(name.into());
        for dependency in graph.dependencies() {
            self.lower_graph(dependency, registry, programs, lowered, visiting)?;
        }
        visiting.pop();

        let context = Context {
            registry,
            programs,
            graphs: lowered,
        };
        let program = graph.lower(context).map_err(|error| LibraryError::Lower {
            graph: name.into(),
            error,
        })?;
        let id = match programs.find(program.hash) {
            Some(id) => id,
            None => programs.add(program),
        };
        lowered.insert(name.into(), id);
        Ok(())
    }
}
