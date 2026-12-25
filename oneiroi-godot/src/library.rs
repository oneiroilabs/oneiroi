//! Files with graphs, as resources of Godot.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

use godot::{
    classes::{
        FileAccess, IResourceFormatLoader, IResourceFormatSaver, ResourceFormatLoader,
        ResourceFormatSaver, ResourceLoader, ResourceSaver, file_access::ModeFlags,
    },
    global::Error,
    prelude::*,
};
use oneiroi::{
    graph::{Graph, Library, NodeId},
    node::NodeRegistry,
    nodes::meta::Quantity,
    program::{Program, ProgramId, ProgramSet},
};
use oneiroi_document::{Document, Host, NEW_PORT, PortView, Target};

use crate::param::Param;

/// What files of graphs end with in Godot. In them is the same as in every other
/// file our editor saves.
const EXTENSION: &str = "oni";

/// Graphs by their names, which can use each other: a file as the Oneiroi editor
/// saves it.
#[derive(GodotClass)]
#[class(tool, init, base=Resource)]
pub struct OneiroiLibrary {
    base: Base<Resource>,
    library: Library,
    /// Another one for every change.
    #[init(val = 1)]
    revision: u64,
    /// The graphs somebody asked for.
    faces: Mutex<HashMap<String, Arc<Face>>>,
    /// The node of a graph which the editor shows in place of all of it. It is not saved,
    /// and a game never has one.
    preview: Option<(String, NodeId)>,
    /// All of it as text: how it is saved within a scene, and what is taken over when
    /// Godot loads its file again.
    #[var(get = to_json, set = set_json, usage_flags = [STORAGE])]
    json: PhantomVar<GString>,
}

/// What can be seen of a graph from outside.
#[derive(PartialEq)]
pub struct Face {
    /// The name of the graph, also if none was asked for.
    pub graph: String,
    pub params: Vec<Param>,
}

impl Face {
    /// The one of the open graph.
    pub fn of<H: Host>(document: &Document<H>) -> Self {
        let input = document.graph().input_node();
        let ports = input.and_then(|input| document.view(input));
        let ports = ports.into_iter().flat_map(|view| &view.outputs);
        let param = |port: &PortView| {
            let fields = document.fields(&Target::Param(port.name.clone()));
            let quantity = fields.map_or(Quantity::Number, |fields| fields.quantity);
            Param::new(PortView {
                quantity,
                ..port.clone()
            })
        };
        Self {
            graph: document.current().into(),
            params: ports
                .filter(|port| port.name != NEW_PORT)
                .filter_map(param)
                .collect(),
        }
    }
}

/// Runs nothing: what a graph makes is shown by the nodes of the scene.
#[derive(Default)]
pub struct Nobody(ProgramSet);

impl Host for Nobody {
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R {
        read(&self.0)
    }

    fn programs_mut<R>(&mut self, write: impl FnOnce(&mut ProgramSet) -> R) -> R {
        write(&mut self.0)
    }

    fn show(&mut self, _: Option<Program>, _: impl Iterator<Item = ProgramId>, _: &NodeRegistry) {}

    fn draws_places(&self) -> bool {
        true
    }
}

#[godot_api]
impl OneiroiLibrary {
    /// The names of its graphs.
    #[func]
    fn graphs(&self) -> PackedStringArray {
        self.library
            .iter()
            .map(|graph| GString::from(&graph.name))
            .collect()
    }

    #[func]
    fn to_json(&self) -> GString {
        GString::from(&self.library.to_json())
    }

    /// Takes over the graphs of a file of the editor. What is broken changes nothing.
    #[func]
    fn set_json(&mut self, json: GString) {
        match Library::from_json(&json.to_string()) {
            Ok(library) => self.replace(library),
            Err(error) => godot_error!("oneiroi: {error}"),
        }
    }
}

