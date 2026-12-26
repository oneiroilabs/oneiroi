use glam::Vec2;
use oneiroi_core::{
    node::NodeRegistry,
    program::{Program, ProgramId},
    types::{DataType, TypeInfo},
};
use oneiroi_graph::{
    EnvironmentImage, Input, Library, LowerErrorKind, NodeId, NodeKind, Note, Value,
};
use oneiroi_nodes::meta::{
    Kind, Quantity,
    gizmo::{Constraint, Guide, Move},
};

use crate::{
    Host, NEW_PORT, PinInfo, Side, Target, components, format_value, info::new_port, parse_value,
};
use glam::Vec3;
use oneiroi_core::{
    program::ProgramSet,
    types::{Scalar, Similarity},
};

use super::*;
use crate::examples;

/// A host without an engine: it only keeps what it is told to show.
#[derive(Default)]
struct Shown {
    programs: ProgramSet,
    /// The hash of the program, which says what is computed.
    program: Option<u64>,
    light: Option<EnvironmentImage>,
}

impl Host for Shown {
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R {
        read(&self.programs)
    }

    fn programs_mut<R>(&mut self, write: impl FnOnce(&mut ProgramSet) -> R) -> R {
        write(&mut self.programs)
    }

    fn show(
        &mut self,
        program: Option<Program>,
        keep: impl Iterator<Item = ProgramId>,
        _: &NodeRegistry,
    ) {
        self.program = program.map(|program| program.hash);
        self.programs.retain(keep);
    }

    fn light(&mut self, image: Option<&EnvironmentImage>) {
        self.light = image.cloned();
    }
}

type Document = super::Document<Shown>;

impl Document {
    fn example() -> Self {
        Self::new(examples::library(), "tube", Shown::default())
    }

    fn reopened(&self) -> Self {
        let library = Library::from_json(&self.to_json()).unwrap();
        Self::new(library, "", Shown::default())
    }

    fn shown(&self) -> Option<u64> {
        self.host.program
    }
}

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

