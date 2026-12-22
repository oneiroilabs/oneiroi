//! Saving libraries, loading them again and running what was loaded.

use std::path::PathBuf;

use oneiroi_core::{engine::Engine, node::NodeRegistry};
use oneiroi_graph::{
    FileErrorKind, FormatError, Graph, Input, Library, LibraryError, NodeKind, Value, examples,
};

/// An empty folder which is gone again after the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("oneiroi-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn registry() -> NodeRegistry {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    registry
}

#[test]
fn a_loaded_library_runs_the_same_programs_as_the_saved_one() {
    let folder = Folder::new("round-trip");
    let path = folder.0.join("palace.json");
    let palace = examples::palace();
    // Over another file, which has to be gone completely.
    examples::meadow().save(&path).unwrap();
    palace.save(&path).unwrap();
    assert_eq!(folder.files(), ["palace.json"]);

    let loaded = Library::load(&path).unwrap();
    assert_eq!(loaded, palace);

    // Equal hashes are equal programs, so every result is shared as well.
    let registry = registry();
    let mut engine = Engine::default();
    let programs = engine.programs_mut();
    let saved = palace.program("palace", &registry, programs).unwrap();
    let count = programs.len();
    assert_eq!(
        loaded.program("palace", &registry, programs).unwrap(),
        saved
    );
    assert_eq!(programs.len(), count);
}

#[test]
fn saving_which_fails_leaves_nothing_behind() {
    let folder = Folder::new("failed-save");
    // A folder can not be replaced by a file, which only shows at the end.
    let path = folder.0.join("taken");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("inside"), "kept").unwrap();
    let error = examples::palace().save(&path).unwrap_err();
    assert!(matches!(error.kind, FileErrorKind::Io(_)));
    assert_eq!(folder.files(), ["taken"]);
    assert_eq!(std::fs::read(path.join("inside")).unwrap(), b"kept");
}

#[test]
fn what_can_not_be_loaded_says_which_file_and_why() {
    let folder = Folder::new("broken-files");
    let missing = folder.0.join("missing.json");
    let error = Library::load(&missing).unwrap_err();
    assert_eq!(error.path, missing);
    assert!(
        matches!(&error.kind, FileErrorKind::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
    );

    let half = folder.0.join("half.json");
    let json = examples::palace().to_json();
    std::fs::write(&half, &json[..json.len() / 2]).unwrap();
    let error = Library::load(&half).unwrap_err();
    assert!(matches!(
        error.kind,
        FileErrorKind::Format(FormatError::Syntax(_))
    ));
    assert!(error.to_string().contains("half.json"), "{error}");
}

/// JSON has no such numbers. One of them made the whole file unreadable.
#[test]
fn numbers_json_does_not_have_survive_a_file() {
    let mut graph = Graph::new("odd");
    let node = graph.add("curve.polyline");
    let values = [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 0.1, -0.0, 3.0];
    graph
        .set(node, "points", Value::F32(values.to_vec()))
        .unwrap();
    let read = |json: &str| {
        let graph = Graph::from_json(json).unwrap();
        match graph.input_of(node, "points") {
            Some(Input::Value(Value::F32(values))) => values.clone(),
            other => panic!("{other:?}"),
        }
    };
    let bits = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&read(&graph.to_json())), bits(&values));

    // As older builds wrote it.
    let old = graph.to_json().replace("\"inf\"", "null");
    let read = read(&old);
    assert!(read[0].is_nan());
    assert_eq!(read[3..], values[3..]);
}

#[test]
fn a_node_added_to_a_loaded_graph_never_replaces_one() {
    let mut graph = Graph::new("edited by hand");
    let circle = graph.add("curve.circle");
    let json = graph.to_json().replace("\"next_id\": 1", "\"next_id\": 0");
    assert_ne!(json, graph.to_json());

    let mut graph = Graph::from_json(&json).unwrap();
    let added = graph.add("curve.sweep");
    assert_ne!(added, circle);
    assert_eq!(
        graph.node(circle).unwrap().kind,
        NodeKind::Node("curve.circle".into())
    );
}

#[test]
fn the_program_of_a_graph_needs_only_the_graphs_it_uses() {
    let mut library = examples::palace();
    let mut broken = Graph::new("broken");
    let node = broken.add("someone_elses.node");
    broken.add_output("out", node, "out").unwrap();
    library.insert(broken);

    let registry = registry();
    let mut engine = Engine::default();
    let programs = engine.programs_mut();
    library.program("window", &registry, programs).unwrap();
    let whole = {
        let mut engine = Engine::default();
        let programs = engine.programs_mut();
        library.program("palace", &registry, programs).unwrap();
        programs.len()
    };
    assert!(programs.len() < whole, "{} of {whole}", programs.len());

    assert!(matches!(
        library.program("broken", &registry, programs),
        Err(LibraryError::Lower { graph, .. }) if graph == "broken"
    ));
    assert_eq!(
        library.program("no such graph", &registry, programs),
        Err(LibraryError::Unknown("no such graph".into()))
    );
}