impl OneiroiLibrary {
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// What is in its file.
    pub fn text(&self) -> GString {
        self.to_json()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set_preview(&mut self, preview: Option<(String, NodeId)>) {
        if self.preview != preview {
            self.preview = preview;
            self.revision += 1;
            self.base_mut().emit_changed();
        }
    }

    /// The only node of the graph `name` to show.
    pub fn preview_of(&self, name: &str) -> Option<NodeId> {
        let (graph, node) = self.preview.as_ref()?;
        let there = self.library.get(graph)?.node(*node).is_some();
        (graph == name && there).then_some(*node)
    }

    /// Everybody who shows one of its graphs follows.
    pub fn replace(&mut self, library: Library) {
        if self.library == library {
            return;
        }
        self.faces.get_mut().unwrap().clear();
        self.put(library);
    }

    /// [`OneiroiLibrary::replace`] after an edit of the graph which is open in
    /// `document`. What is seen of the others follows only from what is seen of that one
    /// and from which use which. While that stays, as in most drags, nothing of it is
    /// worked out again.
    pub fn follow<H: Host>(&mut self, document: &Document<H>) {
        if self.library == *document.library() {
            return;
        }
        let face = Face::of(document);
        let uses = |library: &Library| -> Vec<(String, BTreeSet<String>)> {
            let of = |graph: &Graph| graph.dependencies().map(str::to_string).collect();
            let graphs = library.iter();
            graphs
                .map(|graph| (graph.name.clone(), of(graph)))
                .collect()
        };
        let same = uses(&self.library) == uses(document.library());
        let faces = self.faces.get_mut().unwrap();
        // Also under no name, if it is the first which no other uses.
        let mut before = faces.values().filter(|before| before.graph == face.graph);
        if !same || before.next().is_none_or(|before| **before != face) {
            let unnamed = faces.get("");
            let first = same && unnamed.is_some_and(|before| before.graph == face.graph);
            let face = Arc::new(face);
            faces.clear();
            if first {
                faces.insert(String::new(), face.clone());
            }
            faces.insert(face.graph.clone(), face);
        }
        self.put(document.library().clone());
    }

    fn put(&mut self, library: Library) {
        self.library = library;
        self.revision += 1;
        self.base_mut().emit_changed();
    }

    /// The graph `name`, or without a name one no other graph uses. `None` if there
    /// is no such graph.
    pub fn face(&self, name: &str) -> Option<Arc<Face>> {
        let there = match name {
            "" => !self.library.is_empty(),
            name => self.library.get(name).is_some(),
        };
        if !there {
            return None;
        }
        let mut faces = self.faces.lock().unwrap();
        let face = faces.entry(name.into()).or_insert_with(|| {
            let document = Document::new(self.library.clone(), name, Nobody::default());
            Arc::new(Face::of(&document))
        });
        Some(face.clone())
    }
}

#[derive(GodotClass)]
#[class(tool, init, base=ResourceFormatLoader)]
struct OneiroiLibraryLoader {
    base: Base<ResourceFormatLoader>,
}

fn is_ours(path: &GString) -> bool {
    path.get_extension().to_lower() == EXTENSION
}

#[godot_api]
impl IResourceFormatLoader for OneiroiLibraryLoader {
    fn get_recognized_extensions(&self) -> PackedStringArray {
        PackedStringArray::from([GString::from(EXTENSION)])
    }

    fn handles_type(&self, ty: StringName) -> bool {
        ty == "OneiroiLibrary"
    }

    fn get_resource_type(&self, path: GString) -> GString {
        match is_ours(&path) {
            true => "OneiroiLibrary".into(),
            false => GString::new(),
        }
    }

    fn load(&self, path: GString, _: GString, _: bool, _: i32) -> Variant {
        let text = FileAccess::get_file_as_string(&path);
        if text.is_empty() {
            let error = match FileAccess::get_open_error() {
                Error::OK => Error::ERR_FILE_CORRUPT,
                error => error,
            };
            return error.to_variant();
        }
        match Library::from_json(&text.to_string()) {
            Ok(library) => {
                let mut resource = OneiroiLibrary::new_gd();
                resource.bind_mut().library = library;
                resource.to_variant()
            }
            Err(error) => {
                godot_error!("oneiroi: {path}: {error}");
                Error::ERR_FILE_CORRUPT.to_variant()
            }
        }
    }
}

#[derive(GodotClass)]
#[class(tool, init, base=ResourceFormatSaver)]
struct OneiroiLibrarySaver {
    base: Base<ResourceFormatSaver>,
}

#[godot_api]
impl IResourceFormatSaver for OneiroiLibrarySaver {
    fn recognize(&self, resource: Option<Gd<Resource>>) -> bool {
        resource.is_some_and(|resource| resource.is_class("OneiroiLibrary"))
    }

    fn get_recognized_extensions(&self, resource: Option<Gd<Resource>>) -> PackedStringArray {
        match self.recognize(resource) {
            true => PackedStringArray::from([GString::from(EXTENSION)]),
            false => PackedStringArray::new(),
        }
    }

    fn save(&mut self, resource: Option<Gd<Resource>>, path: GString, _: u32) -> Error {
        let library = resource.and_then(|resource| resource.try_cast::<OneiroiLibrary>().ok());
        let Some(library) = library else {
            return Error::ERR_INVALID_PARAMETER;
        };
        // Godot writes next to the file and renames it with this mode.
        let Some(mut file) = FileAccess::open(&path, ModeFlags::WRITE) else {
            return FileAccess::get_open_error();
        };
        match file.store_string(&library.bind().to_json()) {
            true => Error::OK,
            false => file.get_error(),
        }
    }
}

/// What reads and writes the files, while the plugin is loaded.
pub struct Formats {
    loader: Gd<OneiroiLibraryLoader>,
    saver: Gd<OneiroiLibrarySaver>,
}

impl Formats {
    pub fn register() -> Self {
        let (loader, saver) = (
            OneiroiLibraryLoader::new_gd(),
            OneiroiLibrarySaver::new_gd(),
        );
        ResourceLoader::singleton().add_resource_format_loader(&loader);
        // Before the one which saves any resource as `.tres`.
        ResourceSaver::singleton()
            .add_resource_format_saver_ex(&saver)
            .at_front(true)
            .done();
        Self { loader, saver }
    }

    pub fn unregister(self) {
        ResourceLoader::singleton().remove_resource_format_loader(&self.loader);
        ResourceSaver::singleton().remove_resource_format_saver(&self.saver);
    }
}
