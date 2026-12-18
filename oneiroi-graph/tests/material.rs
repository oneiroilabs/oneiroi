//! Materials in graphs: values per pixel, Material Output and Set Material.

use std::collections::HashMap;

use oneiroi_core::{
    engine::Engine,
    material::{AlphaMode, Faces, MaterialSettings, standard_material, validate},
    node::NodeRegistry,
    program::{Program, ProgramId, ProgramSet},
};
use oneiroi_graph::{Context, Graph, Library, LowerErrorKind, NodeId, Value};
use oneiroi_nodes::curve::nurbs::clamped_uniform_knots;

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

fn lower(
    graph: &Graph,
    programs: &ProgramSet,
) -> Result<Program, (Option<NodeId>, Option<String>, LowerErrorKind)> {
    graph
        .lower(Context {
            registry: &registry(),
            programs,
            graphs: &HashMap::new(),
        })
        .map_err(|error| (error.node, error.port, error.kind))
}

struct Nodes {
    curve: NodeId,
    sweep: NodeId,
    noise: NodeId,
    mix: NodeId,
    output: NodeId,
    set: Option<NodeId>,
}

/// A circle swept along a curve, and a material which mixes two colors by
/// a noise of the rest position. With `set`, the surface is drawn with it.
fn tube(set: bool) -> (Graph, Nodes) {
    let mut graph = Graph::new("tube");
    let curve = graph.add("curve.nurbs");
    graph
        .set(curve, "points", Value::F32(POINTS.as_flattened().to_vec()))
        .unwrap();
    graph
        .set(curve, "knots", Value::F32(clamped_uniform_knots(5)))
        .unwrap();
    let circle = graph.add("curve.circle");
    graph.set(circle, "radius", 0.25f32).unwrap();
    let sweep = graph.add("curve.sweep");
    graph.connect(curve, "segments", sweep, "spine").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();

    let position = graph.add("material.position");
    graph.set(position, "space", 1u32).unwrap();
    let noise = graph.add("value.noise");
    graph
        .connect(position, "position", noise, "vectors")
        .unwrap();
    graph.set(noise, "scale", 4.0f32).unwrap();
    let mix = graph.add("value.mix");
    graph.connect(noise, "values", mix, "factor").unwrap();
    graph
        .set(mix, "a", Value::F32(vec![0.1, 0.2, 0.3]))
        .unwrap();
    graph
        .set(mix, "b", Value::F32(vec![0.9, 0.8, 0.7]))
        .unwrap();
    let output = graph.add("material.output");
    graph.connect(mix, "vectors", output, "base_color").unwrap();
    graph.set(output, "perceptual_roughness", 0.75f32).unwrap();

    let set = set.then(|| {
        let set = graph.add("material.set");
        graph.connect(sweep, "surface", set, "shape").unwrap();
        graph.connect(output, "material", set, "material").unwrap();
        graph.add_output("surface", set, "shape").unwrap();
        set
    });
    if set.is_none() {
        graph.add_output("surface", sweep, "surface").unwrap();
    }
    (
        graph,
        Nodes {
            curve,
            sweep,
            noise,
            mix,
            output,
            set,
        },
    )
}

/// Lowers `graph` into `engine`, runs it, and gives the program and the
/// values of the constants of every material, in the order the shader
/// reads them, as words.
fn run(engine: &mut Engine, graph: &Graph) -> (ProgramId, Vec<Vec<Vec<u32>>>) {
    let program = lower(graph, engine.programs()).unwrap();
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let program = engine.programs().get(id);
    let constants = program
        .materials
        .iter()
        .map(|material| {
            material
                .constants
                .iter()
                .map(|output| {
                    let name = &program.outputs[*output as usize].name;
                    engine.read::<u32>(&instance, name).unwrap().to_vec()
                })
                .collect()
        })
        .collect();
    (id, constants)
}

#[test]
fn setting_a_material_adds_no_work_and_keeps_the_shape() {
    let programs = ProgramSet::default();
    let bare = lower(&tube(false).0, &programs).unwrap();
    let drawn = lower(&tube(true).0, &programs).unwrap();

    // The same operations, the noise, the mix and the material none of them.
    assert_eq!(bare.ops.len(), drawn.ops.len());
    let surface = |program: &Program| program.slot(program.outputs[0].slot).ty;
    assert_eq!(surface(&bare), surface(&drawn));
    assert_eq!(bare.outputs[0].material, None);
    assert_eq!(drawn.outputs[0].material, Some(0));
    // The constants of the material come behind it, and only along with it.
    assert_eq!(bare.outputs.len(), 1);
    assert!(drawn.outputs[1..].iter().all(|output| output.hidden));

    // The shape is the same value, computed the same way.
    let mut engine = Engine::default();
    let (bare, drawn) = (engine.add_program(bare), engine.add_program(drawn));
    let (mut bare, mut drawn) = (engine.instantiate(bare), engine.instantiate(drawn));
    engine.evaluate([&mut bare, &mut drawn]);
    assert_eq!(
        engine.output_key(&bare, "surface"),
        engine.output_key(&drawn, "surface")
    );
}