#[test]
fn required_inputs_are_told_from_optional_ones() {
    let document = Document::example();
    let [curve, _, sweep] = nodes(&document);
    let required = |node, name: &str| {
        let info = document.info(node).unwrap();
        let port = info.inputs.iter().find(|port| port.name == name).unwrap();
        (port.required, port.optional())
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
fn nodes_are_shown_as_the_registry_describes_them() {
    let mut document = Document::example();
    let [_, _, sweep] = nodes(&document);
    let mesh = add_mesh(&mut document);

    let info = document.info(sweep).unwrap();
    assert_eq!(info.title, "Sweep");
    let ports = |ports: &[PinInfo]| -> Vec<_> {
        ports
            .iter()
            .map(|p| (p.name.clone(), p.ty.name()))
            .collect()
    };
    assert_eq!(
        ports(&info.inputs),
        [
            ("spine".to_string(), "cubic_nurbs_segment"),
            ("profile".to_string(), "profile"),
            ("ends".to_string(), "u32"),
            ("scale".to_string(), "cubic_nurbs_segment")
        ]
    );
    // What comes out is known by what went in: a circle along a curve.
    assert_eq!(
        ports(&info.outputs),
        [("surface".to_string(), "tube_patch")]
    );
    assert_eq!(document.info(mesh).unwrap().outputs.len(), 4);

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
            "Material / Image Texture",
            "Material / Material Output",
            "Material / Normal",
            "Material / Part",
            "Material / Position",
            "Material / Random per Reference",
            "Material / Reference Position",
            "Material / Set Material",
            "Material / Standard Material",
            "Material / Surface UV",
            "Material / Triplanar Texture",
            "Material / UV in Meters",
            "Points / Distribute Points",
            "Points / Points on Circle",
            "Points / Points on Grid",
            "Points / Points on Line",
            "Reference / Reference on Points",
            "Reference / Transform",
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
            "Graph / brick",
            "Graph / brick house",
            "Graph / brick wall",
            "Graph / cherry tree",
            "Graph / city",
            "Graph / column",
            "Graph / district",
            "Graph / fence",
            "Graph / instances",
            "Graph / leaf",
            "Graph / meadow",
            "Graph / palace",
            "Graph / portico",
            "Graph / roof ring",
            "Graph / sash window",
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

#[test]
fn pins_are_coloured_by_what_they_carry() {
    let document = Document::example();
    let [curve, circle, sweep] = nodes(&document);
    let hue = |node, output: bool| {
        let info = document.info(node).unwrap();
        let port = if output {
            &info.outputs[0]
        } else {
            &info.inputs[1]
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

    let info = document.info(curve).unwrap();
    assert_eq!(info.title, "NURBS Curve");
    assert!(info.doc.starts_with("A smooth curve"), "{}", info.doc);
    let points = &info.inputs[0];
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
    let spine = document.info(sweep).unwrap().inputs[0].clone();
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
    assert_eq!(document.info(sweep).unwrap().inputs[0].label, "Spine");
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
    let info = document.info(used).unwrap();
    // Without notes, like the ports the parameters and outputs come from.
    assert_eq!(info.doc, "");
    assert_eq!(info.inputs[0].label, "Radius");
    assert_eq!(info.inputs[0].doc, "The radius.");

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
    assert_eq!(document.info(used).unwrap().inputs[0].doc, "How round.");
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
    let info = document.info(used).unwrap();
    assert_eq!(info.doc, "A circle of its own.");
    assert_eq!(
        (info.inputs[0].label.as_str(), info.inputs[0].doc.as_str()),
        ("Size", "How large.")
    );
    assert_eq!(info.outputs[0].doc, "The circle.");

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
    let info = document.info(used).unwrap();
    assert_eq!(
        (info.inputs[0].label.as_str(), info.inputs[0].doc.as_str()),
        ("Thickness", "How large.")
    );

    let mut loaded = document.reopened();
    loaded.open("tube");
    assert_eq!(loaded.info(used), document.info(used));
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

#[test]
fn an_input_to_pick_from_offers_its_choices() {
    use oneiroi_core::node::{NodeDef, PortDecl};
    static PICK: NodeDef = NodeDef {
        id: "test.pick",
        version: 0,
        inputs: &[PortDecl::new::<u32>("mode").choices(&["first", "second", "third"])],
        outputs: &[PortDecl::new::<u32>("mode")],
        cpu: |inputs, outputs| outputs.set(0, &[inputs.choice(0) as u32]),
        bounds: None,
        gpu: &[],
    };
    let mut document = Document::example();
    document.registry_mut().register(&PICK);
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
fn links_say_where_references_become_shapes() {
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
        let message = document.problem().unwrap();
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
fn types_are_typed_in_by_their_components() {
    use oneiroi_nodes::curve::{ControlPoint, Pose, nurbs::CurveSegment};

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
    // Curves and poses are linked, never typed in.
    assert_eq!(labels(&CurveSegment::INFO), None);
    assert_eq!(labels(&Pose::INFO), None);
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

/// What is kept from edit to edit has to be what a document which was
/// just opened makes of the same graphs.
fn assert_like_new(document: &Document, edit: &str) {
    let mut new = document.reopened();
    assert!(new.open(document.current()));
    for (id, _) in document.graph().nodes() {
        assert_eq!(document.info(id), new.info(id), "{edit}: node {id:?}");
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
    assert!(document.drag_gizmo(curve, &handle, Move::To([1.0, 2.0, 3.0])));
    assert!(document.infos.get().is_some(), "a drag keeps the infos");
    assert_like_new(&document, "a gizmo");
    document.move_nodes(&[curve], [5.0, 5.0]);
    assert!(document.infos.get().is_some(), "a move keeps the infos");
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

/// Whatever is edited, taking it back gives the same graphs, infos and
/// preview as before, and making it again the same as after.
#[test]
fn every_edit_is_taken_back_and_made_again() {
    let mut document = Document::example();
    let [curve, circle, sweep] = nodes(&document);
    let handle = document.gizmo(curve).unwrap().handles[2].clone();
    type Change<'a> = &'a dyn Fn(&mut Document);
    let edits: [(&str, Change); 16] = [
        ("add", &|d| _ = d.add_node("curve.circle", [1.0, 2.0])),
        ("move", &|d| d.move_nodes(&[circle, sweep], [5.0, 5.0])),
        ("value", &|d| assert!(d.set_input(circle, "radius", "0.4"))),
        ("gizmo", &|d| {
            assert!(d.drag_gizmo(curve, &handle, Move::To([1.0, 2.0, 3.0])));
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
        ("use it", &|d| {
            assert!(d.open("tube"));
            d.add(NodeKind::Graph("graph".into()), [0.0, 0.0]);
        }),
        ("rename", &|d| assert!(d.rename_graph("graph", "ring"))),
        ("duplicate", &|d| {
            assert_eq!(d.duplicate_graph("tube").unwrap(), "tube 2");
        }),
        ("delete graph", &|d| assert!(d.delete_graph("tube 2"))),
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

#[test]
fn a_renamed_graph_stays_the_node_it_was() {
    let mut document = Document::example();
    let user = document.new_graph();
    let used = document.add(NodeKind::Graph("tube".into()), [0.0, 0.0]);
    document.set_display(Some(used));
    let shown = document.shown();
    assert!(shown.is_some());

    // Not to a name which is taken, or to none.
    for to in ["", "tube", user.as_str()] {
        assert!(!document.rename_graph("tube", to), "{to}");
    }
    assert!(document.rename_graph("tube", "pipe"));
    let kind = &document.graph().node(used).unwrap().kind;
    assert_eq!(*kind, NodeKind::Graph("pipe".into()));
    assert_eq!(document.info(used).unwrap().title, "pipe");
    assert_eq!(document.shown(), shown, "nothing has to run again");
    assert_like_new(&document, "user open");

    // The open graph itself.
    assert!(document.rename_graph(&user, "home"));
    assert_eq!(document.current(), "home");
    assert_like_new(&document, "renamed open");
}

#[test]
fn only_what_no_other_graph_uses_can_be_deleted() {
    let mut document = Document::example();
    let user = document.new_graph();
    // Twice, but it is one user.
    let used = [(); 2].map(|_| document.add(NodeKind::Graph("tube".into()), [0.0, 0.0]));
    let users = |d: &Document, name: &str| {
        let mut entries = d.graph_entries().iter();
        entries
            .find(|graph| graph.name == name)
            .unwrap()
            .used_by
            .clone()
    };
    assert_eq!(users(&document, "tube"), [&*user]);
    assert!(!document.delete_graph("tube"));

    document.remove_nodes(&used);
    assert!(users(&document, "tube").is_empty());
    assert!(document.delete_graph("tube"));
    assert_eq!(document.current(), user, "the open one stays open");

    // The last one stays: there is always a graph to edit.
    while let Some(next) = {
        let mut names = document.graphs().into_iter();
        names.find(|name| document.can_delete_graph(name))
    } {
        assert!(document.delete_graph(&next));
        assert!(document.graphs().contains(&document.current().to_string()));
    }
    assert_eq!(document.graphs().len(), 1);
}

#[test]
fn copies_are_numbered_on() {
    let mut document = Document::example();
    let tube = document.graph().clone();
    assert_eq!(document.duplicate_graph("tube").unwrap(), "tube 2");
    assert_eq!(document.duplicate_graph("tube 2").unwrap(), "tube 3");
    assert_eq!(document.current(), "tube 3");
    let mut copy = document.graph().clone();
    copy.name = "tube".into();
    assert_eq!(copy, tube);
    assert_eq!(document.duplicate_graph("no such graph"), None);
}

/// The graph unlinks when a link is picked up, and links when it is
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
        .info(user)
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
    let numbers = document.graph().nodes().find_map(|(id, node)| {
        let mut inputs = node.inputs.iter();
        let number = |input: &Input| matches!(input, Input::Value(Value::F32(v)) if v.len() == 1);
        let (name, _) = inputs.find(|(_, input)| number(input))?;
        Some((id, name.clone()))
    });
    let (node, input) = numbers.unwrap();
    assert!(document.set_input(node, &input, "0.375"));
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

/// Saving in another folder names the images from there, in every step to take
/// back too, or undo would bring back paths which lead nowhere.
#[test]
fn files_are_renamed_in_the_past_as_well() {
    let mut document = Document::example();
    let node = document.add_node("material.texture", [0.0, 0.0]);
    let pick = |document: &mut Document, path: &str| {
        document.begin(None);
        assert!(document.set_input(node, "image", path));
        document.end();
    };
    pick(&mut document, "a.png");
    pick(&mut document, "b.png");
    document.mark_saved();
    document.rename_files(|path| format!("../old/{path}"));
    let path = |document: &Document| document.input_text(node, "image").unwrap().0;
    assert_eq!(path(&document), "../old/b.png");
    assert!(!document.is_changed());
    assert!(document.undo());
    assert_eq!(path(&document), "../old/a.png");
    assert!(document.is_changed());
    assert!(document.redo());
    assert_eq!(path(&document), "../old/b.png");
    assert!(!document.is_changed());
}

#[test]
fn a_drag_after_saving_is_not_saved() {
    let mut document = Document::example();
    let [curve, ..] = nodes(&document);
    let drag = |document: &mut Document| {
        document.begin(Some(Edit::Moved(vec![curve])));
        document.move_nodes(&[curve], [1.0, 0.0]);
        document.end();
    };
    drag(&mut document);
    let edits = document.edits();
    document.mark_saved();
    // Still the same drag: the button was not let go.
    drag(&mut document);
    assert!(document.is_changed() && document.edits() != edits);
}

#[test]
fn a_file_opens_with_what_is_made_of_the_others() {
    let mut library = oneiroi_graph::examples::palace();
    let open = |library: &Library| {
        let document = Document::new(library.clone(), "", Shown::default());
        document.current().to_string()
    };
    assert_eq!(open(&library), "palace");
    // Broken, but still one is opened: they use each other.
    let mut user = Graph::new("b");
    user.add_node(NodeKind::Graph("a".into()));
    let mut used = Graph::new("a");
    used.add_node(NodeKind::Graph("b".into()));
    library = Library::new();
    library.insert(user);
    library.insert(used);
    assert_eq!(open(&library), "a");
}

#[test]
fn a_number_typed_in_stays_within_what_it_can_be() {
    let mut document = Document::example();
    let [_, circle, _] = nodes(&document);
    let radius = Target::Input(circle, "radius".into());
    let text = |d: &Document, target: &Target| d.fields(target).unwrap().text(0, 0);
    assert_eq!(document.fields(&radius).unwrap().quantity, Quantity::Size);
    assert!(document.set_component(&radius, 0, 0, "-2"));
    assert_eq!(text(&document, &radius), "0");

    // A parameter is what it is linked to, here and where the graph is a node,
    // through as many graphs as there are.
    assert!(document.toggle_exposed(circle, "radius"));
    let param = Target::Param("radius".into());
    assert_eq!(document.fields(&param).unwrap().quantity, Quantity::Size);
    let mut used = "tube".to_string();
    for _ in 0..2 {
        let user = document.new_graph();
        let node = document.add(NodeKind::Graph(used), [0.0, 0.0]);
        document.set_display(Some(node));
        let input = Target::Input(node, "radius".into());
        assert_eq!(document.fields(&input).unwrap().quantity, Quantity::Size);
        assert!(document.set_component(&input, 0, 0, "-2"));
        assert_eq!(text(&document, &input), "0");
        assert!(document.toggle_exposed(node, "radius"));
        used = user;
    }
}

/// The examples were made before there were limits, by people who knew what works.
#[test]
fn the_limits_allow_every_value_of_the_examples() {
    let mut document = Document::example();
    let mut checked = 0;
    for name in document.graphs() {
        assert!(document.open(&name));
        let nodes: Vec<_> = document.graph().nodes().map(|(id, _)| id).collect();
        for node in nodes {
            for port in document.info(node).unwrap().inputs.clone() {
                let Some(fields) = document.fields(&Target::Input(node, port.name.clone())) else {
                    continue;
                };
                let [min, max] = fields.quantity.limits().map(f64::from);
                for element in 0..fields.len() {
                    for component in 0..fields.components.len() {
                        let value = fields.number(element, component);
                        let place = format!("{name}, {node:?} {}: {value}", port.name);
                        assert!((min..=max).contains(&value), "{place}");
                        checked += usize::from(fields.quantity != Quantity::Number);
                    }
                }
            }
        }
    }
    assert!(checked > 100, "{checked}");
}

#[test]
fn a_handle_says_what_it_changes() {
    let mut document = Document::new(Library::new(), "", Shown::default());
    let transform = document.add_node("instance.transform", [0.0, 0.0]);
    assert!(document.set_input(transform, "rotate", "0, 30.12345, 0"));
    let texts = |document: &Document| -> Vec<Vec<String>> {
        let handles = document.gizmo(transform).unwrap().handles;
        let text = |handle| document.handle_text(transform, handle);
        handles.iter().map(text).collect()
    };
    let shown = texts(&document);
    assert_eq!(shown[0], ["Translate x 0 y 0 z 0 m"]);
    // A ring says only the angle it turns.
    assert!(
        shown.contains(&vec!["Rotate y 30.123°".into()]),
        "{shown:?}"
    );
    assert_eq!(shown.last().unwrap(), &["Scale 1"]);

    let handles = document.gizmo(transform).unwrap().handles;
    let scale = handles.last().unwrap().clone();
    assert!(document.drag_gizmo(transform, &scale, Move::Value(2.5)));
    assert_eq!(texts(&document).last().unwrap(), &["Scale 2.5"]);
    // A corner changes both sides at once.
    let rectangle = document.add_node("curve.rectangle", [0.0, 0.0]);
    let corner = document.gizmo(rectangle).unwrap().handles[0].clone();
    assert_eq!(document.handle_text(rectangle, &corner).len(), 2);
}

/// A document of `ids` alone, which shows the last of them.
fn with_nodes<const N: usize>(ids: [&str; N]) -> (Document, [NodeId; N]) {
    let mut document = Document::new(Library::new(), "", Shown::default());
    let nodes = ids.map(|id| document.add_node(id, [0.0, 0.0]));
    document.set_display(nodes.last().copied());
    (document, nodes)
}

#[test]
fn a_gizmo_is_shown_where_the_nodes_after_it_put_the_shape() {
    let (mut document, [circle, moved, turned, points, references]) = with_nodes([
        "curve.circle",
        "curve.translate",
        "instance.transform",
        "points.line",
        "instance.on_points",
    ]);
    assert!(document.connect(circle, "circle", moved, "segments"));
    assert!(document.connect(moved, "segments", turned, "shape"));
    assert!(document.connect(turned, "instances", references, "shape"));
    assert!(document.connect(points, "points", references, "points"));
    assert!(document.set_input(moved, "offset", "0, 0, 3"));
    assert!(document.set_input(turned, "rotate", "0, 90, 0"));
    assert!(document.set_input(turned, "scale", "2"));
    assert!(document.set_input(points, "from", "5, 0, 0"));
    assert!(document.set_input(points, "to", "50, 0, 0"));
    assert!(document.choose(references, "align", "position"));

    let at = |document: &Document, node, point| document.placement(node).point(point);
    let near = |a: Vec3, b: Vec3| assert!(a.distance(b) < 1e-4, "{a} is not {b}");
    // The point goes to (1, 0, 3), turned to (3, 0, -1), twice as far away and
    // then to the first of the points.
    near(at(&document, circle, Vec3::X), Vec3::new(11.0, 0.0, -2.0));
    near(at(&document, moved, Vec3::X), Vec3::new(5.0, 0.0, -2.0));
    // The last one puts the others, and is not put anywhere itself.
    near(at(&document, turned, Vec3::X), Vec3::new(6.0, 0.0, 0.0));
    near(at(&document, points, Vec3::X), Vec3::X);
    near(at(&document, references, Vec3::X), Vec3::X);

    // What is shown before all of it is not put anywhere either.
    document.set_display(Some(moved));
    near(at(&document, circle, Vec3::X), Vec3::new(1.0, 0.0, 3.0));
}

#[test]
fn a_linked_input_is_dragged_where_its_value_comes_from() {
    let (mut document, [height, combine, transform]) =
        with_nodes(["value.math", "value.combine_xyz", "instance.transform"]);
    assert!(document.set_input(height, "a", "2"));
    assert!(document.set_input(height, "b", "0.5"));
    assert!(document.connect(height, "values", combine, "y"));
    assert!(document.connect(combine, "vectors", transform, "translate"));
    assert!(document.set_input(combine, "x", "1"));

    let gizmo = document.gizmo(transform).unwrap();
    let y = 2.5;
    // Where it is by now is calculated, so only what is typed in moves: `x` and
    // `z`, and the plane of both.
    assert!(
        gizmo
            .handles
            .iter()
            .all(|handle| handle.at == [1.0, y, 0.0])
    );
    let moves: Vec<_> = gizmo
        .handles
        .iter()
        .filter(|handle| handle.port == "translate")
        .map(|handle| handle.constraint)
        .collect();
    assert_eq!(
        moves,
        [
            Constraint::Axis([1.0, 0.0, 0.0]),
            Constraint::Axis([0.0, 0.0, 1.0]),
            Constraint::Plane([0.0, 1.0, 0.0])
        ]
    );
    assert_eq!(gizmo.guides, [Guide::Point([1.0, y, 0.0])]);

    assert!(document.drag_gizmo(transform, &gizmo.handles[0], Move::To([4.0, y, 0.0])));
    assert_eq!(document.input_text(combine, "x").unwrap().0, "4");
    assert_eq!(
        document.gizmo(transform).unwrap().handles[0].at,
        [4.0, y, 0.0]
    );
    assert_like_new(&document, "a linked gizmo");
    // It can not be dragged where it can not go.
    assert!(!document.drag_gizmo(transform, &gizmo.handles[0], Move::To([4.0, 9.0, 0.0])));

    // A parameter is dragged as what it is while the graph is edited.
    assert!(document.toggle_exposed(transform, "scale"));
    let scale = document.gizmo(transform).unwrap().handles.pop().unwrap();
    assert!(document.drag_gizmo(transform, &scale, Move::Value(3.0)));
    assert_eq!(document.param_text("scale").unwrap(), "3");

    // Seen with another value, the handle is about that, and the graph keeps its own.
    let seen = BTreeMap::from([("scale".into(), vec![5f32.to_bits()])]);
    document.see_with(seen);
    let scale = document.gizmo(transform).unwrap().handles.pop().unwrap();
    assert_eq!(scale.number().unwrap().1, 5.0);
    let edits = document.dragged(transform, &[(&scale, Move::Value(6.0))]);
    let edit = (Target::Param("scale".into()), vec![6f32.to_bits()]);
    assert_eq!(edits.unwrap(), [edit]);
    assert_eq!(document.param_text("scale").unwrap(), "3");
}

#[test]
fn the_gizmos_of_real_graphs_are_placed() {
    let names: Vec<String> = examples::library()
        .iter()
        .map(|graph| graph.name.clone())
        .collect();
    let mut placed = 0;
    for name in names {
        let document = Document::new(examples::library(), &name, Shown::default());
        for (id, _) in document.graph().nodes() {
            let Some(gizmo) = document.gizmo(id) else {
                continue;
            };
            let place = document.placement(id);
            assert!(place.offset.is_finite() && place.rotation().is_normalized());
            placed += usize::from(place != Similarity::IDENTITY);
            let finite = |at: &[f32; 3]| at.iter().all(|value| value.is_finite());
            assert!(gizmo.handles.iter().all(|handle| finite(&handle.at)));
        }
    }
    assert!(placed > 20, "only {placed} are put anywhere");
}

#[test]
fn several_handles_are_one_edit() {
    let (mut document, [points]) = with_nodes(["value.vec3"]);
    assert!(document.set_input(points, "values", "0, 0, 0, 1, 1, 1, 2, 2, 2"));
    let edits = document.edits();
    let handles = document.gizmo(points).unwrap().handles;
    let moves = [
        (&handles[0], Move::To([5.0, 0.0, 0.0])),
        (&handles[2], Move::To([2.0, 7.0, 2.0])),
    ];
    assert!(document.drag_handles(points, &moves));
    let text = document.input_text(points, "values").unwrap().0;
    assert_eq!(text, "5, 0, 0, 1, 1, 1, 2, 7, 2");
    assert_eq!(document.edits(), edits + 1);
}

#[test]
fn what_somebody_else_changed_is_taken_over() {
    let mut document = Document::example();
    let before = document.library().clone();
    let shown = document.shown();
    let circle = document.add_node("curve.circle", [0.0, 0.0]);
    document.set_display(Some(circle));
    assert_ne!(document.shown(), shown);
    assert!(document.info(circle).is_some());

    document.replace(before.clone());
    assert_eq!(document.current(), "tube");
    assert_eq!(document.shown(), shown);
    assert!(document.info(circle).is_none());
    assert!(!document.can_undo());
    assert!(!document.is_changed());

    // Without the open graph another one is opened.
    let mut without = before;
    without.remove("tube");
    document.replace(without);
    assert_ne!(document.current(), "tube");
    assert!(!document.graphs().contains(&"tube".to_string()));
}

#[test]
fn numbers_are_set_as_they_are() {
    let mut document = Document::example();
    let circle = document.add_node("curve.circle", [0.0, 0.0]);
    let radius = Target::Input(circle, "radius".into());
    let word = 2.5f32.to_bits();
    assert!(document.set_words(&radius, &[word]));
    assert_eq!(document.words(&radius), Some(vec![word]));
    assert_eq!(document.fields(&radius).unwrap().text(0, 0), "2.5");
    // One number is what it takes.
    assert!(!document.set_words(&radius, &[word, word]));
    // One to pick from is a number too.
    let math = document.add_node("value.math", [0.0, 0.0]);
    let info = document.info(math).unwrap();
    let choice = info.inputs.iter().find(|port| !port.choices.is_empty());
    let choice = Target::Input(math, choice.unwrap().name.clone());
    assert!(document.fields(&choice).is_none());
    assert!(document.set_words(&choice, &[1]));
    assert_eq!(document.words(&choice), Some(vec![1]));
}

#[test]
fn every_wire_is_a_link() {
    let mut document = Document::example();
    let links = document.links();
    let output = document.graph().output_node().unwrap();
    assert!(links.iter().any(|link| link.to == output));
    for link in &links {
        let [from, to] = [link.from, link.to].map(|id| document.info(id).unwrap());
        assert!(from.outputs.iter().any(|port| port.name == link.output));
        assert!(to.inputs.iter().any(|port| port.name == link.input));
    }
    let first = links[0].clone();
    document.disconnect(first.from, &first.output, first.to, &first.input);
    assert_eq!(document.links().len(), links.len() - 1);
    assert!(!document.links().contains(&first));
}

#[test]
fn copied_nodes_are_pasted_into_another_graph() {
    let mut document = Document::example();
    let output = document.graph().output_node().unwrap();
    assert_eq!(document.copy(&[output]), None);
    let all: Vec<_> = document.graph().nodes().map(|(id, _)| id).collect();
    let text = document.copy(&all).unwrap();
    let links = document.links();
    let inside = links.iter().filter(|link| link.to != output).count();

    document.new_graph();
    let before = document.graph().nodes().count();
    let pasted = document.paste(&text, [1000.0, 500.0]);
    assert_eq!(pasted.len(), all.len() - 1);
    assert_eq!(document.graph().nodes().count(), before + pasted.len());
    assert_eq!(document.links().len(), inside);
    // They are around the point, as far from each other as before.
    let places = pasted.iter().map(|id| document.graph().node(*id).unwrap());
    let places: Vec<_> = places.map(|node| node.meta.position).collect();
    for axis in [0, 1] {
        let place = places.iter().map(|place| place[axis]);
        let ends = place.clone().fold(f32::MAX, f32::min) + place.fold(f32::MIN, f32::max);
        assert!((ends * 0.5 - [1000.0, 500.0][axis]).abs() < 1e-2);
    }
    assert!(document.paste("no graph", [0.0; 2]).is_empty());
    assert_like_new(&document, "paste");
}

#[test]
fn a_graph_is_not_pasted_into_itself() {
    let mut document = Document::example();
    let tube = document.current().to_string();
    let user = document.new_graph();
    let node = document.add(NodeKind::Graph(tube.clone()), [0.0; 2]);
    let circle = document.add_node("curve.circle", [0.0; 2]);
    let text = document.copy(&[node, circle]).unwrap();
    assert_eq!(document.paste(&text, [0.0; 2]).len(), 2);
    assert!(document.open(&tube));
    let pasted = document.paste(&text, [0.0; 2]);
    assert_eq!(pasted.len(), 1);
    assert_eq!(document.info(pasted[0]).unwrap().title, "Circle");
    assert!(document.open(&user));
}

#[test]
fn a_duplicated_node_is_next_to_the_original() {
    let mut document = Document::example();
    let link = document.links().into_iter().next().unwrap();
    let place = |document: &Document, id| document.graph().node(id).unwrap().meta.position;
    let at = place(&document, link.to);
    let copy = document.duplicate_nodes(&[link.to], [30.0, 20.0]);
    assert_eq!(copy.len(), 1);
    assert_eq!(place(&document, copy[0]), [at[0] + 30.0, at[1] + 20.0]);
    let same = document.links().into_iter().filter(|other| {
        other.to == copy[0] && other.from == link.from && other.input == link.input
    });
    assert_eq!(same.count(), 1);
    assert_like_new(&document, "duplicate");
}

#[test]
fn a_renamed_pin_stays_linked_where_the_graph_is_a_node() {
    let mut document = Document::example();
    let circle = document
        .graph()
        .nodes()
        .find_map(|(id, node)| (node.kind == NodeKind::Node("curve.circle".into())).then_some(id));
    assert!(document.toggle_exposed(circle.unwrap(), "radius"));
    let param = "radius";
    let output = document.graph().outputs()[0].name.clone();
    let user = document.new_graph();
    let node = document.add(NodeKind::Graph("tube".into()), [0.0; 2]);
    let [from, to] = [
        document.graph().input_node(),
        document.graph().output_node(),
    ];
    assert!(document.connect(from.unwrap(), NEW_PORT, node, param));
    assert!(document.connect(node, &output, to.unwrap(), NEW_PORT));
    let shown = document.shown();
    assert!(shown.is_some());
    let before = document.library().clone();

    assert!(document.open("tube"));
    document.begin(None);
    assert!(document.rename_param(param, "how wide"));
    assert!(document.rename_output(&output, "pipe"));
    document.end();
    assert!(document.open(&user));
    assert_eq!(document.shown(), shown, "it runs the same");
    let links = document.links();
    assert!(
        links
            .iter()
            .any(|link| link.to == node && link.input == "how wide")
    );
    assert!(
        links
            .iter()
            .any(|link| link.from == node && link.output == "pipe")
    );
    assert_eq!(links.len(), 2);
    assert_like_new(&document, "renamed pins");

    // One step for all graphs.
    assert!(document.undo());
    assert_eq!(*document.library(), before);
}
