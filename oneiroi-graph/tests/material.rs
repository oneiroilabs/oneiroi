//! Materials in graphs: values per pixel, Material Output and Set Material.

use std::collections::HashMap;

use oneiroi_core::{
    engine::Engine,
    material::{
        AlphaMode, Baking, ColorSpace, Faces, MAX_MATERIAL_TEXTURES, MaterialSettings,
        standard_material, validate,
    },
    node::NodeRegistry,
    program::{Op, OpKind, Program, ProgramId, ProgramSet, SlotId, SlotSource},
};
use oneiroi_graph::{Context, Graph, JOINED, Library, LowerErrorKind, NodeId, NodeKind, Value};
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
    // Scale, detail, roughness and tile of the noise, the two colors, and then
    // the alpha, cutoff, metallic, roughness, reflectance, emissive and
    // occlusion typed in or left at their defaults.
    let words = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(constants[0].len(), 13);
    assert_eq!(constants[0][0], words(&[4.0]));
    assert_eq!(constants[0][3], words(&[0.0]));
    assert_eq!(constants[0][4], words(&[0.1, 0.2, 0.3]));
    assert_eq!(constants[0][5], words(&[0.9, 0.8, 0.7]));
    assert_eq!(constants[0][9], words(&[0.75]));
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
    // The operation is a number in the shader, and what the call is given.
    let operation = wgsl
        .lines()
        .find_map(|line| line.trim().strip_prefix("let ")?.strip_suffix(" = 5u;"))
        .unwrap_or_else(|| panic!("{wgsl}"));
    assert!(
        wgsl.lines()
            .any(|line| line.contains("= value_math(")
                && line.ends_with(&format!(", {operation});"))),
        "{wgsl}"
    );
    assert!(wgsl.contains(".y;"), "{wgsl}");
    validate(wgsl).unwrap();
}

