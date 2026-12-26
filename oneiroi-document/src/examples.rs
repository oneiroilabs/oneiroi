//! Something to look at when an editor starts.

use oneiroi_graph::{Graph, Library, NodeId, NodeKind, Value, examples};
use oneiroi_nodes::curve::nurbs::clamped_uniform_knots;

/// All of them: a circle swept along a curve, called `tube`, and in a second
/// graph small rings put onto points along the same curve; a fence, a meadow,
/// a palace and a city of graphs which use each other.
pub fn library() -> Library {
    let mut library = Library::new();
    library.insert(tube());
    library.insert(references());
    library.insert(examples::fence());
    for example in [examples::meadow(), examples::palace(), examples::city()] {
        for graph in example.iter() {
            library.insert(graph.clone());
        }
    }
    library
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

pub(crate) fn place(graph: &mut Graph, positions: &[(NodeId, [f32; 2])]) {
    for (node, position) in positions {
        graph.node_mut(*node).unwrap().meta.position = *position;
    }
}

/// A circle swept along a curve.
pub fn tube() -> Graph {
    let mut graph = Graph::new("tube");
    let curve = example_curve(&mut graph);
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
    place(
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
/// poses along the curve of the tube.
pub fn references() -> Graph {
    let mut graph = Graph::new("instances");
    let curve = example_curve(&mut graph);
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
    place(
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