#[test]
fn the_shader_is_valid_and_reads_what_was_linked() {
    let mut engine = Engine::default();
    let (graph, _) = tube(true);
    let (id, constants) = run(&mut engine, &graph);
    let program = engine.programs().get(id);
    let material = program.material(0).unwrap();
    validate(&material.wgsl).unwrap();
    for read in [
        "input.rest_position",
        "noise_pixels(",
        "value_mix(",
        "material_position(",
    ] {
        assert!(material.wgsl.contains(read), "{read} in {}", material.wgsl);
    }
    // Nothing per pixel reads the world position or the normal.
    assert!(!material.wgsl.contains("input.normal"));
    assert_eq!(material.settings.alpha_mode, AlphaMode::Opaque);
    // Scale, detail and roughness of the noise, the two colors, and then
    // the alpha, cutoff, metallic, roughness, reflectance, emissive and
    // occlusion typed in or left at their defaults.
    let words = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(constants[0].len(), 12);
    assert_eq!(constants[0][0], words(&[4.0]));
    assert_eq!(constants[0][3], words(&[0.1, 0.2, 0.3]));
    assert_eq!(constants[0][4], words(&[0.9, 0.8, 0.7]));
    assert_eq!(constants[0][8], words(&[0.75]));
}

#[test]
fn a_value_typed_in_changes_a_constant_and_no_shader() {
    let programs = ProgramSet::default();
    let (mut graph, nodes) = tube(true);
    let before = lower(&graph, &programs).unwrap();
    graph.set(nodes.noise, "scale", 9.0f32).unwrap();
    graph
        .set(nodes.mix, "b", Value::F32(vec![0.0, 0.0, 1.0]))
        .unwrap();
    graph.set(nodes.output, "metallic", 1.0f32).unwrap();
    let after = lower(&graph, &programs).unwrap();
    assert_eq!(after.materials[0].structure, before.materials[0].structure);
    assert_eq!(after.materials[0].wgsl, before.materials[0].wgsl);
    // The program is another one, which gives other constants.
    assert_ne!(after.hash, before.hash);

    // A setting or a node linked in instead makes another shader.
    let (mut masked, nodes) = tube(true);
    masked.set(nodes.output, "alpha_mode", 1u32).unwrap();
    let masked = lower(&masked, &programs).unwrap();
    assert_eq!(masked.materials[0].wgsl, before.materials[0].wgsl);
    assert_ne!(masked.materials[0].structure, before.materials[0].structure);
    assert_eq!(masked.materials[0].settings.alpha_mode, AlphaMode::Mask);
    assert_eq!(masked.materials[0].settings.faces, Faces::Front);

    let (mut rough, nodes) = tube(true);
    rough
        .connect(nodes.noise, "values", nodes.output, "perceptual_roughness")
        .unwrap();
    let rough = lower(&rough, &programs).unwrap();
    assert_ne!(rough.materials[0].structure, before.materials[0].structure);
    // The noise is worked out once, for both fields.
    assert_eq!(
        rough.materials[0].wgsl.matches("= noise_pixels(").count(),
        1
    );
}

#[test]
fn single_values_pick_the_kernel_and_values_per_pixel_the_shader() {
    let mut engine = Engine::default();
    let mut graph = Graph::new("math");
    let math = graph.add("value.math");
    graph.set(math, "a", Value::F32(vec![1.0, 2.0])).unwrap();
    graph.set(math, "b", 3.0f32).unwrap();
    graph.set(math, "operation", 2u32).unwrap();
    graph.add_output("values", math, "values").unwrap();
    let program = lower(&graph, engine.programs()).unwrap();
    assert!(program.materials.is_empty());
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    assert_eq!(engine.read::<f32>(&instance, "values").unwrap(), [3.0, 6.0]);

    // The same node of the normal goes into the shader, with b and the
    // operation as they are.
    let (mut graph, nodes) = tube(true);
    let normal = graph.add("material.normal");
    let separate = graph.add("value.separate_xyz");
    graph
        .connect(normal, "normal", separate, "vectors")
        .unwrap();
    let math = graph.add("value.math");
    graph.connect(separate, "y", math, "a").unwrap();
    graph.set(math, "b", 3.0f32).unwrap();
    graph.set(math, "operation", 5u32).unwrap();
    graph
        .connect(math, "values", nodes.output, "metallic")
        .unwrap();
    let program = lower(&graph, engine.programs()).unwrap();
    let wgsl = &program.materials[0].wgsl;
    assert!(wgsl.contains("value_math("), "{wgsl}");
    assert!(wgsl.contains(", 5u)"), "{wgsl}");
    assert!(wgsl.contains(".y;"), "{wgsl}");
    validate(wgsl).unwrap();
}

