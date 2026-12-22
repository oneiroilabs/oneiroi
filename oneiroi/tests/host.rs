//! What a host does with oneiroi, with nothing but this crate: it reads a
//! saved graph, runs it and follows a parameter.
#![cfg(feature = "graph")]

use std::collections::HashMap;

use oneiroi::{
    engine::Engine,
    glam::Vec3,
    graph::{Context, Graph, Value},
    node::NodeRegistry,
    nodes::{self, curve::nurbs::clamped_uniform_knots},
};

/// A tube along the x axis, as the file an editor saves.
fn saved_tube() -> String {
    let mut graph = Graph::new("tube");
    let curve = graph.add("curve.nurbs");
    let points: Vec<f32> = (0..4).flat_map(|x| [x as f32, 0., 0., 1.]).collect();
    graph.set(curve, "points", Value::F32(points)).unwrap();
    graph
        .set(curve, "knots", Value::F32(clamped_uniform_knots(4)))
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
    graph.add_output("positions", mesh, "positions").unwrap();
    graph.to_json()
}

/// How far the vertices of the tube are from its axis, at most.
fn widest(positions: &[Vec3]) -> f32 {
    positions.iter().map(|p| p.y.hypot(p.z)).fold(0., f32::max)
}

#[test]
fn a_saved_graph_runs_and_follows_its_parameter() {
    let mut registry = NodeRegistry::new();
    nodes::register(&mut registry);
    let mut engine = Engine::default();

    let graph = Graph::from_json(&saved_tube()).unwrap();
    let program = graph
        .lower(Context {
            registry: &registry,
            programs: engine.programs(),
            graphs: &HashMap::new(),
        })
        .unwrap();
    let program = engine.add_program(program);
    let mut tube = engine.instantiate(program);

    for radius in [0.25, 0.5] {
        engine.set_param(&mut tube, "radius", &[radius]).unwrap();
        engine.evaluate([&mut tube]);
        let positions = engine.read::<Vec3>(&tube, "positions").unwrap();
        let wide = widest(positions);
        assert!((wide - radius).abs() < 1e-4, "{wide} instead of {radius}");
    }
}
