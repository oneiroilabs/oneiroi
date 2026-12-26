use std::collections::HashMap;

use glam::Vec3;
use oneiroi_core::{
    engine::{Engine, Instance},
    key::ContentKey,
    node::{Cardinality, NodeRegistry},
    program::{BuildError, ProgramBuilder, ProgramId},
};
use oneiroi_graph::{
    About, Context, EditError, EnvironmentImage, FormatError, Graph, GraphParam, Inline, Input,
    JOINED, Library, LibraryError, LowerErrorKind, NodeId, NodeKind, Note, Value, examples,
};
use oneiroi_nodes::{
    curve::{ControlPoint, NURBS, Pose, nurbs::clamped_uniform_knots, swept},
    primitive::CIRCLE,
    surface,
};

const POINTS: [[f32; 4]; 5] = [
    [0., 0., 0., 1.],
    [1., 2., 0., 1.],
    [2., 0., 1., 1.],
    [3., 2., 0., 1.],
    [4., 0., -1., 1.],
];

fn registry() -> NodeRegistry {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    registry
}

struct Nodes {
    curve: NodeId,
    circle: NodeId,
    sweep: NodeId,
    mesh: NodeId,
}

/// A circle swept along a curve and turned into a mesh, with the radius
/// exposed.
fn tube() -> (Graph, Nodes) {
    let mut graph = Graph::new("tube");
    let curve = graph.add("curve.nurbs");
    graph
        .set(curve, "points", Value::F32(POINTS.as_flattened().to_vec()))
        .unwrap();
    graph
        .set(curve, "knots", Value::F32(clamped_uniform_knots(5)))
        .unwrap();

    let circle = graph.add("curve.circle");
    graph
        .expose(circle, "radius", "radius", Some(0.25.into()))
        .unwrap();

    let sweep = graph.add("curve.sweep");
    graph.connect(curve, "segments", sweep, "spine").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();

    let mesh = graph.add("surface.mesh");
    graph.connect(sweep, "surface", mesh, "surface").unwrap();
    graph.set(mesh, "tolerance", 0.01f32).unwrap();

    graph.add_output("positions", mesh, "positions").unwrap();
    graph.add_output("indices", mesh, "indices").unwrap();
    graph.display = Some(mesh);
    (
        graph,
        Nodes {
            curve,
            circle,
            sweep,
            mesh,
        },
    )
}

fn lower(graph: &Graph, engine: &mut Engine) -> ProgramId {
    let program = graph
        .lower(Context {
            registry: &registry(),
            programs: engine.programs(),
            graphs: &HashMap::new(),
        })
        .unwrap();
    engine.add_program(program)
}

fn error(graph: &Graph) -> (Option<NodeId>, Option<String>, LowerErrorKind) {
    let error = graph
        .lower(Context {
            registry: &registry(),
            programs: Engine::default().programs(),
            graphs: &HashMap::new(),
        })
        .unwrap_err();
    (error.node, error.port, error.kind)
}

#[test]
fn a_graph_runs_like_the_program_written_by_hand() {
    let mut engine = Engine::default();
    let (graph, _) = tube();
    let lowered = lower(&graph, &mut engine);

    let mut b = ProgramBuilder::new("by hand");
    let points = b.constant(&POINTS.map(ControlPoint::from));
    let knots = b.constant(&clamped_uniform_knots(5));
    let radius = b.param_one_of::<f32>("radius", 0.25);
    let tolerance = b.constant::<f32>(&[0.01]);
    let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
    let circle = b.node(&CIRCLE, &[radius]).unwrap()[0];
    let surface = swept(&mut b, &registry(), spine, circle).unwrap();
    let mesh = surface::mesh(&mut b, &registry(), surface, tolerance).unwrap();
    b.output("positions", mesh[0].1);
    let by_hand = engine.add_program(b.finish());

    let mut a = engine.instantiate(lowered);
    let mut b = engine.instantiate(by_hand);
    // The same nodes on the same values are the same work.
    assert_eq!(engine.evaluate([&mut a]), 4);
    assert_eq!(engine.evaluate([&mut b]), 0);
    assert_eq!(
        engine.output_key(&a, "positions"),
        engine.output_key(&b, "positions")
    );

    assert!(!engine.read::<Vec3>(&a, "positions").unwrap().is_empty());

    engine.set_param(&mut a, "radius", &[0.5f32]).unwrap();
    assert_eq!(engine.evaluate([&mut a]), 3);
}

#[test]
fn a_graph_survives_its_file() {
    let (mut graph, nodes) = tube();
    graph.node_mut(nodes.sweep).unwrap().meta.position = [320.0, 40.0];
    graph.node_mut(nodes.sweep).unwrap().meta.comment = Some("the mesh".into());
    // This build has never heard of this node.
    let unknown = graph.add("someone_elses.node");
    graph
        .connect(nodes.curve, "segments", unknown, "curve")
        .unwrap();

    let json = graph.to_json();
    assert_eq!(Graph::from_json(&json).unwrap(), graph);
    assert!(json.contains("\"someone_elses.node\""));

    // Nothing reads the unknown node, so the graph still works.
    lower(&Graph::from_json(&json).unwrap(), &mut Engine::default());

    let newer = json.replacen("\"version\": 2", "\"version\": 3", 1);
    assert!(matches!(
        Graph::from_json(&newer),
        Err(FormatError::Version(3))
    ));
    assert!(matches!(Graph::from_json("{"), Err(FormatError::Syntax(_))));
}

fn hash(graph: &Graph, engine: &mut Engine) -> u64 {
    let id = lower(graph, engine);
    engine.programs().get(id).hash
}

#[test]
fn metadata_does_not_change_the_program() {
    let mut engine = Engine::default();
    let (mut graph, nodes) = tube();
    let before = hash(&graph, &mut engine);

    let meta = &mut graph.node_mut(nodes.circle).unwrap().meta;
    meta.position = [10.0, 20.0];
    meta.name = Some("Profile".into());
    meta.set_input_note(
        "radius",
        Note {
            label: Some("Thickness".into()),
            doc: Some("How thick the tube is.".into()),
        },
    );
    graph.display = Some(nodes.circle);
    graph.about.doc = Some("A tube along a curve.".into());
    graph.about.set_param_note(
        "radius",
        Note {
            label: None,
            doc: Some("Half the thickness.".into()),
        },
    );
    let moved = hash(&graph, &mut engine);
    assert_eq!(before, moved);

    graph.set(nodes.mesh, "tolerance", 0.02f32).unwrap();
    let changed = hash(&graph, &mut engine);
    assert_ne!(before, changed);
}