/// A ring around a place, which fades out: everything works on numbers and
/// vectors per pixel the way it does on lists.
#[test]
fn math_per_pixel_is_part_of_the_shader() {
    let mut graph = Graph::new("rings");
    let ball = graph.add("surface.sphere");
    let at = graph.add("material.position");
    let flat = graph.add("value.vector_math");
    graph.connect(at, "position", flat, "a").unwrap();
    graph
        .set(flat, "b", Value::F32(vec![1.0, 0.0, 1.0]))
        .unwrap();
    graph.set(flat, "operation", 2u32).unwrap();
    let away = graph.add("value.distance");
    graph.connect(flat, "vectors", away, "a").unwrap();
    let wave = graph.add("value.math");
    graph.connect(away, "values", wave, "a").unwrap();
    graph.set(wave, "operation", 10u32).unwrap();
    let range = graph.add("value.map_range");
    graph.connect(wave, "values", range, "value").unwrap();
    let mix = graph.add("value.mix");
    graph.connect(range, "values", mix, "factor").unwrap();
    let output = graph.add("material.output");
    graph.connect(mix, "vectors", output, "base_color").unwrap();
    let set = graph.add("material.set");
    graph.connect(ball, "surface", set, "shape").unwrap();
    graph.connect(output, "material", set, "material").unwrap();
    graph.add_output("ball", set, "shape").unwrap();

    let program = lower(&graph, &ProgramSet::default()).unwrap();
    let wgsl = &program.material(0).unwrap().wgsl;
    validate(wgsl).unwrap();
    for called in [
        "value_vector_math(",
        "value_distance(",
        "value_math(",
        "value_map_range(",
    ] {
        // Once where it is defined and once where it is called.
        assert_eq!(wgsl.matches(called).count(), 2, "{called}");
    }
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

/// The node `slot` is an output of, if it is made by one, and its op.
fn made_by(program: &Program, slot: SlotId) -> Option<&Op> {
    match program.slot(slot).source {
        SlotSource::Op { op, .. } => Some(&program.ops[op as usize]),
        SlotSource::Param(_) | SlotSource::Const { .. } => None,
    }
}

/// How many ops of `program` say yes to `which`.
fn ops(program: &Program, which: impl Fn(&OpKind) -> bool) -> usize {
    program.ops.iter().filter(|op| which(&op.kind)).count()
}

fn is_join(kind: &OpKind) -> bool {
    matches!(kind, OpKind::Join { .. })
}

/// Of every output called `name`: the inputs of the join it is a slice of,
/// and its material.
fn slices(program: &Program, name: &str) -> Vec<(Option<(u32, u32)>, Option<u32>)> {
    program
        .visible_outputs()
        .filter(|output| output.name == name)
        .map(|output| {
            let slice = made_by(program, output.slot).and_then(|op| match op.kind {
                OpKind::Slice { first, end } => Some((first, end)),
                _ => None,
            });
            (slice, output.material)
        })
        .collect()
}

/// A tube drawn with a material of one color, `set` on it.
fn colored(graph: &mut Graph, shape: (NodeId, &str), color: [f32; 3]) -> NodeId {
    let material = graph.add("material.output");
    graph
        .set(material, "base_color", Value::F32(color.to_vec()))
        .unwrap();
    let set = graph.add("material.set");
    graph.connect(shape.0, shape.1, set, "shape").unwrap();
    graph
        .connect(material, "material", set, "material")
        .unwrap();
    set
}

/// A join of `parts`, the outputs of nodes, in their order.
fn joined(graph: &mut Graph, parts: &[(NodeId, &str)]) -> NodeId {
    let join = graph.add_node(NodeKind::Join);
    for (node, output) in parts {
        graph.connect(*node, output, join, "+").unwrap();
    }
    join
}

#[test]
fn shapes_of_several_materials_are_joined_once_and_drawn_in_slices() {
    let (mut graph, nodes) = tube(true);
    let red = colored(&mut graph, (nodes.sweep, "surface"), [1., 0., 0.]);
    let join = joined(
        &mut graph,
        &[
            (nodes.set.unwrap(), "shape"),
            (red, "shape"),
            (nodes.sweep, "surface"),
        ],
    );
    graph.add_output("together", join, JOINED).unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    // One join for all of them, and a slice of it for each material, in the
    // order of the parts.
    assert_eq!(ops(&program, is_join), 1);
    let together = slices(&program, "together");
    let parts: Vec<_> = together.iter().map(|(slice, _)| *slice).collect();
    assert_eq!(parts, [Some((0, 1)), Some((1, 2)), Some((2, 3))]);
    let materials: Vec<_> = together.iter().map(|(_, material)| *material).collect();
    assert_eq!(materials[2], None);
    let (noise, red) = (materials[0].unwrap(), materials[1].unwrap());
    assert_ne!(noise, red);
    let (noise, red) = (
        &program.materials[noise as usize],
        &program.materials[red as usize],
    );
    assert_ne!(noise.structure, red.structure);
    // Red is a constant: its shader reads no noise.
    assert!(noise.wgsl.contains("noise_pixels("));
    assert!(!red.wgsl.contains("noise_pixels("));

    // Every slice is the tube it was joined of.
    let mut program = program;
    let mut index = 0;
    for output in &mut program.outputs {
        if output.name == "together" {
            output.name = format!("slice {index}");
            index += 1;
        }
    }
    let mut engine = Engine::default();
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    engine.evaluate([&mut instance]);
    let tube = engine.read::<u32>(&instance, "surface").unwrap().to_vec();
    assert!(!tube.is_empty());
    for slice in 0..3 {
        let slice = engine.read::<u32>(&instance, &format!("slice {slice}"));
        assert_eq!(slice, Some(&tube[..]));
    }
}

#[test]
fn parts_of_one_material_next_to_each_other_are_one_run() {
    let (mut graph, nodes) = tube(false);
    let surface = (nodes.sweep, "surface");
    let red = colored(&mut graph, surface, [1., 0., 0.]);
    let blue = colored(&mut graph, surface, [0., 0., 1.]);
    let join = joined(
        &mut graph,
        &[
            (red, "shape"),
            (red, "shape"),
            surface,
            (blue, "shape"),
            (red, "shape"),
        ],
    );
    graph.add_output("together", join, JOINED).unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    assert_eq!(ops(&program, is_join), 1);
    let together = slices(&program, "together");
    let parts: Vec<_> = together.iter().map(|(slice, _)| *slice).collect();
    assert_eq!(
        parts,
        [Some((0, 2)), Some((2, 3)), Some((3, 4)), Some((4, 5))]
    );
    let materials: Vec<_> = together.iter().map(|(_, material)| *material).collect();
    assert_eq!(materials[1], None);
    assert_eq!(materials[0], materials[3]);
    assert_ne!(materials[0], materials[2]);
}

#[test]
fn a_join_in_a_join_keeps_the_order_of_its_slices() {
    let (mut graph, nodes) = tube(false);
    let surface = (nodes.sweep, "surface");
    let red = colored(&mut graph, surface, [1., 0., 0.]);
    let blue = colored(&mut graph, surface, [0., 0., 1.]);
    let inner = joined(&mut graph, &[(red, "shape"), (blue, "shape")]);
    let outer = joined(&mut graph, &[(inner, JOINED), (red, "shape")]);
    graph.add_output("together", outer, JOINED).unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    let together = slices(&program, "together");
    let parts: Vec<_> = together.iter().map(|(slice, _)| *slice).collect();
    // The parts of the inner join are parts of the outer one.
    assert_eq!(parts, [Some((0, 1)), Some((1, 2)), Some((2, 3))]);
    assert_eq!(together[0].1, together[2].1);
    assert_ne!(together[0].1, together[1].1);
}

/// Curves of two materials joined and moved.
fn moved_curves() -> (Graph, NodeId) {
    let (mut graph, nodes) = tube(false);
    let curve = (nodes.curve, "segments");
    let red = colored(&mut graph, curve, [1., 0., 0.]);
    let blue = colored(&mut graph, curve, [0., 0., 1.]);
    let join = joined(&mut graph, &[(red, "shape"), (blue, "shape")]);
    let moved = graph.add("curve.translate");
    graph.connect(join, JOINED, moved, "segments").unwrap();
    graph
        .set(moved, "offset", Value::F32(vec![0., 1., 0.]))
        .unwrap();
    (graph, moved)
}

/// Whether an op is of the node `id`, or of a variant of it.
fn is_node(id: &'static str) -> impl Fn(&OpKind) -> bool {
    move |kind| {
        matches!(kind, OpKind::Node(node)
            if node.id.strip_prefix(id).is_some_and(|rest| rest.is_empty() || rest.starts_with('<')))
    }
}

#[test]
fn a_node_which_keeps_elements_where_they_are_moves_all_materials_at_once() {
    let (mut graph, moved) = moved_curves();
    graph.add_output("moved", moved, "segments").unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    assert_eq!(ops(&program, is_node("curve.translate")), 1);
    let moved = slices(&program, "moved");
    let parts: Vec<_> = moved.iter().map(|(slice, _)| *slice).collect();
    assert_eq!(parts, [Some((0, 1)), Some((1, 2))]);
    assert!(moved[0].1.is_some() && moved[1].1.is_some());
    assert_ne!(moved[0].1, moved[1].1);
    // The slices are of what the node made.
    for output in program.visible_outputs().filter(|o| o.name == "moved") {
        let slice = made_by(&program, output.slot).unwrap();
        let of = made_by(&program, slice.inputs[0]).unwrap();
        assert!(is_node("curve.translate")(&of.kind));
    }
}

#[test]
fn any_other_node_gets_the_parts_of_every_material() {
    let (mut graph, moved) = moved_curves();
    let circle = graph.add("curve.circle");
    let sweep = graph.add("curve.sweep");
    graph.connect(moved, "segments", sweep, "spine").unwrap();
    graph.connect(circle, "circle", sweep, "profile").unwrap();
    graph.add_output("swept", sweep, "surface").unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    // A sweep for each material, of the curves moved on their own: the
    // sweep of all of them is not made. The tube is swept too.
    assert_eq!(ops(&program, is_node("curve.sweep")), 3);
    let sweeps = program
        .ops
        .iter()
        .filter(|op| is_node("curve.sweep")(&op.kind));
    for op in sweeps.skip(1) {
        let spine = made_by(&program, op.inputs[0]).unwrap();
        assert!(is_node("curve.translate")(&spine.kind));
        let curve = made_by(&program, spine.inputs[0]).unwrap();
        assert!(!is_join(&curve.kind), "{:?}", curve.kind);
    }
}

#[test]
fn a_material_set_on_slices_draws_all_of_them() {
    let (mut graph, nodes) = tube(false);
    let surface = (nodes.sweep, "surface");
    let red = colored(&mut graph, surface, [1., 0., 0.]);
    let blue = colored(&mut graph, surface, [0., 0., 1.]);
    let join = joined(&mut graph, &[(red, "shape"), (blue, "shape")]);
    let green = colored(&mut graph, (join, JOINED), [0., 1., 0.]);
    graph.add_output("green", green, "shape").unwrap();
    let program = lower(&graph, &ProgramSet::default()).unwrap();
    assert_eq!(ops(&program, is_join), 1);
    let green = slices(&program, "green");
    assert_eq!(green.len(), 1);
    assert_eq!(green[0].0, None);
    let material = program.materials[green[0].1.unwrap() as usize].wgsl.clone();
    assert!(material.contains("material_constant"));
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

#[test]
fn parts_of_one_material_share_it_where_their_graph_is_used() {
    let meadow = oneiroi_graph::examples::meadow();
    let registry = registry();
    let mut engine = Engine::default();
    let programs = meadow.lower_into(&registry, engine.programs_mut()).unwrap();
    // Wood and blossoms, however many parts they are.
    let tree = meadow.get("cherry tree").unwrap();
    let mut uses = Graph::new("uses");
    let call = uses.add_graph("cherry tree");
    uses.add_output("tree", call, "tree").unwrap();
    let context = Context {
        registry: &registry,
        programs: engine.programs(),
        graphs: &programs,
    };
    let [inside, outside] = [tree, &uses].map(|graph| graph.lower(context).unwrap());
    for program in [&inside, &outside] {
        assert_eq!(program.visible_outputs().count(), 7);
        assert_eq!(program.materials.len(), 2);
    }
    // And that is what an editor is told of it.
    let carried = uses.carried(context);
    let (name, parts) = &carried[&call][0];
    assert_eq!((name.as_str(), parts.len()), ("tree", 7));
    let materials: std::collections::HashSet<_> =
        parts.iter().flat_map(|part| &part.materials).collect();
    assert_eq!(materials.len(), 2);
}

#[test]
fn a_node_tells_what_it_carries_while_others_are_broken() {
    let mut graph = Graph::new("half done");
    let circle = graph.add("curve.circle");
    let moved = graph.add("instance.transform");
    graph.connect(circle, "circle", moved, "shape").unwrap();
    let sweep = graph.add("curve.sweep");
    graph.connect(moved, "instances", sweep, "profile").unwrap();
    let (registry, programs) = (registry(), ProgramSet::default());
    let carried = graph.carried(Context {
        registry: &registry,
        programs: &programs,
        graphs: &HashMap::new(),
    });
    let [(name, parts)] = &carried[&moved][..] else {
        panic!("{carried:?}");
    };
    assert_eq!(name, "instances");
    assert_eq!(parts[0].ty.name, "instances<circle>");
    assert_eq!(parts[0].items(), oneiroi_core::node::Items::One);
    // Its spine is missing.
    assert!(!carried.contains_key(&sweep));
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

/// The tube, its base color an image read at its surface UV, and its
/// roughness the alpha of another one: `paths` of each.
fn textured(paths: [&str; 2]) -> (Graph, [NodeId; 2]) {
    let (mut graph, nodes) = tube(true);
    let uv = graph.add("material.surface_uv");
    let textures = paths.map(|path| {
        let texture = graph.add("material.texture");
        graph.connect(uv, "uv", texture, "uv").unwrap();
        graph
            .set(texture, "image", Value::Text(path.into()))
            .unwrap();
        texture
    });
    graph
        .connect(textures[0], "color", nodes.output, "base_color")
        .unwrap();
    graph
        .connect(textures[1], "alpha", nodes.output, "perceptual_roughness")
        .unwrap();
    graph.set(textures[1], "color_space", 1u32).unwrap();
    (graph, textures)
}

#[test]
fn a_material_names_the_images_it_reads_and_its_shader_does_not() {
    let programs = ProgramSet::default();
    let lowered = |paths| lower(&textured(paths).0, &programs).unwrap();
    let program = lowered(["bricks.png", "mask.png"]);
    let material = program.material(0).unwrap();
    validate(&material.wgsl).unwrap();
    let paths: Vec<_> = material
        .textures
        .iter()
        .map(|texture| (&*texture.path, texture.color))
        .collect();
    assert_eq!(
        paths,
        [
            ("bricks.png", ColorSpace::Srgb),
            ("mask.png", ColorSpace::Linear)
        ]
    );
    assert!(material.wgsl.contains("material_sample(0u"));
    assert!(material.wgsl.contains("material_sample(1u"));

    // Other files are the same shader.
    let other = lowered(["stones.png", "moss.png"]);
    let other = other.material(0).unwrap();
    assert_eq!(other.structure, material.structure);
    assert_eq!(other.wgsl, material.wgsl);
    assert_eq!(&*other.textures[0].path, "stones.png");

    // One file read the same way twice is one image.
    let same = lowered(["bricks.png", "bricks.png"]);
    let same = same.material(0).unwrap();
    assert_eq!(same.textures.len(), 2, "read as a colour and as numbers");
    let (mut graph, textures) = textured(["bricks.png", "bricks.png"]);
    graph.set(textures[1], "color_space", 0u32).unwrap();
    let once = lower(&graph, &programs).unwrap();
    assert_eq!(once.material(0).unwrap().textures.len(), 1);

    // Nothing named yet is the checker, not an error.
    let unnamed = lowered(["", "mask.png"]);
    assert_eq!(&*unnamed.material(0).unwrap().textures[0].path, "");
}

#[test]
fn an_image_without_a_uv_covers_every_patch() {
    let programs = ProgramSet::default();
    let (mut graph, textures) = textured(["bricks.png", "mask.png"]);
    let is_output = |kind: &NodeKind| matches!(kind, NodeKind::Node(id) if id == "material.output");
    let output = graph.nodes().find(|(_, node)| is_output(&node.kind));
    let (output, _) = output.expect("it has a material");
    graph.set(output, "baking", Baking::Bake as u32).unwrap();
    let linked = lower(&graph, &programs).unwrap();
    for texture in textures {
        graph.reset(texture, "uv").unwrap();
    }
    let unlinked = lower(&graph, &programs).unwrap();

    // The same material as with a Surface UV linked, baked like it too.
    let [linked, unlinked] = [&linked, &unlinked].map(|program| program.material(0).unwrap());
    assert!(linked.wgsl.contains("input.surface_uv"), "{}", linked.wgsl);
    assert_eq!(unlinked.wgsl, linked.wgsl);
    assert_eq!(unlinked.structure, linked.structure);
    assert_eq!(unlinked.textures, linked.textures);
    assert!(linked.bake.is_some());
    assert_eq!(unlinked.bake, linked.bake);

    // Any other UV which is linked is still the one it reads.
    let meters = graph.add("material.uv_meters");
    graph.connect(meters, "uv", textures[0], "uv").unwrap();
    let mixed = lower(&graph, &programs).unwrap();
    assert_ne!(mixed.material(0).unwrap().wgsl, linked.wgsl);
}

#[test]
fn an_image_is_named_not_linked_and_a_material_reads_a_few() {
    // Exposed, the image would come from somewhere else.
    let (mut graph, textures) = textured(["bricks.png", "mask.png"]);
    graph.expose(textures[0], "image", "image", None).unwrap();
    let (node, port, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(
        (node, port.as_deref(), kind),
        (
            Some(textures[0]),
            Some("image"),
            LowerErrorKind::LinkedImage
        )
    );

    // Nine images mixed into one color are one too many.
    let (mut graph, nodes) = tube(true);
    let uv = graph.add("material.surface_uv");
    let mut color = None;
    for image in 0..=MAX_MATERIAL_TEXTURES {
        let texture = graph.add("material.texture");
        graph.connect(uv, "uv", texture, "uv").unwrap();
        graph
            .set(texture, "image", Value::Text(format!("{image}.png")))
            .unwrap();
        color = Some(match color {
            None => (texture, "color"),
            Some((before, output)) => {
                let mix = graph.add("value.mix");
                graph.connect(before, output, mix, "a").unwrap();
                graph.connect(texture, "color", mix, "b").unwrap();
                (mix, "vectors")
            }
        });
    }
    let (last, output) = color.unwrap();
    graph
        .connect(last, output, nodes.output, "base_color")
        .unwrap();
    let (_, _, kind) = lower(&graph, &ProgramSet::default()).unwrap_err();
    assert_eq!(kind, LowerErrorKind::TooManyImages);

    // A path is no value of any other type.
    let (mut graph, nodes) = tube(true);
    graph
        .set(nodes.output, "metallic", Value::Text("one".into()))
        .unwrap();
    assert!(matches!(
        lower(&graph, &ProgramSet::default()).unwrap_err().2,
        LowerErrorKind::Value { .. }
    ));
}

/// The tube with the color of a triplanar texture in `space`, `size`
/// meters to a repeat.
fn triplanar(space: u32, size: f32) -> Graph {
    let (mut graph, nodes) = tube(true);
    let texture = graph.add("material.triplanar");
    graph
        .set(texture, "image", Value::Text("stone.png".into()))
        .unwrap();
    graph.set(texture, "space", space).unwrap();
    graph.set(texture, "size", size).unwrap();
    graph
        .connect(texture, "color", nodes.output, "base_color")
        .unwrap();
    graph
}

#[test]
fn a_triplanar_texture_reads_one_image_three_ways() {
    let programs = ProgramSet::default();
    let program = lower(&triplanar(0, 2.0), &programs).unwrap();
    let material = program.material(0).unwrap();
    validate(&material.wgsl).unwrap();
    assert_eq!(material.textures.len(), 1);
    assert_eq!(material.wgsl.matches("material_sample(0u").count(), 3);
    assert!(material.wgsl.contains("input.rest_normal"));

    // The size is a constant, the space part of the shader.
    let bigger = lower(&triplanar(0, 5.0), &programs).unwrap();
    assert_eq!(bigger.material(0).unwrap().structure, material.structure);
    let rest = lower(&triplanar(1, 2.0), &programs).unwrap();
    assert_ne!(rest.material(0).unwrap().structure, material.structure);
}

/// The structure of the shader of every output of `program` which can be
/// drawn, by name, or `None` for one drawn without a material.
fn shaders_of(program: &Program) -> Vec<(&str, Option<u64>)> {
    program
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| !output.hidden)
        .map(|(index, output)| {
            let material = program.material(index);
            (output.name.as_str(), material.map(|m| m.structure))
        })
        .collect()
}

#[test]
fn every_part_of_the_examples_is_drawn_with_a_material() {
    let standard = standard_material(&MaterialSettings::default()).structure;
    let registry = registry();
    let mut programs = ProgramSet::default();

    // The fence and the palace are all of Standard Materials: nothing of
    // them waits for a shader in the editor.
    let fence = oneiroi_graph::examples::fence();
    let id = programs.add(lower(&fence, &programs).unwrap());
    let fence = shaders_of(programs.get(id));
    assert_eq!(fence.len(), 8);
    for (name, shader) in fence {
        assert_eq!(shader, Some(standard), "fence {name}");
    }
    let palace = oneiroi_graph::examples::palace();
    let lowered = palace.lower_into(&registry, &mut programs).unwrap();
    for graph in [
        "window", "bay", "column", "baluster", "wing", "portico", "palace",
    ] {
        for (name, shader) in shaders_of(programs.get(lowered[graph])) {
            assert_eq!(shader, Some(standard), "{graph} {name}");
        }
    }

    let city = oneiroi_graph::examples::city();
    let lowered = city.lower_into(&registry, &mut programs).unwrap();
    for (name, shader) in shaders_of(programs.get(lowered["city"])) {
        assert_eq!(shader, Some(standard), "city {name}");
    }

    // The meadow is drawn with shaders of its own as well. Every part has
    // a material, and every one of them compiles.
    let meadow = oneiroi_graph::examples::meadow();
    let lowered = meadow.lower_into(&registry, &mut programs).unwrap();
    let program = programs.get(lowered["meadow"]);
    let shaders = shaders_of(program);
    assert_eq!(shaders.len(), 6 + 7 + 9);
    let mut own = std::collections::BTreeSet::new();
    for (index, (name, shader)) in shaders.iter().enumerate() {
        let shader = shader.unwrap_or_else(|| panic!("meadow {name} has no material"));
        let material = program.material(index).unwrap();
        validate(&material.wgsl).unwrap_or_else(|error| panic!("meadow {name}: {error}"));
        if shader != standard {
            own.insert(shader);
        }
    }
    // The ground, the grass, the petals of flowers, blossoms, leaves,
    // apples, and one for the bark of both trees.
    assert_eq!(own.len(), 7);
}