#[test]
fn a_list_is_no_value_per_pixel() {
    let (mut graph, nodes) = tube(true);
    let math = graph.add("value.math");
    graph.connect(nodes.noise, "values", math, "a").unwrap();
    graph.set(math, "b", Value::F32(vec![1.0, 2.0])).unwrap();
    graph
        .connect(math, "values", nodes.output, "alpha")
        .unwrap();
    let (node, port, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(
        (node, port.as_deref(), kind),
        (Some(math), Some("b"), LowerErrorKind::ListPerPixel)
    );
}

#[test]
fn a_value_per_pixel_goes_nowhere_but_into_a_material() {
    // Not into a node which works on lists.
    let (mut graph, nodes) = tube(true);
    let moved = graph.add("instance.transform");
    graph
        .connect(nodes.sweep, "surface", moved, "shape")
        .unwrap();
    graph
        .connect(nodes.noise, "values", moved, "scale")
        .unwrap();
    graph.add_output("moved", moved, "instances").unwrap();
    let (node, port, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(
        (node, port.as_deref(), kind),
        (Some(moved), Some("scale"), LowerErrorKind::NotStored)
    );

    // Not out of a graph.
    let (mut graph, nodes) = tube(true);
    graph.add_output("noise", nodes.noise, "values").unwrap();
    let (_, _, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(kind, LowerErrorKind::NotStored);
}

#[test]
fn a_choice_in_a_shader_is_picked_not_linked() {
    let (mut graph, nodes) = tube(true);
    let math = graph.add("value.math");
    graph.connect(nodes.noise, "values", math, "a").unwrap();
    graph.expose(math, "operation", "operation", None).unwrap();
    graph
        .connect(math, "values", nodes.output, "alpha")
        .unwrap();
    let (node, port, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(
        (node, port.as_deref(), kind),
        (Some(math), Some("operation"), LowerErrorKind::LinkedChoice)
    );
}

#[test]
fn copies_of_a_shape_keep_its_material() {
    let (mut graph, nodes) = tube(true);
    let frames = graph.add("curve.sample");
    graph
        .connect(nodes.curve, "segments", frames, "segments")
        .unwrap();
    graph.set(frames, "count", 4u32).unwrap();
    let copies = graph.add("instance.on_points");
    graph.connect(frames, "frames", copies, "points").unwrap();
    graph
        .connect(nodes.set.unwrap(), "shape", copies, "shape")
        .unwrap();
    let moved = graph.add("instance.transform");
    graph.connect(copies, "instances", moved, "shape").unwrap();
    graph.add_output("copies", moved, "instances").unwrap();
    // The frames have nothing to do with the material.
    graph.add_output("frames", frames, "frames").unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    let material = |name: &str| program.outputs[program.output_index(name).unwrap()].material;
    assert_eq!(material("surface"), Some(0));
    assert_eq!(material("copies"), Some(0));
    assert_eq!(material("frames"), None);
    // One material, however many outputs are drawn with it.
    assert_eq!(program.materials.len(), 1);
}

#[test]
fn shapes_of_two_materials_stay_apart_when_joined() {
    let (mut graph, nodes) = tube(true);
    let red = graph.add("material.output");
    graph
        .set(red, "base_color", Value::F32(vec![1.0, 0.0, 0.0]))
        .unwrap();
    let set = graph.add("material.set");
    graph.connect(nodes.sweep, "surface", set, "shape").unwrap();
    graph.connect(red, "material", set, "material").unwrap();
    let join = graph.add_node(oneiroi_graph::NodeKind::Join);
    graph
        .connect(nodes.set.unwrap(), "shape", join, "+")
        .unwrap();
    graph.connect(set, "shape", join, "+").unwrap();
    graph.connect(nodes.sweep, "surface", join, "+").unwrap();
    graph
        .add_output("together", join, oneiroi_graph::JOINED)
        .unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    let together: Vec<_> = program
        .visible_outputs()
        .filter(|output| output.name == "together")
        .map(|output| output.material)
        .collect();
    assert_eq!(together.len(), 3, "{together:?}");
    assert!(together.contains(&None));
    let materials: Vec<_> = together.iter().flatten().collect();
    assert_eq!(materials.len(), 2);
    assert_ne!(materials[0], materials[1]);
    let (a, b) = (
        &program.materials[*materials[0] as usize],
        &program.materials[*materials[1] as usize],
    );
    assert_ne!(a.structure, b.structure);
    // Red is a constant: its shader reads no noise.
    assert!(a.wgsl.contains("noise_pixels(") != b.wgsl.contains("noise_pixels("));
}

#[test]
fn a_material_set_in_a_graph_comes_out_of_it() {
    let (mut inner, nodes) = tube(true);
    inner
        .expose(nodes.noise, "scale", "scale", Some(4.0f32.into()))
        .unwrap();
    let mut outer = Graph::new("outer");
    let call = outer.add_graph("tube");
    outer.set(call, "scale", 7.0f32).unwrap();
    outer.add_output("tube", call, "surface").unwrap();

    let mut library = Library::new();
    library.insert(inner);
    library.insert(outer);
    let mut engine = Engine::default();
    let lowered = library
        .lower_into(&registry(), engine.programs_mut())
        .unwrap();
    let (inner, outer) = (lowered["tube"], lowered["outer"]);
    let (inner_program, outer_program) =
        (engine.programs().get(inner), engine.programs().get(outer));
    let (inner_material, outer_material) = (
        inner_program.material(0).unwrap(),
        outer_program.material(0).unwrap(),
    );
    assert_eq!(inner_material.structure, outer_material.structure);
    // Hidden outputs are no outputs anybody reads.
    assert_eq!(outer_program.visible_outputs().count(), 1);

    // The scale the outer graph gives is what the material reads.
    let constants = outer_material.constants.clone();
    let mut instance = engine.instantiate(outer);
    engine.evaluate([&mut instance]);
    let program = engine.programs().get(outer);
    let scale = &program.outputs[constants[0] as usize].name;
    assert_eq!(engine.read::<f32>(&instance, scale).unwrap(), [7.0]);
}

/// A tube drawn with a Standard Material of `base_color`, and the node.
fn standard_tube(base_color: [f32; 3]) -> (Graph, NodeId) {
    let (mut graph, nodes) = tube(false);
    let standard = graph.add("material.standard");
    graph
        .set(standard, "base_color", Value::F32(base_color.to_vec()))
        .unwrap();
    let set = graph.add("material.set");
    graph.connect(nodes.sweep, "surface", set, "shape").unwrap();
    graph
        .connect(standard, "material", set, "material")
        .unwrap();
    graph.remove_output("surface");
    graph.add_output("surface", set, "shape").unwrap();
    (graph, standard)
}

#[test]
fn every_standard_material_of_the_same_settings_shares_its_shader() {
    let mut engine = Engine::default();
    let (graph, standard) = standard_tube([0.2, 0.4, 0.6]);
    let (id, constants) = run(&mut engine, &graph);
    let material = engine.programs().get(id).material(0).unwrap().clone();
    validate(&material.wgsl).unwrap();
    // The shader compiled up front.
    let settings = MaterialSettings::default();
    assert_eq!(material.settings, settings);
    assert_eq!(material.wgsl, standard_material(&settings).wgsl);
    assert_eq!(material.structure, standard_material(&settings).structure);
    // Every input but the settings is a constant, the choice of the mask too.
    assert_eq!(constants[0].len(), 15);
    let words = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(constants[0][0], words(&[0.2, 0.4, 0.6]));
    assert_eq!(constants[0][12], vec![0]);

    // Other values, a mask among them, the same shader.
    let (mut other, standard_other) = standard_tube([1.0, 0.0, 0.0]);
    other.set(standard_other, "mask", 2u32).unwrap();
    other
        .set(standard_other, "tint", Value::F32(vec![0.1, 0.2, 0.3]))
        .unwrap();
    let (other_id, other_constants) = run(&mut engine, &other);
    let other = engine.programs().get(other_id).material(0).unwrap();
    assert_eq!(other.structure, material.structure);
    assert_eq!(other_constants[0][12], vec![2]);
    assert_eq!(other_constants[0][8], words(&[0.1, 0.2, 0.3]));

    // A setting makes another one.
    let mut masked = graph.clone();
    masked.set(standard, "alpha_mode", 1u32).unwrap();
    let masked = lower(&masked, engine.programs()).unwrap();
    assert_ne!(masked.materials[0].structure, material.structure);
    assert_eq!(masked.materials[0].settings.alpha_mode, AlphaMode::Mask);
}

#[test]
fn a_standard_material_takes_no_values_per_pixel() {
    let (mut graph, standard) = standard_tube([0.2, 0.4, 0.6]);
    let normal = graph.add("material.normal");
    graph
        .connect(normal, "normal", standard, "base_color")
        .unwrap();
    let (node, port, _) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(
        (node, port.as_deref()),
        (Some(standard), Some("base_color"))
    );
    // A value worked out on the graph is a constant like one typed in.
    let (mut graph, standard) = standard_tube([0.2, 0.4, 0.6]);
    let combine = graph.add("value.combine_xyz");
    graph.set(combine, "x", 0.5f32).unwrap();
    graph
        .connect(combine, "vectors", standard, "base_color")
        .unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    assert_eq!(program.materials.len(), 1);
}