#[test]
fn a_node_can_be_previewed_on_its_own() {
    let (graph, nodes) = tube();
    let mut engine = Engine::default();
    let program = graph
        .lower_node(
            Context {
                registry: &registry(),
                programs: engine.programs(),
                graphs: &HashMap::new(),
            },
            nodes.mesh,
        )
        .unwrap();

    let names: Vec<_> = program.outputs.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["positions", "normals", "uvs", "indices"]);

    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    assert!(
        !engine
            .read::<Vec3>(&instance, "normals")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn graphs_use_each_other() {
    // The profile and the level of detail live in a graph of their own.
    let mut pipe = Graph::new("pipe");
    let circle = pipe.add("curve.circle");
    pipe.expose(circle, "radius", "radius", Some(0.25.into()))
        .unwrap();
    let sweep = pipe.add("curve.sweep");
    pipe.expose(sweep, "spine", "spine", None).unwrap();
    pipe.connect(circle, "circle", sweep, "profile").unwrap();
    let mesh = pipe.add("surface.mesh");
    pipe.connect(sweep, "surface", mesh, "surface").unwrap();
    pipe.set(mesh, "tolerance", 0.01f32).unwrap();
    pipe.add_output("positions", mesh, "positions").unwrap();

    let mut scene = Graph::new("scene");
    let curve = scene.add("curve.nurbs");
    scene
        .set(curve, "points", Value::F32(POINTS.as_flattened().to_vec()))
        .unwrap();
    scene
        .set(curve, "knots", Value::F32(clamped_uniform_knots(5)))
        .unwrap();
    let thin = scene.add_graph("pipe");
    scene.connect(curve, "segments", thin, "spine").unwrap();
    let thick = scene.add_graph("pipe");
    scene.connect(curve, "segments", thick, "spine").unwrap();
    scene.set(thick, "radius", 0.5f32).unwrap();
    scene.add_output("thin", thin, "positions").unwrap();
    scene.add_output("thick", thick, "positions").unwrap();
    let thick_node = thick;

    let mut library = Library::new();
    library.insert(scene);
    library.insert(pipe);

    let mut engine = Engine::default();
    let registry = registry();
    let programs = library
        .lower_into(&registry, engine.programs_mut())
        .unwrap();
    assert_eq!(engine.programs().len(), 2);

    let mut instance = engine.instantiate(programs["scene"]);
    // One curve, and a circle, a sweep and a mesh for each of the pipes.
    assert_eq!(engine.evaluate([&mut instance]), 7);
    let thin = engine.read::<Vec3>(&instance, "thin").unwrap();
    let thick = engine.read::<Vec3>(&instance, "thick").unwrap();
    // The thicker one bends more around, so it needs more of the same
    // tolerance.
    assert!(thin.len() < thick.len());

    // Lowering again without a change adds nothing, an edit adds only the
    // graphs which do something else now.
    let again = library
        .lower_into(&registry, engine.programs_mut())
        .unwrap();
    assert_eq!(again, programs);
    assert_eq!(engine.programs().len(), 2);

    let scene = library.get_mut("scene").unwrap();
    scene.set(thick_node, "radius", 0.75f32).unwrap();
    let edited = library
        .lower_into(&registry, engine.programs_mut())
        .unwrap();
    assert_eq!(edited["pipe"], programs["pipe"]);
    assert_ne!(edited["scene"], programs["scene"]);
    assert_eq!(engine.programs().len(), 3);

    // The scene of before the edit is of no use anymore.
    assert_eq!(engine.programs_mut().retain(edited.values().copied()), 1);
    assert!(!engine.programs().contains(programs["scene"]));
    assert!(engine.programs().contains(edited["pipe"]));
}

#[test]
fn a_broken_graph_does_not_stop_the_others() {
    let (tube, _) = tube();
    let mut broken = Graph::new("broken");
    let node = broken.add("someone_elses.node");
    broken.add_output("out", node, "out").unwrap();
    let mut user = Graph::new("user of broken");
    let used = user.add_graph("broken");
    user.add_output("out", used, "out").unwrap();

    let mut library = Library::new();
    library.insert(tube);
    library.insert(broken);
    library.insert(user);
    assert!(library.uses("user of broken", "broken") && !library.uses("broken", "tube"));
    assert!(library.uses("tube", "tube"));

    let mut engine = Engine::default();
    let (programs, errors) = library.lower_all(&registry(), engine.programs_mut());
    assert_eq!(programs.keys().collect::<Vec<_>>(), ["tube"]);
    // What is wrong is said once, for the graph it is wrong in.
    assert!(matches!(
        &errors[..],
        [LibraryError::Lower { graph, .. }] if graph == "broken"
    ));

    // A library survives its file, and so does a file of a single graph.
    assert_eq!(Library::from_json(&library.to_json()).unwrap(), library);
    let single = Library::from_json(&library.get("tube").unwrap().to_json()).unwrap();
    assert_eq!(single.len(), 1);
}

/// A tube along a curve, moved by its parameter `offset`.
fn moved_tube() -> Graph {
    let mut graph = Graph::new("moved tube");
    let curve = graph.add("curve.nurbs");
    graph
        .set(curve, "points", Value::F32(POINTS.as_flattened().to_vec()))
        .unwrap();
    graph
        .set(curve, "knots", Value::F32(clamped_uniform_knots(5)))
        .unwrap();
    let moved = graph.add("curve.translate");
    graph.connect(curve, "segments", moved, "segments").unwrap();
    graph.expose(moved, "offset", "offset", None).unwrap();
    let circle = graph.add("curve.circle");
    graph
        .expose(circle, "radius", "radius", Some(0.2.into()))
        .unwrap();
    let sweep = graph.add("curve.sweep");
    graph.connect(moved, "segments", sweep, "spine").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();
    // Open, so that every patch is one along the curve.
    graph.set(sweep, "ends", 1u32).unwrap();
    graph.add_output("surface", sweep, "surface").unwrap();
    graph
}

/// The moved tube once for each of three offsets.
fn row_of_tubes() -> (Graph, NodeId, NodeId) {
    let mut graph = Graph::new("row");
    let offsets = graph.add("value.vec3");
    graph
        .set(
            offsets,
            "values",
            Value::F32(vec![0., 0., 0., 3., 0., 0., 6., 0., 0.]),
        )
        .unwrap();
    let tubes = graph.add_graph("moved tube");
    graph.connect(offsets, "values", tubes, "offset").unwrap();
    assert!(graph.set_each(tubes, "offset", true));
    graph.add_output("surface", tubes, "surface").unwrap();
    (graph, offsets, tubes)
}

#[test]
fn a_graph_can_run_for_each_element() {
    let (row, offsets, tubes) = row_of_tubes();
    let mut library = Library::new();
    library.insert(moved_tube());
    library.insert(row.clone());

    let mut engine = Engine::default();
    let registry = registry();
    let programs = library
        .lower_into(&registry, engine.programs_mut())
        .unwrap();
    let mut instance = engine.instantiate(programs["row"]);
    engine.evaluate([&mut instance]);

    // Three tubes of two segments each, one after the other, and each
    // moved by its own offset.
    let patches = engine
        .read::<oneiroi_nodes::curve::TubePatch>(&instance, "surface")
        .unwrap();
    assert_eq!(patches.len(), 3 * 2);
    use oneiroi_nodes::surface::Surface;
    let start = |patch: usize| patches[patch].point(0.0, 0.0).0;
    assert!((start(2) - start(0) - Vec3::new(3.0, 0.0, 0.0)).length() < 1e-4);
    assert!((start(4) - start(0) - Vec3::new(6.0, 0.0, 0.0)).length() < 1e-4);
    assert!(engine.overflows().is_empty());

    // It survives its file.
    assert_eq!(Graph::from_json(&row.to_json()).unwrap(), row);
    assert!(row.to_json().contains("\"each\": true"));

    // Only a graph can run for each element, and of one input only.
    let mut broken = row.clone();
    let circle = broken.add("curve.circle");
    let numbers = broken.add("value.f32");
    broken.connect(numbers, "values", circle, "radius").unwrap();
    assert!(broken.set_each(circle, "radius", true));
    broken.add_output("circle", circle, "circle").unwrap();
    let error = |graph: Graph| {
        let mut library = Library::new();
        library.insert(moved_tube());
        library.insert(graph);
        match library.lower_into(&registry, Engine::default().programs_mut()) {
            Err(LibraryError::Lower { error, .. }) => error.kind,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(error(broken), LowerErrorKind::EachOnNode);

    let mut broken = row.clone();
    let numbers = broken.add("value.f32");
    broken.connect(numbers, "values", tubes, "radius").unwrap();
    assert!(broken.set_each(tubes, "radius", true));
    assert_eq!(error(broken), LowerErrorKind::EachTwice);

    // Only a link can be for each element.
    let mut graph = row.clone();
    assert!(!graph.set_each(offsets, "values", true));
}

#[test]
fn graphs_can_not_use_themselves() {
    let mut a = Graph::new("a");
    a.add_graph("b");
    let mut b = Graph::new("b");
    b.add_graph("a");
    let mut library = Library::new();
    library.insert(a);
    library.insert(b);

    let error = library
        .lower_into(&registry(), Engine::default().programs_mut())
        .unwrap_err();
    assert!(matches!(error, LibraryError::Cycle(_)));
}

#[test]
fn editing_keeps_the_graph_consistent() {
    let (mut graph, nodes) = tube();
    assert_eq!(
        graph.connect(nodes.mesh, "positions", nodes.curve, "points"),
        Err(EditError::Cycle)
    );
    assert_eq!(
        graph.connect(nodes.sweep, "surface", nodes.sweep, "spine"),
        Err(EditError::Cycle)
    );
    assert_eq!(
        graph.add_output("positions", nodes.mesh, "normals"),
        Err(EditError::DuplicateOutput("positions".into()))
    );

    // Removing a node takes its links and outputs with it.
    graph.remove_node(nodes.circle).unwrap();
    assert!(
        !graph
            .node(nodes.sweep)
            .unwrap()
            .inputs
            .contains_key("profile")
    );
    graph.remove_node(nodes.sweep).unwrap();
    assert!(
        !graph
            .node(nodes.mesh)
            .unwrap()
            .inputs
            .contains_key("surface")
    );
    graph.remove_node(nodes.mesh).unwrap();
    assert!(graph.outputs().is_empty());
    assert_eq!(graph.display, None);

    // Ids are never handed out twice.
    let new = graph.add("curve.circle");
    assert!(new != nodes.circle && new != nodes.sweep);
}

#[test]
fn broken_graphs_say_where_they_are_broken() {
    let (graph, nodes) = tube();

    // Nothing connected where only a link can tell the type.
    let mut broken = graph.clone();
    broken.reset(nodes.sweep, "profile");
    assert_eq!(
        error(&broken),
        (
            Some(nodes.sweep),
            Some("profile".into()),
            LowerErrorKind::NeedsLink
        )
    );

    // Nothing connected where the port has no default.
    let mut broken = graph.clone();
    broken.reset(nodes.sweep, "spine");
    assert_eq!(
        error(&broken),
        (
            Some(nodes.sweep),
            Some("spine".into()),
            LowerErrorKind::NeedsLink
        )
    );
    // An optional input is fine without, like the scale of the sweep: it
    // gets no elements, which keeps the profile as it is.
    assert!(
        !graph
            .node(nodes.sweep)
            .unwrap()
            .inputs
            .contains_key("scale")
    );
    graph
        .lower(Context {
            registry: &registry(),
            programs: Engine::default().programs(),
            graphs: &HashMap::new(),
        })
        .unwrap();

    // A curve is a profile, a list of numbers is not.
    let mut broken = graph.clone();
    let knots = broken.add("curve.circle");
    broken
        .connect(knots, "circle", nodes.curve, "knots")
        .unwrap();
    let (node, port, kind) = error(&broken);
    assert_eq!((node, port.as_deref()), (Some(nodes.curve), Some("knots")));
    assert!(matches!(
        kind,
        LowerErrorKind::Build(BuildError::Type { .. })
    ));

    let mut broken = graph.clone();
    broken
        .connect(nodes.sweep, "surface", nodes.sweep, "profile")
        .unwrap_err();
    let frames = broken.add("curve.sample");
    broken
        .connect(nodes.curve, "segments", frames, "segments")
        .unwrap();
    broken
        .connect(frames, "frames", nodes.sweep, "profile")
        .unwrap();
    let (node, port, kind) = error(&broken);
    assert_eq!(
        (node, port.as_deref()),
        (Some(nodes.sweep), Some("profile"))
    );
    assert!(matches!(
        kind,
        LowerErrorKind::Build(BuildError::Trait { .. })
    ));

    // Values have to be whole elements of the right kind of number.
    let mut broken = graph.clone();
    broken.set(nodes.mesh, "tolerance", 6u32).unwrap();
    assert_eq!(error(&broken).2, LowerErrorKind::Value { expected: "f32" });
    let mut broken = graph.clone();
    broken
        .set(nodes.curve, "points", Value::F32(vec![1.0; 7]))
        .unwrap();
    assert_eq!(
        error(&broken).2,
        LowerErrorKind::Value {
            expected: "control_point"
        }
    );

    // A port of a single value takes no list.
    let mut broken = graph.clone();
    broken
        .set(nodes.mesh, "tolerance", Value::F32(vec![0.1, 0.2]))
        .unwrap();
    assert_eq!(
        error(&broken),
        (
            Some(nodes.mesh),
            Some("tolerance".into()),
            LowerErrorKind::NotOne
        )
    );

    let mut broken = graph.clone();
    broken.set(nodes.sweep, "nope", 1u32).unwrap();
    assert_eq!(
        error(&broken),
        (
            Some(nodes.sweep),
            Some("nope".into()),
            LowerErrorKind::UnknownInput
        )
    );

    let mut broken = graph.clone();
    broken
        .connect(nodes.curve, "nope", nodes.sweep, "spine")
        .unwrap();
    assert!(matches!(
        error(&broken).2,
        LowerErrorKind::UnknownOutput { .. }
    ));

    let mut broken = graph.clone();
    let frames = broken.add("curve.sample");
    // The parameter has the type of the radius it was linked to first.
    broken.expose(frames, "segments", "radius", None).unwrap();
    broken.add_output("frames", frames, "frames").unwrap();
    let (node, port, kind) = error(&broken);
    assert_eq!((node, port.as_deref()), (Some(frames), Some("segments")));
    assert!(
        matches!(kind, LowerErrorKind::Build(BuildError::Type { .. })),
        "{kind:?}"
    );

    // A parameter nothing tells the type of can not be taken.
    let mut broken = graph.clone();
    broken
        .add_param(oneiroi_graph::GraphParam::new("anything"))
        .unwrap();
    let input = broken.input_node().unwrap();
    broken
        .connect(input, "anything", nodes.sweep, "profile")
        .unwrap();
    assert_eq!(
        error(&broken).2,
        LowerErrorKind::ParamType("anything".into())
    );

    let mut broken = graph.clone();
    let unknown = broken.add("someone_elses.node");
    broken
        .connect(unknown, "curve", nodes.sweep, "spine")
        .unwrap();
    assert_eq!(
        error(&broken),
        (
            Some(unknown),
            None,
            LowerErrorKind::UnknownNode("someone_elses.node".into())
        )
    );

    let mut broken = graph.clone();
    let pipe = broken.add_graph("pipe");
    broken
        .connect(pipe, "positions", nodes.sweep, "spine")
        .unwrap();
    assert_eq!(
        error(&broken).2,
        LowerErrorKind::UnknownGraph("pipe".into())
    );

    // A file can hold what editing would not allow.
    let json = graph.to_json();
    let mut broken: serde_json::Value = serde_json::from_str(&json).unwrap();
    let id = |node: NodeId| node.raw().to_string();
    broken["nodes"][id(nodes.curve)]["inputs"]["points"] =
        serde_json::json!({ "link": { "node": nodes.mesh.raw(), "output": "positions" } });
    let broken = Graph::from_json(&broken.to_string()).unwrap();
    assert_eq!(error(&broken).2, LowerErrorKind::Cycle);

    let mut broken: serde_json::Value = serde_json::from_str(&json).unwrap();
    broken["nodes"][id(nodes.sweep)]["inputs"]["spine"] =
        serde_json::json!({ "link": { "node": 99, "output": "segments" } });
    let broken = Graph::from_json(&broken.to_string()).unwrap();
    assert!(matches!(error(&broken).2, LowerErrorKind::MissingNode(_)));
}

#[test]
fn inputs_exposed_under_one_name_are_one_parameter() {
    let mut graph = Graph::new("rings");
    let a = graph.add("curve.circle");
    let b = graph.add("curve.circle");
    graph.expose(a, "radius", "size", Some(2.0.into())).unwrap();
    graph.expose(b, "radius", "size", None).unwrap();
    graph.add_output("a", a, "circle").unwrap();
    graph.add_output("b", b, "circle").unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    assert_eq!(engine.programs().get(id).params.len(), 1);

    let mut instance = engine.instantiate(id);
    // Both circles are the same one.
    assert_eq!(engine.evaluate([&mut instance]), 1);
    assert_eq!(
        engine.output_key(&instance, "a"),
        engine.output_key(&instance, "b")
    );
    assert_eq!(graph.exposed_as(a, "radius"), Some("size"));
    assert_eq!(graph.params().len(), 1);
}

#[test]
fn exposed_inputs_keep_what_they_carry() {
    let (mut graph, nodes) = tube();
    graph.expose(nodes.curve, "points", "points", None).unwrap();
    graph
        .expose(nodes.mesh, "tolerance", "tolerance", None)
        .unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let program = engine.programs().get(id);
    // The points of the curve are a list, and the tolerance is a single
    // number.
    let names: Vec<_> = program.visible_params().map(|p| p.name.as_str()).collect();
    // In the order they were made.
    assert_eq!(names, ["radius", "points", "tolerance"]);
    assert_eq!(program.params.len(), 3);
    let cardinality = |name: &str| {
        let param = program.params.iter().find(|p| p.name == name).unwrap();
        program.slot(param.slot).cardinality
    };
    assert_eq!(cardinality("points"), Cardinality::Many);
    assert_eq!(cardinality("tolerance"), Cardinality::One);

    // A graph used as a node shows only those three.
    let mut outer = Graph::new("outer");
    let tube = outer.add_graph("tube");
    outer
        .set(tube, "points#groups", Value::U32(vec![0, 5]))
        .unwrap();
    outer.add_output("positions", tube, "positions").unwrap();
    let graphs = HashMap::from([("tube".to_string(), id)]);
    let error = outer
        .lower(Context {
            registry: &registry(),
            programs: engine.programs(),
            graphs: &graphs,
        })
        .unwrap_err();
    assert_eq!(error.kind, LowerErrorKind::UnknownInput);
}

#[test]
fn notes_survive_the_file_and_empty_ones_are_left_out() {
    let (mut graph, nodes) = tube();
    let empty = graph.to_json();
    assert!(!empty.contains("\"about\"") && !empty.contains("\"inputs\": {}"));

    let meta = &mut graph.node_mut(nodes.sweep).unwrap().meta;
    meta.set_output_note(
        "surface",
        Note {
            label: Some("Tube".into()),
            doc: None,
        },
    );
    meta.set_input_note("spine", Note::default());
    assert!(meta.inputs.is_empty(), "an empty note is no note");
    graph.about.doc = Some("A *tube*.".into());
    graph.about.set_output_note(
        "mesh",
        Note {
            label: None,
            doc: Some("Triangles of it.".into()),
        },
    );

    let json = graph.to_json();
    assert_eq!(Graph::from_json(&json).unwrap(), graph);
    // Files of before have none of it, and still load.
    assert_eq!(Graph::from_json(&empty).unwrap().about, About::default());

    graph.about.set_output_note("mesh", Note::default());
    graph.about.doc = None;
    assert!(graph.about.is_empty());
}

#[test]
fn a_parameter_is_described_like_the_input_it_comes_from() {
    let mut graph = Graph::new("g");
    let a = graph.add("value.f32");
    let b = graph.add("value.f32");
    graph.expose(b, "values", "size", None).unwrap();
    graph.expose(a, "values", "size", None).unwrap();
    assert_eq!(graph.param_source("size"), Some((a, "values")));
    assert_eq!(graph.param_source("other"), None);
}

/// Instances linked to a port which takes the shape are copied into it in
/// front of the port, and where they are taken as they are nothing is
/// copied.
#[test]
fn instances_are_copied_where_the_shape_is_needed() {
    let mut graph = Graph::new("instances");
    let curve = graph.add("curve.nurbs");
    graph
        .set(curve, "points", Value::F32(POINTS.as_flattened().to_vec()))
        .unwrap();
    let sample = graph.add("curve.sample");
    graph.set(sample, "count", 3u32).unwrap();
    graph
        .connect(curve, "segments", sample, "segments")
        .unwrap();
    let placed = graph.add("instance.on_points");
    graph.connect(sample, "frames", placed, "points").unwrap();
    graph.connect(curve, "segments", placed, "shape").unwrap();
    // Instances of instances stay instances.
    let moved = graph.add("instance.transform");
    graph.connect(placed, "instances", moved, "shape").unwrap();
    // Translate takes curves, so these are copied.
    let translate = graph.add("curve.translate");
    graph
        .connect(moved, "instances", translate, "segments")
        .unwrap();
    graph.add_output("segments", translate, "segments").unwrap();
    graph.add_output("instances", moved, "instances").unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let program = engine.programs().get(id);
    let ids: Vec<_> = program
        .ops
        .iter()
        .filter_map(|op| match op.kind {
            oneiroi_core::program::OpKind::Node(node) => Some(node.id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.iter()
            .filter(|id| id.starts_with("instance.realize"))
            .count(),
        1,
        "{ids:?}"
    );

    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let segments = POINTS.len() - 3;
    let references =
        engine.read::<oneiroi_nodes::curve::nurbs::CurveSegment>(&instance, "segments");
    assert_eq!(references.map(<[_]>::len), Some(3 * segments));
    let rows = engine.read::<oneiroi_core::types::ReferenceRow>(&instance, "instances");
    assert_eq!(rows.map(<[_]>::len), Some(3));
}

#[test]
fn circles_and_rectangles_are_curves_where_curves_are_needed() {
    use oneiroi_nodes::curve::{SweptPatch, nurbs::CurveSegment};

    // A rectangular bar bent into a ring: the circle becomes the spine,
    // the rectangle the profile, both as curves.
    let mut graph = Graph::new("ring");
    let circle = graph.add("curve.circle");
    graph.set(circle, "radius", 2.0f32).unwrap();
    let rectangle = graph.add("curve.rectangle");
    graph.set(rectangle, "width", 0.2f32).unwrap();
    graph.set(rectangle, "height", 0.1f32).unwrap();
    let sweep = graph.add("curve.sweep");
    graph.connect(circle, "circle", sweep, "spine").unwrap();
    graph
        .connect(rectangle, "rectangle", sweep, "profile")
        .unwrap();
    graph.add_output("surface", sweep, "surface").unwrap();
    // A polyline on its own, which needs nothing in between.
    let line = graph.add("curve.polyline");
    graph
        .set(
            line,
            "points",
            Value::F32(vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        )
        .unwrap();
    graph.add_output("line", line, "curve").unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let program = engine.programs().get(id);
    let conversions: Vec<_> = program
        .ops
        .iter()
        .filter_map(|op| match op.kind {
            oneiroi_core::program::OpKind::Node(node) if node.id.starts_with("curve.to_curve") => {
                Some(node.id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        conversions,
        ["curve.to_curve<circle>", "curve.to_curve<rectangle>"]
    );

    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    // 4 quarters of the ring, each swept by the 4 sides of the bar, and
    // caps which are not there: the ring is closed.
    assert_eq!(
        engine
            .read::<SweptPatch>(&instance, "surface")
            .map(<[_]>::len),
        Some(16 + 8)
    );
    let line = engine.read::<CurveSegment>(&instance, "line").unwrap();
    assert_eq!(line.len(), 1);
    assert!((line[0].length() - 1.0).abs() < 1e-5);
}

/// The length of the curve output `name` of `graph`.
fn curve_length(graph: &Graph, name: &str) -> f32 {
    let mut engine = Engine::default();
    let id = lower(graph, &mut engine);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let curve = engine
        .read::<oneiroi_nodes::curve::nurbs::CurveSegment>(&instance, name)
        .unwrap();
    curve.last().unwrap().cumulative_length()
}

#[test]
fn a_line_of_before_is_the_polyline_between_its_ends() {
    // Lines as a file of before has them: one of values, one with its end
    // linked and its start left at the default.
    let mut graph = Graph::new("lines");
    let typed = graph.add("curve.line");
    graph
        .set(typed, "start", Value::F32(vec![0.0, 1.0, 0.0]))
        .unwrap();
    graph
        .set(typed, "end", Value::F32(vec![3.0, 5.0, 0.0]))
        .unwrap();
    let end = graph.add("value.combine_xyz");
    graph.set(end, "y", 2.0f32).unwrap();
    let linked = graph.add("curve.line");
    graph.connect(end, "vectors", linked, "end").unwrap();
    graph.add_output("typed", typed, "curve").unwrap();
    graph.add_output("linked", linked, "curve").unwrap();

    let graph = Graph::from_json(&graph.to_json()).unwrap();
    let kinds = |kind: &NodeKind| graph.nodes().filter(|(_, node)| node.kind == *kind).count();
    assert_eq!(kinds(&NodeKind::Node("curve.line".into())), 0);
    assert_eq!(kinds(&NodeKind::Node("curve.polyline".into())), 2);
    // Only the linked one needs a join, with a node for its start.
    assert_eq!(kinds(&NodeKind::Join), 1);
    assert_eq!(kinds(&NodeKind::Node("value.vec3".into())), 1);
    assert_eq!(curve_length(&graph, "typed"), 5.0);
    assert_eq!(curve_length(&graph, "linked"), 2.0);
}

#[test]
fn a_file_of_before_gets_input_and_output_nodes() {
    // Format 1: the radius of two circles is exposed as one parameter.
    let json = r#"{
        "version": 1,
        "name": "old",
        "nodes": {
            "0": { "kind": { "node": "curve.circle" }, "inputs": { "radius": { "exposed": { "name": "size" } } },
                   "meta": { "position": [100.0, 50.0] } },
            "1": { "kind": { "node": "curve.circle" }, "inputs": { "radius": { "exposed": { "name": "size", "value": { "f32": [2.0] } } } } },
            "2": { "kind": { "node": "curve.line" }, "inputs": { "end": { "exposed": { "name": "end" } } } }
        },
        "next_id": 3,
        "outputs": [{ "name": "circles", "node": 0, "output": "circle" }]
    }"#;
    let graph = Graph::from_json(json).unwrap();
    let input = graph.input_node().unwrap();
    let output = graph.output_node().unwrap();
    assert_eq!((input.raw(), output.raw()), (3, 4));
    let names: Vec<_> = graph
        .params()
        .iter()
        .map(|param| param.name.as_str())
        .collect();
    assert_eq!(names, ["size", "end"]);
    assert_eq!(
        graph.param("size").unwrap().default,
        Some(Value::F32(vec![2.0]))
    );
    assert_eq!(graph.exposed_as(NodeId::from(0), "radius"), Some("size"));
    assert_eq!(graph.exposed_as(NodeId::from(1), "radius"), Some("size"));
    // Left of everything and right of it.
    assert!(graph.node(input).unwrap().meta.position[0] < 0.0);
    assert!(graph.node(output).unwrap().meta.position[0] > 100.0);
    assert_eq!(Graph::from_json(&graph.to_json()).unwrap(), graph);

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let names: Vec<_> = engine
        .programs()
        .get(id)
        .visible_params()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["size", "end"]);
}

#[test]
fn parameters_have_a_type_and_an_order_of_their_own() {
    use oneiroi_core::node::Cardinality;
    use oneiroi_graph::{GraphParam, NodeKind};

    let mut graph = Graph::new("params");
    let input = graph.add_node(NodeKind::Input);
    let circle = graph.add("curve.circle");
    // Linked to nothing, but with a type it is a parameter all the same.
    graph
        .add_param(GraphParam {
            ty: Some("u32".into()),
            cardinality: Some(Cardinality::One),
            default: Some(Value::U32(vec![7])),
            ..GraphParam::new("count")
        })
        .unwrap();
    graph.add_param(GraphParam::new("radius")).unwrap();
    assert!(graph.add_param(GraphParam::new("radius")).is_err());
    graph.connect(input, "radius", circle, "radius").unwrap();
    graph.add_output("circle", circle, "circle").unwrap();
    // Files name the cardinality `card`.
    assert!(graph.to_json().contains("\"card\": \"one\""));

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let program = engine.programs().get(id);
    let names: Vec<_> = program.visible_params().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["count", "radius"]);
    assert_eq!(program.params[0].default.as_ref(), &[7]);

    graph.move_param("radius", 0).unwrap();
    graph.rename_param("radius", "size").unwrap();
    assert!(graph.rename_param("size", "count").is_err());
    assert_eq!(graph.exposed_as(circle, "radius"), Some("size"));
    let id = lower(&graph, &mut engine);
    let names: Vec<_> = engine
        .programs()
        .get(id)
        .visible_params()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["size", "count"]);

    // Gone with its links: the circle has its own radius again.
    graph.remove_param("size").unwrap();
    assert_eq!(graph.exposed_as(circle, "radius"), None);
    assert!(graph.node(circle).unwrap().inputs.is_empty());
}

#[test]
fn the_output_node_holds_the_outputs() {
    use oneiroi_graph::{EditError, NodeKind};

    let (mut graph, nodes) = tube();
    let output = graph.add_node(NodeKind::Output);
    assert_eq!(
        graph.add_node(NodeKind::Output),
        output,
        "there is only one"
    );
    // Linking into it adds an output, linking again replaces it.
    graph
        .connect(nodes.sweep, "surface", output, "surface")
        .unwrap();
    graph
        .connect(nodes.circle, "circle", output, "surface")
        .unwrap();
    let names: Vec<_> = graph
        .outputs()
        .iter()
        .map(|output| output.name.as_str())
        .collect();
    assert_eq!(names, ["positions", "indices", "surface"]);
    assert_eq!(graph.outputs()[2].node, nodes.circle);
    assert_eq!(
        graph.connect(output, "surface", nodes.sweep, "spine"),
        Err(EditError::FromOutputNode)
    );

    graph.rename_output("surface", "profile").unwrap();
    graph.move_output("profile", 0);
    let names: Vec<_> = graph
        .outputs()
        .iter()
        .map(|output| output.name.as_str())
        .collect();
    assert_eq!(names, ["profile", "positions", "indices"]);
    graph.reset(output, "indices");

    // Previewed, it shows every output of the graph.
    let program = graph
        .lower_node(
            Context {
                registry: &registry(),
                programs: Engine::default().programs(),
                graphs: &HashMap::new(),
            },
            output,
        )
        .unwrap();
    let names: Vec<_> = program
        .outputs
        .iter()
        .map(|output| output.name.as_str())
        .collect();
    assert_eq!(names, ["profile", "positions"]);

    graph.remove_node(output);
    assert!(graph.outputs().is_empty());
}

#[test]
fn the_fence_stands() {
    use oneiroi_core::types::ReferenceRow;
    use oneiroi_nodes::curve::SweptPatch;

    let fence = oneiroi_graph::examples::fence();
    assert_eq!(Graph::from_json(&fence.to_json()).unwrap(), fence);
    let mut engine = Engine::default();
    let id = lower(&fence, &mut engine);
    let names: Vec<_> = engine
        .programs()
        .get(id)
        .visible_params()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["length", "height", "spacing"]);

    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    fn rows(engine: &Engine, instance: &oneiroi_core::engine::Instance, name: &str) -> usize {
        engine
            .read::<ReferenceRow>(instance, name)
            .map_or(0, <[_]>::len)
    }
    // A rail of 4 sides and 2 caps of 4 each, put at 3 heights; a post the
    // same, and its pointed cap, the tip of which is not there, put at
    // both ends.
    let shape = |name| {
        let (elements, _) = engine.prototype_keys(&instance, name).unwrap();
        engine
            .store()
            .read::<SweptPatch>(elements)
            .unwrap()
            .to_vec()
    };
    assert_eq!(
        (rows(&engine, &instance, "rails"), shape("rails").len()),
        (3, 4 + 8)
    );
    assert_eq!(
        (rows(&engine, &instance, "posts"), shape("posts").len()),
        (2, 4 + 8)
    );
    let tips: Vec<_> = shape("caps").iter().map(SweptPatch::kind).collect();
    assert_eq!((rows(&engine, &instance, "caps"), tips.len()), (2, 4 + 8));
    assert_eq!(
        tips.iter()
            .filter(|kind| **kind == oneiroi_nodes::curve::PatchKind::None)
            .count(),
        4
    );
    // From one spacing in to one before the end: 0.4, 0.8 up to 3.6.
    let pickets = rows(&engine, &instance, "frames");
    assert_eq!(pickets, 9);
    assert_eq!(rows(&engine, &instance, "rings"), pickets);
    assert_eq!(rows(&engine, &instance, "rods"), pickets);
    assert_eq!(rows(&engine, &instance, "spears"), pickets);
    // A ring between every two rods.
    assert_eq!(rows(&engine, &instance, "band"), pickets - 1);

    // Longer, it has more pickets of the same shape.
    engine
        .set_param(&mut instance, "length", &[8.0f32])
        .unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(rows(&engine, &instance, "frames"), 19);
}

#[test]
fn a_curve_drawn_at_an_input_is_the_node_it_would_be_linked_to() {
    let spike = Inline::new("curve.curve_2d").with("points", Value::F32(vec![0.0, 1.0, 1.0, 0.2]));
    let (mut graph, nodes) = tube();
    graph
        .set_inline(nodes.sweep, "scale", spike.clone())
        .unwrap();
    graph.add_output("surface", nodes.sweep, "surface").unwrap();
    assert_eq!(Graph::from_json(&graph.to_json()).unwrap(), graph);

    // The same curve as a node of the graph, linked.
    let (mut linked, nodes) = tube();
    let curve = linked.add("curve.curve_2d");
    linked
        .set(curve, "points", spike.inputs["points"].clone())
        .unwrap();
    linked
        .connect(curve, "curve", nodes.sweep, "scale")
        .unwrap();
    linked
        .add_output("surface", nodes.sweep, "surface")
        .unwrap();

    let mut engine = Engine::default();
    let (a, b) = (lower(&graph, &mut engine), lower(&linked, &mut engine));
    let (mut a, mut b) = (engine.instantiate(a), engine.instantiate(b));
    engine.evaluate([&mut a, &mut b]);
    assert_eq!(
        engine.output_key(&a, "surface"),
        engine.output_key(&b, "surface")
    );
    // It is a spike now, not a tube: the end of it is thinner.
    let (mut plain, _) = tube();
    plain.add_output("surface", nodes.sweep, "surface").unwrap();
    let plain = lower(&plain, &mut engine);
    let mut plain = engine.instantiate(plain);
    engine.evaluate([&mut plain]);
    assert_ne!(
        engine.output_key(&a, "surface"),
        engine.output_key(&plain, "surface")
    );

    // A node nobody knows is said to be one where it is used.
    let (mut broken, nodes) = tube();
    broken
        .set_inline(nodes.sweep, "scale", Inline::new("curve.nope"))
        .unwrap();
    assert_eq!(
        error(&broken).2,
        LowerErrorKind::UnknownNode("curve.nope".into())
    );
}

/// Where the shapes of an output of the palace are, all references to them
/// together: the lowest corner and the highest.
fn palace_extent(
    engine: &Engine,
    instance: &oneiroi_core::engine::Instance,
    name: &str,
) -> (Vec3, Vec3) {
    use oneiroi_core::types::{DataType, ReferenceRow, Similarity};
    use oneiroi_nodes::{curve::SweptPatch, nurbs_surface::NurbsPatch, surface::Surface};

    fn corners<S: Surface + DataType>(
        engine: &Engine,
        key: oneiroi_core::store::ContentKey,
    ) -> Vec<Vec3> {
        let shapes = engine.store().read::<S>(key).unwrap();
        shapes
            .iter()
            .flat_map(|shape| {
                let (low, high) = shape.extent();
                (0..8).map(move |c| {
                    Vec3::select(
                        glam::BVec3::new(c & 1 == 0, c & 2 == 0, c & 4 == 0),
                        low,
                        high,
                    )
                })
            })
            .collect()
    }
    let program = engine.programs().get(instance.program());
    let output = program
        .outputs
        .iter()
        .find(|output| output.name == name)
        .unwrap();
    let ty = program.slot(output.slot).ty.name;
    let (rows, key) = match ty.starts_with("instances") {
        true => (
            engine
                .read::<ReferenceRow>(instance, name)
                .unwrap()
                .iter()
                .map(|row| row.transform)
                .collect(),
            engine.prototype_keys(instance, name).unwrap().0,
        ),
        false => (
            vec![Similarity::IDENTITY],
            engine.output_key(instance, name).unwrap(),
        ),
    };
    let corners = match ty.contains("nurbs_patch") {
        true => corners::<NurbsPatch>(engine, key),
        false => corners::<SweptPatch>(engine, key),
    };
    let placed = rows
        .iter()
        .flat_map(|row: &Similarity| corners.iter().map(|corner| row.point(*corner)));
    placed.fold((Vec3::MAX, Vec3::MIN), |(low, high), point| {
        (low.min(point), high.max(point))
    })
}

#[test]
fn the_palace_stands() {
    use oneiroi_core::types::ReferenceRow;

    let library = oneiroi_graph::examples::palace();
    assert_eq!(Library::from_json(&library.to_json()).unwrap(), library);
    // A window is in the palace three graphs down, a ring of the roof run
    // for each level two down.
    assert!(library.uses("palace", "window") && library.uses("palace", "roof ring"));
    assert!(!library.uses("wing", "column"));

    let mut engine = Engine::default();
    let programs = library
        .lower_into(&registry(), engine.programs_mut())
        .unwrap();
    assert_eq!(programs.len(), 8);
    let mut instance = engine.instantiate(programs["palace"]);
    engine.evaluate([&mut instance]);
    assert!(engine.overflows().is_empty());
    let rows = |engine: &Engine, instance: &oneiroi_core::engine::Instance, name: &str| {
        engine
            .read::<ReferenceRow>(instance, name)
            .map_or(0, <[_]>::len)
    };

    // Three wings of five bays, a window on each of two storeys of a bay,
    // all one shape: a frame of four sides along each of its four edges,
    // and as it is closed, caps which are not there.
    assert_eq!(rows(&engine, &instance, "walls"), 3);
    assert_eq!(rows(&engine, &instance, "frames"), 3 * 5 * 2);
    assert_eq!(rows(&engine, &instance, "hoods"), 3 * 5 * 2);
    assert_eq!(rows(&engine, &instance, "pilasters"), 3 * 5);
    let (frames, _) = engine.prototype_keys(&instance, "frames").unwrap();
    let frame = engine
        .store()
        .read::<oneiroi_nodes::curve::SweptPatch>(frames)
        .unwrap();
    let sides = frame
        .iter()
        .filter(|patch| patch.kind() == oneiroi_nodes::curve::PatchKind::Side)
        .count();
    assert_eq!((frame.len(), sides), (4 * 4 + 8, 4 * 4));
    // A column of six, and a roof on each wing which is lofted from four
    // sides at the eaves to four at the ridge.
    assert_eq!(rows(&engine, &instance, "shafts"), 6);
    assert_eq!(rows(&engine, &instance, "roofs"), 3);
    let (roof, _) = engine.prototype_keys(&instance, "roofs").unwrap();
    assert_eq!(
        engine
            .store()
            .read::<oneiroi_nodes::nurbs_surface::NurbsPatch>(roof)
            .unwrap()
            .len(),
        4
    );

    // It holds together: every window is in the front of a wall, the
    // columns stand on the plinth and carry the beam, the roof starts on
    // top of the balustrade's foot and the dome on the roof.
    let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let (walls_low, walls_high) = palace_extent(&engine, &instance, "walls");
    for part in ["frames", "sills", "hoods", "pilasters"] {
        let (low, high) = palace_extent(&engine, &instance, part);
        let inside = low.x >= walls_low.x - 1e-3 && high.x <= walls_high.x + 1e-3;
        assert!(
            inside && low.y > 0.0 && high.y <= walls_high.y + 1e-3,
            "{part}: {low} {high}"
        );
        assert!(
            low.z > -0.5 && high.z < walls_high.z + 0.5,
            "{part}: in front of the wall"
        );
    }
    let (bases, _) = palace_extent(&engine, &instance, "bases");
    let (_, capitals) = palace_extent(&engine, &instance, "capitals");
    let (beam, _) = palace_extent(&engine, &instance, "entablature");
    assert!(
        close(bases.y, 0.6) && close(capitals.y, beam.y),
        "{bases} {capitals} {beam}"
    );
    let (balusters, _) = palace_extent(&engine, &instance, "balusters");
    let (roof, ridge) = palace_extent(&engine, &instance, "roofs");
    let (drum, _) = palace_extent(&engine, &instance, "drum");
    assert!(
        close(roof.y, balusters.y) && close(drum.y, roof.y) && ridge.y > drum.y,
        "{roof} {drum}"
    );

    // More bays make longer wings, with the same window more often.
    engine.set_param(&mut instance, "bays", &[7.0f32]).unwrap();
    engine.evaluate([&mut instance]);
    assert_eq!(rows(&engine, &instance, "frames"), 3 * 7 * 2);
    let (low, high) = palace_extent(&engine, &instance, "walls");
    assert!(close(high.x - low.x, 3.0 * 7.0 * 3.4), "{low} {high}");
}

/// A curve through `POINTS` lifted by `y`.
fn lifted_curve(graph: &mut Graph, y: f32) -> NodeId {
    let points: Vec<f32> = POINTS
        .iter()
        .flat_map(|[x, py, z, w]| [*x, py + y, *z, *w])
        .collect();
    let curve = graph.add("curve.nurbs");
    graph.set(curve, "points", Value::F32(points)).unwrap();
    curve
}

/// Three curves of their own, joined and lofted.
fn lofted_rings() -> (Graph, NodeId, [NodeId; 3]) {
    let mut graph = Graph::new("loft");
    let curves = [0.0, 1.0, 2.0].map(|y| lifted_curve(&mut graph, y));
    let join = graph.add_node(NodeKind::Join);
    for curve in curves {
        graph.connect(curve, "segments", join, "+").unwrap();
    }
    let loft = graph.add("surface.loft");
    graph.connect(join, JOINED, loft, "curves").unwrap();
    graph.add_output("surface", loft, "surface").unwrap();
    (graph, join, curves)
}

#[test]
fn a_join_lowers_to_the_join_of_its_parts_in_order() {
    let mut engine = Engine::default();
    let (graph, _, _) = lofted_rings();
    let lowered = lower(&graph, &mut engine);

    let mut b = ProgramBuilder::new("by hand");
    let registry = registry();
    let curves: Vec<_> = [0.0f32, 1.0, 2.0]
        .iter()
        .map(|y| {
            let points: Vec<ControlPoint> = POINTS
                .iter()
                .map(|[x, py, z, w]| ControlPoint::from([*x, py + y, *z, *w]))
                .collect();
            let points = b.constant(&points);
            let knots = b.constant::<f32>(&[]);
            b.node(&NURBS, &[points, knots]).unwrap()[0]
        })
        .collect();
    let joined = b.join(&curves).unwrap();
    let shape = b.constant::<u32>(&[0]);
    let loft = registry.get("surface.loft").unwrap();
    let surface = b.node(loft, &[joined, shape]).unwrap()[0];
    b.output("surface", surface);
    let by_hand = engine.add_program(b.finish());

    let mut a = engine.instantiate(lowered);
    let mut b = engine.instantiate(by_hand);
    // Three curves and the loft through them, which is all of the same
    // work as written by hand.
    assert_eq!(engine.evaluate([&mut a]), 4);
    assert_eq!(engine.evaluate([&mut b]), 0);
    assert_eq!(
        engine.output_key(&a, "surface"),
        engine.output_key(&b, "surface")
    );
    assert!(!engine.read::<u32>(&a, "surface").unwrap().is_empty());
}

#[test]
fn the_parts_of_a_join_stay_in_order_without_holes() {
    let (mut graph, join, [low, middle, high]) = lofted_rings();
    let order = |graph: &Graph| -> Vec<(String, NodeId)> {
        graph
            .join_inputs(join)
            .into_iter()
            .map(|(name, input)| match input {
                Input::Link { node, .. } => (name.to_owned(), *node),
                _ => panic!("parts are links"),
            })
            .collect()
    };
    let named = |nodes: &[NodeId]| -> Vec<(String, NodeId)> {
        nodes
            .iter()
            .enumerate()
            .map(|(index, node)| ((index + 1).to_string(), *node))
            .collect()
    };
    assert_eq!(order(&graph), named(&[low, middle, high]));

    // Taking one out closes the gap.
    graph.reset(join, "2");
    assert_eq!(order(&graph), named(&[low, high]));
    // A part goes in between two others by a place between theirs.
    graph.connect(middle, "segments", join, "1.5").unwrap();
    assert_eq!(order(&graph), named(&[low, middle, high]));
    // Moved to the front, the others make room.
    assert!(graph.move_input(join, 3, 1));
    assert_eq!(order(&graph), named(&[high, low, middle]));
    assert!(!graph.move_input(join, 4, 1));
    // So does a part whose node is gone.
    graph.remove_node(low);
    assert_eq!(order(&graph), named(&[high, middle]));
    // Ten parts and more are still in order.
    let curve = lifted_curve(&mut graph, 3.0);
    for _ in 0..10 {
        graph.connect(curve, "segments", join, "+").unwrap();
    }
    let parts = order(&graph);
    assert_eq!(parts.len(), 12);
    assert_eq!(parts[..2], named(&[high, middle]));
    assert_eq!(parts[11], ("12".to_owned(), curve));

    // A file keeps them as they are.
    let back = Graph::from_json(&graph.to_json()).unwrap();
    assert_eq!(back, graph);
}

/// The types of the outputs of `program`, by name, in their order.
fn output_types(program: &oneiroi_core::program::Program) -> Vec<(String, &'static str)> {
    program
        .outputs
        .iter()
        .map(|output| (output.name.clone(), program.slot(output.slot).ty.name))
        .collect()
}

fn context<'a>(
    registry: &'a NodeRegistry,
    engine: &'a Engine,
    graphs: &'a HashMap<String, ProgramId>,
) -> Context<'a> {
    Context {
        registry,
        programs: engine.programs(),
        graphs,
    }
}

/// Two spheres and a torus between them, joined.
fn shapes(graph: &mut Graph) -> NodeId {
    let join = graph.add_node(NodeKind::Join);
    for radius in [Some(1.0f32), None, Some(2.0)] {
        let shape = match radius {
            Some(radius) => {
                let sphere = graph.add("surface.sphere");
                graph.set(sphere, "radius", radius).unwrap();
                sphere
            }
            None => graph.add("surface.torus"),
        };
        graph.connect(shape, "surface", join, "+").unwrap();
    }
    join
}

#[test]
fn a_join_of_several_types_has_a_member_for_each() {
    let (registry, engine) = (registry(), Engine::default());
    let mut graph = Graph::new("shapes");
    let join = shapes(&mut graph);
    let program = graph
        .lower_node(context(&registry, &engine, &HashMap::new()), join)
        .unwrap();
    // The spheres are joined, and the torus is a member of its own.
    let types: Vec<_> = output_types(&program)
        .into_iter()
        .map(|(name, ty)| (name, ty.to_owned()))
        .collect();
    assert_eq!(types.len(), 2, "{types:?}");
    assert!(types.iter().all(|(name, _)| name == JOINED));
    assert_ne!(types[0].1, types[1].1);

    let mut engine = engine;
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    assert_eq!(engine.evaluate([&mut instance]), 3);
    // The first member is both spheres.
    let sphere = registry.type_named("sphere").unwrap();
    assert_eq!(
        engine.read::<u32>(&instance, JOINED).unwrap().len(),
        2 * sphere.words as usize
    );
}

#[test]
fn nodes_after_a_join_run_once_for_each_type() {
    let registry = registry();
    let mut graph = Graph::new("moved shapes");
    let join = shapes(&mut graph);
    let transform = graph.add("instance.transform");
    graph.connect(join, JOINED, transform, "shape").unwrap();
    graph.add_output("moved", transform, "instances").unwrap();

    let mut engine = Engine::default();
    let program = graph
        .lower(context(&registry, &engine, &HashMap::new()))
        .unwrap();
    assert_eq!(output_types(&program).len(), 2);
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    // Three shapes and a transform for each of the two types, not for
    // each of the three shapes.
    assert_eq!(engine.evaluate([&mut instance]), 5);
}

/// Where `pose` is.
fn at(pose: &Pose) -> Vec3 {
    pose.position
}

/// A reference to `shape` in each of two places.
fn placed(graph: &mut Graph, shape: NodeId, port: &str, at: f32) -> NodeId {
    let points = graph.add("value.vec3");
    let two = vec![at, 0.0, 0.0, at, 1.0, 0.0];
    graph.set(points, "values", Value::F32(two)).unwrap();
    let placed = graph.add("instance.on_points");
    graph.connect(points, "values", placed, "points").unwrap();
    graph.connect(shape, port, placed, "shape").unwrap();
    placed
}

/// Two spheres of different sizes, two references to each, and all of that put
/// in two more places. Through one join, or each on its own.
fn placed_twice(joined: bool) -> Graph {
    let mut graph = Graph::new("placed twice");
    let references = [1.0f32, 2.0].map(|radius| {
        let sphere = graph.add("surface.sphere");
        graph.set(sphere, "radius", radius).unwrap();
        placed(&mut graph, sphere, "surface", radius)
    });
    if joined {
        let join = graph.add_node(NodeKind::Join);
        for reference in references {
            graph.connect(reference, "instances", join, "+").unwrap();
        }
        let all = placed(&mut graph, join, JOINED, 9.0);
        graph.add_output("shapes", all, "instances").unwrap();
    } else {
        for (index, reference) in references.into_iter().enumerate() {
            let all = placed(&mut graph, reference, "instances", 9.0);
            graph
                .add_output(&format!("shapes {index}"), all, "instances")
                .unwrap();
        }
    }
    graph
}

/// What is shown by a graph, by its content.
fn shown(engine: &Engine, instance: &Instance, id: ProgramId) -> Vec<Option<ContentKey>> {
    let program = engine.programs().get(id);
    (0..program.outputs.len())
        .filter(|index| !program.outputs[*index].hidden)
        .map(|index| engine.output_key_at(instance, index))
        .collect()
}

#[test]
fn references_go_through_a_join_without_more_work() {
    let mut engine = Engine::default();
    let apart = lower(&placed_twice(false), &mut engine);
    let joined = lower(&placed_twice(true), &mut engine);
    let mut a = engine.instantiate(apart);
    let mut b = engine.instantiate(joined);
    engine.evaluate([&mut a]);
    let expected = shown(&engine, &a, apart);
    assert_eq!(expected.len(), 2);
    assert_ne!(expected[0], expected[1]);
    // The join adds nothing: every value was made before.
    assert_eq!(engine.evaluate([&mut b]), 0);
    assert_eq!(shown(&engine, &b, joined), expected);
    for index in 0..2 {
        let rows: &[oneiroi_core::types::ReferenceRow] =
            engine.read(&a, &format!("shapes {index}")).unwrap();
        assert_eq!(rows.len(), 4);
    }
}

/// A curve which was moved up, shown as `moved`.
fn moved_curve(graph: &mut Graph) {
    let curve = lifted_curve(graph, 0.0);
    let moved = graph.add("instance.transform");
    graph.connect(curve, "segments", moved, "shape").unwrap();
    graph
        .set(moved, "translate", Value::F32(vec![0.0, 5.0, 0.0]))
        .unwrap();
    graph.add_output("moved", moved, "instances").unwrap();
}

/// Sweeps what `spine` shows on `port` with a circle.
fn sweep_along(graph: &mut Graph, spine: NodeId, port: &str) -> NodeId {
    let circle = graph.add("curve.circle");
    let sweep = graph.add("curve.sweep");
    graph.connect(spine, port, sweep, "spine").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();
    graph.add_output("surface", sweep, "surface").unwrap();
    sweep
}

#[test]
fn a_moved_curve_is_still_one_curve() {
    use oneiroi_nodes::{curve::TubePatch, surface::Surface};

    let mut engine = Engine::default();
    let mut lifted = Graph::new("lifted");
    let curve = lifted_curve(&mut lifted, 5.0);
    sweep_along(&mut lifted, curve, "segments");

    let mut moved = Graph::new("moved");
    moved_curve(&mut moved);
    let transform = moved.outputs()[0].node;
    sweep_along(&mut moved, transform, "instances");

    // And as the output of a graph which another one uses.
    let mut part = Graph::new("part");
    moved_curve(&mut part);
    let mut uses = Graph::new("uses");
    let node = uses.add_graph("part");
    sweep_along(&mut uses, node, "moved");
    let mut library = Library::default();
    library.insert(part);
    library.insert(uses);
    let programs = library
        .lower_into(&registry(), engine.programs_mut())
        .unwrap();

    let lifted = lower(&lifted, &mut engine);
    let moved = lower(&moved, &mut engine);
    let [lifted, moved, uses] = [lifted, moved, programs["uses"]].map(|id| {
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        engine
            .read::<TubePatch>(&instance, "surface")
            .unwrap()
            .to_vec()
    });
    assert_eq!(moved.len(), lifted.len());
    for (moved, lifted) in moved.iter().zip(&lifted) {
        for (u, v) in [(0.0, 0.0), (0.5, 0.25), (1.0, 0.7)] {
            let (a, b) = (moved.point(u, v).0, lifted.point(u, v).0);
            assert!(a.distance(b) < 1e-4, "{a} {b}");
        }
    }
    assert_eq!(uses, moved);
}

#[test]
fn a_moved_circle_is_a_curve() {
    use oneiroi_nodes::curve::nurbs::CurveSegment;

    let mut graph = Graph::new("ring");
    let circle = graph.add("curve.circle");
    graph.set(circle, "radius", 2.0f32).unwrap();
    let moved = graph.add("instance.transform");
    graph.connect(circle, "circle", moved, "shape").unwrap();
    graph
        .set(moved, "translate", Value::F32(vec![0.0, 0.0, 7.0]))
        .unwrap();
    graph.set(moved, "scale", 3.0f32).unwrap();
    let sample = graph.add("curve.sample");
    graph.set(sample, "count", 9u32).unwrap();
    graph
        .connect(moved, "instances", sample, "segments")
        .unwrap();
    graph.add_output("frames", sample, "frames").unwrap();
    let translate = graph.add("curve.translate");
    graph
        .connect(moved, "instances", translate, "segments")
        .unwrap();
    graph.add_output("curve", translate, "segments").unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let poses = engine.read::<Pose>(&instance, "frames").unwrap();
    assert_eq!(poses.len(), 9);
    for pose in poses {
        let at = at(pose) - Vec3::new(0.0, 0.0, 7.0);
        assert!(
            (at.length() - 6.0).abs() < 1e-4 && at.z.abs() < 1e-4,
            "{at}"
        );
    }
    let segments = engine.read::<CurveSegment>(&instance, "curve").unwrap();
    assert_eq!(segments.len(), 4);
    let around = std::f32::consts::TAU * 6.0;
    assert!((segments[3].cumulative_length() - around).abs() < 1e-3);
}

#[test]
fn points_go_where_control_points_are_taken() {
    use oneiroi_nodes::curve::nurbs::CurveSegment;

    let mut engine = Engine::default();
    let corners: Vec<f32> = POINTS
        .iter()
        .flat_map(|[x, y, z, _]| [*x, *y, *z])
        .collect();
    let mut graph = Graph::new("through vectors");
    let vectors = graph.add("value.vec3");
    graph.set(vectors, "values", Value::F32(corners)).unwrap();
    let linked = graph.add("curve.nurbs");
    graph.connect(vectors, "values", linked, "points").unwrap();
    graph.add_output("linked", linked, "segments").unwrap();
    let typed = lifted_curve(&mut graph, 0.0);
    graph.add_output("typed", typed, "segments").unwrap();
    // Poses along it are points of another curve, and of a polyline.
    let sample = graph.add("curve.sample");
    graph.set(sample, "count", 6u32).unwrap();
    graph
        .connect(typed, "segments", sample, "segments")
        .unwrap();
    graph.add_output("frames", sample, "frames").unwrap();
    let through = graph.add("curve.nurbs");
    graph.connect(sample, "frames", through, "points").unwrap();
    graph.add_output("through", through, "segments").unwrap();
    let line = graph.add("curve.polyline");
    graph.connect(sample, "frames", line, "points").unwrap();
    graph.add_output("line", line, "curve").unwrap();

    let id = lower(&graph, &mut engine);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    assert_eq!(
        engine.read::<CurveSegment>(&instance, "linked"),
        engine.read::<CurveSegment>(&instance, "typed")
    );
    let poses = engine.read::<Pose>(&instance, "frames").unwrap();
    for name in ["through", "line"] {
        let segments = engine.read::<CurveSegment>(&instance, name).unwrap();
        // A clamped curve starts and ends on its first and last point.
        let ends = [
            (segments[0].evaluate(0.0).0, at(&poses[0])),
            (segments[segments.len() - 1].evaluate(1.0).0, at(&poses[5])),
        ];
        for (at, expected) in ends {
            assert!(at.distance(expected) < 1e-4, "{name}: {at} {expected}");
        }
    }
}

#[test]
fn a_number_is_a_count_unless_it_is_measured() {
    let mut graph = Graph::new("counted");
    let curve = lifted_curve(&mut graph, 0.0);
    let sample = graph.add("curve.sample");
    graph
        .connect(curve, "segments", sample, "segments")
        .unwrap();
    graph.add_output("frames", sample, "frames").unwrap();
    graph
        .add_param(GraphParam {
            ty: Some("f32".into()),
            cardinality: Some(Cardinality::One),
            default: Some(Value::F32(vec![4.0])),
            ..GraphParam::new("many")
        })
        .unwrap();
    let input = graph.add_node(NodeKind::Input);
    graph.connect(input, "many", sample, "count").unwrap();

    let mut engine = Engine::default();
    let id = lower(&graph, &mut engine);
    let mut instance = engine.instantiate(id);
    // Rounded, and none for anything below 0.
    for (many, count) in [(4.0f32, 4), (6.6, 7), (-3.0, 0)] {
        engine.set_param(&mut instance, "many", &[many]).unwrap();
        engine.evaluate([&mut instance]);
        let poses = engine.read::<Pose>(&instance, "frames").unwrap();
        assert_eq!(poses.len(), count, "{many}");
    }

    // How high a point of a curve is may only be known by the device.
    let place = graph.add("value.separate_xyz");
    let other = graph.add("curve.sample");
    graph.set(other, "count", 1u32).unwrap();
    graph.connect(curve, "segments", other, "segments").unwrap();
    graph.connect(other, "frames", place, "vectors").unwrap();
    graph.connect(place, "y", sample, "count").unwrap();
    assert_eq!(
        error(&graph),
        (
            Some(sample),
            Some("count".into()),
            LowerErrorKind::MeasuredCount
        )
    );
}

/// Shapes on points spread over a plane which was moved. The references are made
/// into surfaces by a node, or by the link.
fn scattered_over_moved(realized: bool) -> Graph {
    let mut graph = Graph::new("scattered");
    let plane = graph.add("surface.plane");
    let moved = graph.add("instance.transform");
    graph.connect(plane, "surface", moved, "shape").unwrap();
    let sphere = graph.add("surface.sphere");
    let shape = placed(&mut graph, sphere, "surface", 0.0);
    let spread = graph.add("distribute.points");
    let scattered = graph.add("instance.on_points");
    if realized {
        for (references, to) in [(moved, spread), (shape, scattered)] {
            let realize = graph.add("instance.realize");
            graph
                .connect(references, "instances", realize, "instances")
                .unwrap();
            graph.connect(realize, "shapes", to, "shape").unwrap();
        }
    } else {
        graph.connect(moved, "instances", spread, "shape").unwrap();
        graph
            .connect(shape, "instances", scattered, "shape")
            .unwrap();
    }
    graph
        .connect(spread, "points", scattered, "points")
        .unwrap();
    graph.add_output("shapes", scattered, "instances").unwrap();
    graph
}

#[test]
fn placed_shapes_are_scattered_without_a_node_in_between() {
    let mut engine = Engine::default();
    let by_node = lower(&scattered_over_moved(true), &mut engine);
    let by_link = lower(&scattered_over_moved(false), &mut engine);
    let (mut a, mut b) = (engine.instantiate(by_node), engine.instantiate(by_link));
    assert!(engine.evaluate([&mut a]) > 0);
    assert_eq!(engine.evaluate([&mut b]), 0);
    assert_eq!(shown(&engine, &a, by_node), shown(&engine, &b, by_link));
}

/// A circle between two curves, lofted. Turned into a curve right away,
/// or where the loft takes it.
fn lofted_through_a_circle(converted: bool) -> Graph {
    let mut graph = Graph::new("loft");
    let join = graph.add_node(NodeKind::Join);
    let low = lifted_curve(&mut graph, 0.0);
    let circle = graph.add("curve.circle");
    let high = lifted_curve(&mut graph, 2.0);
    graph.connect(low, "segments", join, "+").unwrap();
    match converted {
        true => {
            let curve = graph.add("curve.to_curve");
            graph.connect(circle, "circle", curve, "shape").unwrap();
            graph.connect(curve, "curve", join, "+").unwrap();
        }
        false => graph.connect(circle, "circle", join, "+").unwrap(),
    }
    graph.connect(high, "segments", join, "+").unwrap();
    let loft = graph.add("surface.loft");
    graph.connect(join, JOINED, loft, "curves").unwrap();
    graph.add_output("surface", loft, "surface").unwrap();
    graph
}

#[test]
fn a_port_which_takes_one_type_gets_the_parts_in_order() {
    // The circle is a member of its own until the loft turns it into a
    // curve, and then all three are one value again, in their order: a
    // single loft, the same as through a join of three curves.
    let mut engine = Engine::default();
    let mixed = lower(&lofted_through_a_circle(false), &mut engine);
    let curves = lower(&lofted_through_a_circle(true), &mut engine);
    assert_eq!(output_types(engine.programs().get(mixed)).len(), 1);
    let (mut a, mut b) = (engine.instantiate(mixed), engine.instantiate(curves));
    // Two curves, the circle, it as a curve, and one loft.
    assert_eq!(engine.evaluate([&mut a]), 5);
    assert_eq!(engine.evaluate([&mut b]), 0);
    assert_eq!(
        engine.output_key(&a, "surface"),
        engine.output_key(&b, "surface")
    );
}

#[test]
fn a_graph_gives_back_all_types_of_a_join() {
    let mut inner = Graph::new("shapes");
    let join = shapes(&mut inner);
    inner.add_output("shapes", join, JOINED).unwrap();

    let mut outer = Graph::new("scene");
    let used = outer.add_graph("shapes");
    let transform = outer.add("instance.transform");
    outer.connect(used, "shapes", transform, "shape").unwrap();
    outer.add_output("moved", transform, "instances").unwrap();

    let mut library = Library::new();
    library.insert(inner);
    library.insert(outer);
    let mut engine = Engine::default();
    let programs = library
        .lower_into(&registry(), engine.programs_mut())
        .unwrap();
    let scene = engine.programs().get(programs["scene"]);
    assert_eq!(output_types(scene).len(), 2);
    let mut instance = engine.instantiate(programs["scene"]);
    assert_eq!(engine.evaluate([&mut instance]), 5);

    // A graph takes one type at each parameter.
    let mut library = Library::new();
    let mut takes_one = Graph::new("takes one");
    let loft = takes_one.add("surface.loft");
    takes_one.expose(loft, "curves", "shape", None).unwrap();
    takes_one.add_output("moved", loft, "surface").unwrap();
    library.insert(takes_one);
    let mut graph = Graph::new("into a graph");
    let join = shapes(&mut graph);
    let user = graph.add_graph("takes one");
    graph.connect(join, JOINED, user, "shape").unwrap();
    graph.add_output("moved", user, "moved").unwrap();
    library.insert(graph);
    let mut engine = Engine::default();
    let error = library
        .lower_into(&registry(), engine.programs_mut())
        .unwrap_err();
    assert!(format!("{error:?}").contains("MixedIntoGraph"), "{error:?}");
}

#[test]
fn a_join_of_nothing_is_an_error() {
    let mut graph = Graph::new("empty");
    let join = graph.add_node(NodeKind::Join);
    graph.add_output("joined", join, JOINED).unwrap();
    assert_eq!(
        error(&graph).2,
        LowerErrorKind::Build(BuildError::JoinNothing)
    );
}

#[test]
fn the_meadow_grows() {
    use oneiroi_core::types::ReferenceRow;
    use oneiroi_nodes::distribute::Scattered;
    use oneiroi_nodes::primitive::dim3::{Disk, Plane};

    let meadow = oneiroi_graph::examples::meadow();
    for graph in meadow.iter() {
        assert_eq!(&Graph::from_json(&graph.to_json()).unwrap(), graph);
    }
    let mut engine = Engine::default();
    let programs = meadow
        .lower_into(&registry(), engine.programs_mut())
        .unwrap();
    let mut instance = engine.instantiate(programs["meadow"]);
    engine.evaluate([&mut instance]);
    assert!(engine.overflows().is_empty());
    assert_eq!(engine.read::<Plane>(&instance, "ground").unwrap().len(), 1);
    // A recipe for the ground, not the grass itself: views make that. The
    // ground is measured, 26 by 26.
    let grass = engine.read::<Scattered<Plane>>(&instance, "grass").unwrap();
    assert_eq!(grass.len(), 1);
    let recipe = grass[0].points.recipe;
    assert_eq!(recipe.density, 60.0);
    assert!((recipe.size - 676.0).abs() < 1e-1, "{}", recipe.size);

    // Every tree stands upright on the ground, on a spot of its own with
    // room for the trunks, and they are not all turned alike.
    let trees = |engine: &Engine, instance: &Instance| -> Vec<ReferenceRow> {
        // The trunk is the first part of a tree.
        ["cherries", "apple trees"]
            .into_iter()
            .flat_map(|trees| {
                engine
                    .read::<ReferenceRow>(instance, trees)
                    .unwrap()
                    .to_vec()
            })
            .collect()
    };
    let stand = trees(&engine, &instance);
    assert_eq!(stand.len(), 6 + 6);
    for (index, tree) in stand.iter().enumerate() {
        let at = tree.transform.offset;
        assert_eq!(at.y, 0.0);
        assert!(at.abs().max_element() < 13.0, "{at}");
        assert!((tree.transform.rotation() * Vec3::Y).distance(Vec3::Y) < 1e-5);
        for other in &stand[index + 1..] {
            assert!(at.distance(other.transform.offset) > 2.0, "{at}");
        }
    }
    let ahead = |tree: &ReferenceRow| tree.transform.rotation() * Vec3::X;
    // Some are smaller than others.
    let mut sizes: Vec<_> = stand.iter().map(|tree| tree.transform.scale).collect();
    sizes.sort_by(f32::total_cmp);
    assert!(sizes[0] >= 0.6 && sizes[11] <= 1.0, "{sizes:?}");
    assert!(sizes[11] - sizes[0] > 0.2, "{sizes:?}");
    let turned = |tree: &&ReferenceRow| ahead(tree).dot(ahead(&stand[0])) < 0.0;
    assert!((3..=9).contains(&stand.iter().filter(turned).count()));

    // Petals only fall onto the ground, under every grown cherry.
    let shade = engine
        .read::<Scattered<Disk>>(&instance, "fallen petals")
        .unwrap();
    assert_eq!(shade.len(), 6);
    for (disk, tree) in shade.iter().zip(&stand) {
        use oneiroi_nodes::surface::Surface;
        for v in [0.0, 0.25, 0.5, 0.75] {
            let edge = disk.points.source.point(0.0, v).0;
            assert!(edge.abs().max_element() < 13.0, "{edge}");
            assert!(edge.distance(tree.transform.offset) < 2.3 * tree.transform.scale);
        }
    }

    // Another seed moves every tree.
    engine.set_param(&mut instance, "seed", &[8.0f32]).unwrap();
    engine.evaluate([&mut instance]);
    for (moved, tree) in trees(&engine, &instance).iter().zip(&stand) {
        let far = moved.transform.offset.distance(tree.transform.offset);
        assert!(far > 0.01, "{far}");
    }
}

/// The light around is in the file only if there is one, and a file of
/// before there was any reads as it did.
#[test]
fn a_library_keeps_the_light_around_next_to_its_graphs() {
    let mut library = Library::new();
    library.insert(Graph::new("a"));
    let before = library.to_json();
    assert!(!before.contains("environment"), "{before}");
    assert_eq!(Library::from_json(&before).unwrap(), library);

    library.environment = Some(EnvironmentImage {
        path: "light/studio.hdr".into(),
        intensity: 250.0,
    });
    assert_eq!(Library::from_json(&library.to_json()).unwrap(), library);

    // Written by hand, a path is enough.
    let short = before.replacen('{', r#"{"environment": {"path": "a.hdr"},"#, 1);
    let read = Library::from_json(&short).unwrap();
    assert_eq!(read.environment, Some(EnvironmentImage::new("a.hdr")));
    assert!(read.get("a").is_some());
}

#[test]
fn a_file_of_a_newer_version_says_so() {
    let graph = r#"{"version": 99, "name": "new", "nodes": {}}"#;
    for file in [
        graph.to_string(),
        format!(r#"{{"graphs": {{"new": {graph}}}}}"#),
    ] {
        let error = Library::from_json(&file).unwrap_err();
        assert!(matches!(error, FormatError::Version(99)), "{error}");
    }
}

/// A forest keeps each tree once and where the trees stand. Every leaf is where the same
/// forest with a row for each leaf has it.
#[test]
fn a_forest_keeps_its_trees_once() {
    use oneiroi_core::types::{ReferenceRow, ReferenceTable, ReferenceTotal};

    let mut library = oneiroi_graph::examples::meadow();
    let mut meadow = library.get("meadow").unwrap().clone();
    let grids: Vec<_> = meadow
        .nodes()
        .filter(|(_, node)| matches!(&node.kind, NodeKind::Node(id) if id == "points.grid"))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(grids.len(), 2, "one for each kind of tree");
    for id in grids {
        for count in ["count_x", "count_z"] {
            let inputs = &mut meadow.node_mut(id).unwrap().inputs;
            inputs.insert(count.into(), Input::Value(Value::U32(vec![6])));
        }
    }
    library.insert(meadow);
    let forest = |mut registry: NodeRegistry| {
        oneiroi_nodes::register(&mut registry);
        let mut engine = Engine::default();
        let programs = library
            .lower_into(&registry, engine.programs_mut())
            .unwrap();
        let mut instance = engine.instantiate(programs["meadow"]);
        engine.evaluate([&mut instance]);
        let outputs = engine.programs().get(instance.program()).outputs.len();
        let values = (0..outputs).filter_map(|index| {
            let total = engine.total_key_at(&instance, index)?;
            let total = ReferenceTotal::of_words(engine.store().read::<u32>(total)?);
            let rows = engine.output_key_at(&instance, index)?;
            // References on points have none before they are drawn.
            let is_rows = total.block_rows > 0;
            let rows = is_rows.then(|| engine.store().read::<ReferenceRow>(rows))??;
            let references: Vec<ReferenceRow> = ReferenceTable::new(rows, total).iter().collect();
            Some((rows.len(), total, references))
        });
        values.collect::<Vec<_>>()
    };
    let (kept, written_out) = (
        forest(NodeRegistry::with_places()),
        forest(NodeRegistry::new()),
    );
    assert_eq!(kept.len(), written_out.len());
    let mut in_places = 0;
    for ((rows, total, references), (all, plain, expected)) in kept.iter().zip(&written_out) {
        assert_eq!((plain.places, *all), (0, expected.len()));
        assert_eq!(references.len(), expected.len());
        assert_eq!(total.elements, plain.elements);
        if total.places == 0 {
            assert!(*all <= 1 << 16, "{all} rows");
            assert_eq!(references, expected);
            continue;
        }
        in_places += 1;
        assert_eq!(total.places, 36);
        assert!(rows * 30 < *all, "{rows} rows instead of {all}");
        for (reference, expected) in references.iter().zip(expected) {
            assert_eq!(
                (reference.group, reference.first),
                (expected.group, expected.first)
            );
            let (a, b) = (reference.transform, expected.transform);
            assert!(a.offset.distance(b.offset) < 1e-4);
            assert!((a.scale - b.scale).abs() < 1e-5);
        }
    }
    assert!(in_places > 0);
}

#[test]
fn a_part_is_put_into_another_graph() {
    let mut graph = Graph::new("from");
    let circle = graph.add("curve.circle");
    let sweep = graph.add("surface.sweep");
    let join = graph.add_node(NodeKind::Join);
    let output = graph.add_node(NodeKind::Output);
    graph.connect(circle, "circle", join, "1").unwrap();
    graph.connect(sweep, "surface", join, "2").unwrap();
    graph.connect(join, JOINED, output, "all").unwrap();
    graph
        .expose(circle, "radius", "size", Some(2.0.into()))
        .unwrap();
    graph.add_param(GraphParam::new("other")).unwrap();
    let input = graph.input_node().unwrap();

    // Without the circle, and with no more parameters than it takes.
    let part = graph.part(&[sweep, join, output]);
    assert_eq!(part.nodes().count(), 2);
    assert!(part.params().is_empty());
    // The hole the circle leaves in the join is closed.
    let names: Vec<_> = part
        .join_inputs(join)
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(names, ["1"]);

    let mut to = Graph::new("to");
    let there = to.add("value.math");
    let references = to.insert(&graph.part(&[circle, input]));
    assert_eq!(references.len(), 2);
    assert!(!references.values().any(|reference| *reference == there));
    assert_eq!(to.params(), [graph.param("size").unwrap().clone()]);
    assert_eq!(to.exposed_as(references[&circle], "radius"), Some("size"));

    // One which is there already stays as it is.
    to.param_mut("size").unwrap().default = Some(7.0.into());
    let again = to.insert(&graph.part(&[circle, input]));
    assert_eq!(to.params().len(), 1);
    assert_eq!(to.param("size").unwrap().default, Some(7.0.into()));
    assert_ne!(again[&circle], references[&circle]);
}

#[test]
fn a_duplicate_takes_what_the_original_does() {
    let mut graph = Graph::new("graph");
    let radius = graph.add("value.math");
    let circle = graph.add("curve.circle");
    let sweep = graph.add("surface.sweep");
    graph.connect(radius, "result", circle, "radius").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();
    let before = graph.clone();

    let references = graph.duplicate(&[circle, sweep]);
    let from = |graph: &Graph, node, input| match graph.input_of(node, input) {
        Some(Input::Link { node, .. }) => *node,
        other => panic!("{other:?}"),
    };
    assert_eq!(from(&graph, references[&circle], "radius"), radius);
    assert_eq!(
        from(&graph, references[&sweep], "profile"),
        references[&circle]
    );
    for (id, node) in before.nodes() {
        assert_eq!(graph.node(id), Some(node));
    }
}

#[test]
fn a_node_of_a_graph_is_a_program_of_its_own() {
    let library = examples::palace();
    let registry = registry();
    let mut engine = Engine::default();
    let programs = engine.programs_mut();
    let palace = library.get("palace").unwrap();
    let drawable = |ty: &_| registry.drawable(ty).is_some();
    let whole = library.program("palace", &registry, programs).unwrap();
    let output = palace.output_node().unwrap();
    let mut of = |node| library.program_of("palace", node, &registry, programs, drawable);
    let shown = of(output).unwrap();
    // A node which is another graph.
    let (used, _) = palace
        .nodes()
        .find(|(_, node)| matches!(node.kind, NodeKind::Graph(_)))
        .unwrap();
    let part = of(used).unwrap();
    assert_ne!(part, whole);
    assert_ne!(part, shown);
    assert_eq!(of(used).unwrap(), part, "the same program is there once");
    let missing = library.program_of("nothing", output, &registry, programs, drawable);
    assert_eq!(missing, Err(LibraryError::Unknown("nothing".into())));
}
