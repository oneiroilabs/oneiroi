//! Checks what the nodes make on a device of Godot against the CPU.

use godot::{
    classes::{Camera3D, RenderingServer},
    prelude::*,
};
use oneiroi::{
    device::ProcessorChoice,
    engine::{Engine, Executor, Instance},
    glam::Vec3,
    graph::{Graph, GraphParam, Library, NodeKind, Value, examples},
    node::{Cardinality, NodeDef, NodeRegistry},
    nodes::{
        self,
        distribute::{Domain, Settings, Spacing, Strategy, distribute},
        primitive::dim3::Plane,
        reference::Align,
    },
    program::{ProgramBuilder, ProgramId, groups_param, prototype_param, total_param},
    store::Store,
    types::Scalar,
};

use crate::{device::GodotExecutor, library::OneiroiLibrary, runtime::Runtime};

/// How large the plane of the graph `scattered` is, and how dense its points are.
const SPREAD: (f32, f32) = (2.0, 4.0);

/// References to references, which are either kept as places or with a row each:
///
/// - `wall`: 300 rows above each other of 300 cones, each as shiny as its number says.
/// - `chains`: the same of circles, which are lines.
/// - `lattice`: 64 by 64 cones a quarter meter apart.
/// - `deep`: 32768 by 32768 of the same, whose places are in places themselves.
fn nested(name: &str) -> Option<Graph> {
    let mut graph = Graph::new(name);
    let shape = match name {
        "wall" => {
            let cone = graph.add("surface.cone");
            graph.set(cone, "bottom", 0.2f32).ok()?;
            graph.set(cone, "height", 0.3f32).ok()?;
            let look = graph.add("material.output");
            let random = graph.add("material.random");
            graph.connect(random, "value", look, "metallic").ok()?;
            let set = graph.add("material.set");
            graph.connect(cone, "surface", set, "shape").ok()?;
            graph.connect(look, "material", set, "material").ok()?;
            (set, "shape")
        }
        "chains" => {
            let circle = graph.add("curve.circle");
            graph.set(circle, "radius", 0.2f32).ok()?;
            (circle, "circle")
        }
        "lattice" | "deep" => {
            let cone = graph.add("surface.cone");
            graph.set(cone, "bottom", 0.08f32).ok()?;
            graph.set(cone, "height", 0.12f32).ok()?;
            (cone, "surface")
        }
        _ => return None,
    };
    let points: Vec<_> = match name {
        "wall" | "chains" => [Vec3::new(75.0, 0.0, 8.0), Vec3::new(3.0, 75.0, 0.0)]
            .into_iter()
            .map(|half| {
                let points = graph.add("points.line");
                for (port, end) in [("from", -half), ("to", half)] {
                    let end = Value::F32(end.to_array().to_vec());
                    graph.set(points, port, end).ok()?;
                }
                graph.set(points, "count", 300u32).ok()?;
                Some(points)
            })
            .collect::<Option<_>>()?,
        _ => {
            let grids: &[(u32, f32)] = match name {
                "lattice" => &[(64, 0.25)],
                _ => &[(8, 0.25), (128, 2.0), (32, 256.0)],
            };
            let grid = |&(count, spacing): &(u32, f32)| {
                let points = graph.add("points.grid");
                for axis in ["x", "z"] {
                    graph.set(points, &format!("count_{axis}"), count).ok()?;
                }
                graph.set(points, "spacing", spacing).ok()?;
                Some(points)
            };
            grids.iter().map(grid).collect::<Option<_>>()?
        }
    };
    let references = points.into_iter().try_fold(shape, |shape, points| {
        let references = graph.add("instance.on_points");
        graph.connect(points, "points", references, "points").ok()?;
        graph.connect(shape.0, shape.1, references, "shape").ok()?;
        let align = Align::Position as u32;
        graph.set(references, "align", align).ok()?;
        Some((references, "instances"))
    })?;
    graph
        .add_output("references", references.0, references.1)
        .ok()?;
    Some(graph)
}

#[derive(GodotClass)]
#[class(no_init, base=RefCounted)]
struct OneiroiCheck {}

#[godot_api]
impl OneiroiCheck {
    /// A library with the graph `name`: an example of ours, a `sphere`, a `colored` one,
    /// a `painted` one, once for each unit of x and y with the image
    /// `user://painted.res`, `scattered` ones of a fifth of the size, see `points`, or
    /// `rings`: a circle and three by two smaller ones a meter apart. Those of [`nested`] are
    /// references to references.
    #[func]
    fn example(name: GString) -> Option<Gd<OneiroiLibrary>> {
        let mut library = Library::new();
        match name.to_string().as_str() {
            "colored" | "painted" => {
                let mut graph = Graph::new(name.to_string());
                let input = graph.add_node(NodeKind::Input);
                let sphere = graph.add("surface.sphere");
                graph.set(sphere, "radius", 1.0f32).ok()?;
                let look = graph.add("material.output");
                if graph.name == "colored" {
                    let color = GraphParam::new("color");
                    graph.add_param(color).ok()?;
                    graph.connect(input, "color", look, "base_color").ok()?;
                } else {
                    let position = graph.add("material.position");
                    graph.set(position, "space", 1u32).ok()?;
                    let texture = graph.add("material.texture");
                    graph.connect(position, "position", texture, "uv").ok()?;
                    let path = Value::Text("user://painted.res".into());
                    graph.set(texture, "image", path).ok()?;
                    graph.connect(texture, "color", look, "base_color").ok()?;
                }
                let set = graph.add("material.set");
                graph.connect(sphere, "surface", set, "shape").ok()?;
                graph.connect(look, "material", set, "material").ok()?;
                graph.add_output("surface", set, "shape").ok()?;
                library.insert(graph);
            }
            "sphere" => {
                let mut graph = Graph::new("sphere");
                let input = graph.add_node(NodeKind::Input);
                graph.add_param(GraphParam::new("radius")).ok()?;
                let sphere = graph.add("surface.sphere");
                graph.connect(input, "radius", sphere, "radius").ok()?;
                graph.add_output("surface", sphere, "surface").ok()?;
                library.insert(graph);
            }
            "scattered" => {
                let mut graph = Graph::new("scattered");
                let plane = graph.add("surface.plane");
                graph.set(plane, "width", SPREAD.0).ok()?;
                graph.set(plane, "depth", SPREAD.0).ok()?;
                let points = graph.add("distribute.points");
                graph.connect(plane, "surface", points, "shape").ok()?;
                graph.set(points, "density", SPREAD.1).ok()?;
                let sphere = graph.add("surface.sphere");
                graph.set(sphere, "radius", 1.0f32).ok()?;
                let references = graph.add("instance.on_points");
                graph.connect(points, "points", references, "points").ok()?;
                graph.connect(sphere, "surface", references, "shape").ok()?;
                graph.set(references, "scale", 0.2f32).ok()?;
                graph.add_output("surface", references, "instances").ok()?;
                library.insert(graph);
            }
            "rings" => {
                let mut graph = Graph::new("rings");
                let circle = graph.add("curve.circle");
                graph.set(circle, "radius", 1.0f32).ok()?;
                let points = graph.add("points.grid");
                graph.set(points, "count_x", 3u32).ok()?;
                graph.set(points, "count_z", 2u32).ok()?;
                let references = graph.add("instance.on_points");
                graph.connect(points, "points", references, "points").ok()?;
                graph.connect(circle, "circle", references, "shape").ok()?;
                graph.set(references, "scale", 0.3f32).ok()?;
                graph
                    .set(references, "align", Align::Position as u32)
                    .ok()?;
                graph.add_output("one", circle, "circle").ok()?;
                graph
                    .add_output("references", references, "instances")
                    .ok()?;
                library.insert(graph);
            }
            "fence" => {
                library.insert(examples::fence());
            }
            "palace" => library = examples::palace(),
            "meadow" => library = examples::meadow(),
            "city" => library = examples::city(),
            // As many trees along both sides.
            name if let Some(trees) = name.strip_prefix("forest") => {
                library = examples::meadow();
                let trees: u32 = trees.parse().ok()?;
                let meadow = library.get_mut("meadow")?;
                let grid = NodeKind::Node("points.grid".into());
                let grids = meadow.nodes().filter(|(_, node)| node.kind == grid);
                for grid in grids.map(|(id, _)| id).collect::<Vec<_>>() {
                    for count in ["count_x", "count_z"] {
                        meadow.set(grid, count, trees).ok()?;
                    }
                }
            }
            name => {
                library.insert(nested(name)?);
            }
        }
        let mut resource = OneiroiLibrary::new_gd();
        resource.bind_mut().replace(library);
        Some(resource)
    }

    /// Starts anew, with references kept as places of a block or with a row for each. Nothing may
    /// be shown.
    #[func]
    fn restart(places: bool) {
        Runtime::restart(places);
    }

    /// How many rows the references `node` shows are kept in: places which others are in,
    /// places of a block, and the rows of the block.
    #[func]
    fn kept(node: Gd<Node>) -> Vector3i {
        let kept = Runtime::running(|runtime| runtime.kept(node.instance_id()));
        Vector3i::from_array(kept.unwrap_or_default().map(|rows| rows as i32))
    }

    /// See [`Runtime::pick`].
    #[func]
    fn pick(camera: Gd<Camera3D>, at: Vector2, found: Callable) {
        let size = camera
            .get_viewport()
            .map(|view| view.get_visible_rect().size);
        let size = size.expect("it is in the scene");
        Runtime::running(|runtime| runtime.pick(&camera, size, at, found));
    }

    /// Where the CPU finds the points which the graph `scattered` puts spheres on.
    #[func]
    fn points() -> PackedVector3Array {
        let settings = Settings {
            density: SPREAD.1,
            seed: 0,
            strategy: Strategy::from_choice(0),
            spacing: Spacing::from_choice(0),
            jitter: 1.0,
            domain: Domain::from_choice(0),
        };
        let plane = Plane::new(SPREAD.0, SPREAD.0);
        distribute(&[plane], std::slice::from_ref(&(0..1)), &settings)
            .iter()
            .map(|point| point.pose.position.to_array())
            .map(Vector3::from_array)
            .collect()
    }

    /// Whether every node and graph makes on the device what it makes on the CPU.
    /// Says what does not.
    #[func]
    fn run() -> bool {
        let Some(rd) = RenderingServer::singleton().create_local_rendering_device() else {
            godot_error!("no device");
            return false;
        };
        godot_print!("{}", rd.get_device_name());
        let mut registry = NodeRegistry::with_places();
        nodes::register(&mut registry);
        let mut executor = GodotExecutor::local(rd);
        // Else the small examples would be compared with the CPU on the CPU.
        executor.set_processor_choice(ProcessorChoice::Device);
        executor.compile_in_background(registry.iter());
        executor.wait_for_pipelines();
        let mut check = Check {
            // Small pages, so that values are in many of them and the arena grows.
            gpu: Engine::with_store(executor, Store::with_page_words(1 << 12)),
            cpu: Engine::default(),
            failed: 0,
        };
        for node in registry.iter() {
            check.node(node);
        }
        for (name, library) in [
            ("fence", {
                let mut library = Library::new();
                library.insert(examples::fence());
                library
            }),
            ("palace", examples::palace()),
            ("meadow", examples::meadow()),
        ] {
            check.graph(&registry, name, &library);
        }
        for error in check.gpu.executor().errors() {
            check.failed += 1;
            godot_error!("{error}");
        }
        let stats = check.gpu.executor().stats();
        godot_print!("{stats:?}");
        godot_print!("{} failed", check.failed);
        check.failed == 0
    }
}

struct Check {
    gpu: Engine<GodotExecutor>,
    cpu: Engine,
    failed: usize,
}

impl Check {
    /// Every example the kernel of `node` brings along.
    fn node(&mut self, node: &'static NodeDef) {
        let Some(kernel) = node.gpu.first() else {
            return;
        };
        let before = self.gpu.executor().stats().gpu;
        let (on_gpu, on_cpu) = (program(&mut self.gpu, node), program(&mut self.cpu, node));
        for (index, example) in kernel.examples.iter().enumerate() {
            let example = example();
            let (mut a, mut b) = (self.gpu.instantiate(on_gpu), self.cpu.instantiate(on_cpu));
            set(&mut self.gpu, &mut a, node, &example);
            set(&mut self.cpu, &mut b, node, &example);
            let outputs = node.outputs.iter().map(|port| (port.name, port.ty.scalar));
            let outputs: Vec<_> = outputs.collect();
            self.compare(
                &format!("{}, example {index}", node.id),
                &mut a,
                &mut b,
                &outputs,
            );
        }
        // Some examples may be left to the CPU, but not all of them.
        if self.gpu.executor().stats().gpu == before {
            self.fail(&format!("{} never ran on the device", node.id));
        }
    }

    /// The graph `name` of `library`: many levels, joins and nodes which read what
    /// others made on the device.
    fn graph(&mut self, registry: &NodeRegistry, name: &str, library: &Library) {
        let make = |programs: &mut _| library.program(name, registry, programs).unwrap();
        let on_gpu = make(self.gpu.programs_mut());
        let on_cpu = make(self.cpu.programs_mut());
        let program = self.cpu.programs().get(on_cpu);
        let outputs: Vec<_> = program
            .visible_outputs()
            .map(|output| (output.name.to_string(), program.slot(output.slot).ty.scalar))
            .collect();
        let outputs: Vec<_> = outputs.iter().map(|(name, ty)| (&**name, *ty)).collect();
        let (mut a, mut b) = (self.gpu.instantiate(on_gpu), self.cpu.instantiate(on_cpu));
        self.compare(name, &mut a, &mut b, &outputs);
    }

    /// Evaluates both and compares their `outputs`, and the groups of those.
    fn compare(
        &mut self,
        what: &str,
        a: &mut Instance,
        b: &mut Instance,
        outputs: &[(&str, Scalar)],
    ) {
        self.gpu.evaluate([&mut *a]);
        self.cpu.evaluate([&mut *b]);
        for &(name, scalar) in outputs {
            let made = self.gpu.fetch::<u32>(a, name).unwrap_or_default().to_vec();
            let expected = self.cpu.fetch::<u32>(b, name).unwrap_or_default();
            let mut wrong = differ(scalar, &made, expected);
            if self.gpu.fetch_groups(a, name) != self.cpu.fetch_groups(b, name) {
                wrong = Some("the groups differ".into());
            }
            // References are only right with the shape they are of.
            let shapes = (
                self.gpu.prototype_keys(a, name),
                self.cpu.prototype_keys(b, name),
            );
            if let (Some((a, _)), Some((b, _))) = shapes {
                let made = self.gpu.fetch_key::<u32>(a).unwrap_or_default().to_vec();
                let expected = self.cpu.fetch_key::<u32>(b).unwrap_or_default();
                wrong = wrong.or(differ(Scalar::F32, &made, expected));
            }
            if let Some(wrong) = wrong {
                self.fail(&format!("{what}, {name}: {wrong}"));
            }
        }
    }

    fn fail(&mut self, what: &str) {
        self.failed += 1;
        godot_error!("{what}");
    }
}

/// How `made` is not `expected`, but for how floats are rounded.
fn differ(scalar: Scalar, made: &[u32], expected: &[u32]) -> Option<String> {
    if made.len() != expected.len() {
        return Some(format!("{} words, not {}", made.len(), expected.len()));
    }
    let off = |a: u32, b: u32| match scalar {
        Scalar::F32 => {
            let (a, b) = (f32::from_bits(a), f32::from_bits(b));
            match a == b || a.is_nan() && b.is_nan() {
                true => 0.0,
                false => (a - b).abs() / (1.0 + b.abs()),
            }
        }
        Scalar::U32 => f32::from(u8::from(a != b)),
    };
    let words = made.iter().zip(expected).enumerate();
    words
        .map(|(word, (a, b))| (word, off(*a, *b)))
        // Not a number is wrong too. As much as the same test without Godot allows, in
        // `oneiroi-wgpu/tests/parity.rs`.
        .find(|(_, off)| !(*off <= 2e-4))
        .map(|(word, off)| format!("word {word} is {off:e} off"))
}

/// The node alone, with a parameter for every input. Every output is an
/// output of the program under the name of its port.
fn program<E: Executor>(engine: &mut Engine<E>, node: &'static NodeDef) -> ProgramId {
    let mut b = ProgramBuilder::new(node.id);
    let inputs: Vec<_> = node
        .inputs
        .iter()
        .map(|port| {
            let default = port.default.words();
            match port.cardinality {
                Cardinality::One => b.param_one(port.name, port.ty, default),
                Cardinality::Many => b.param_words(port.name, port.ty, default),
                Cardinality::Grouped => b.param_grouped(port.name, port.ty, default),
            }
        })
        .collect();
    let outputs = b.node(node, &inputs).unwrap();
    for (port, slot) in node.outputs.iter().zip(outputs) {
        b.output(port.name, slot);
    }
    engine.add_program(b.finish())
}

/// Hands the words of an example to the parameters, see
/// [`GpuKernel::examples`](oneiroi::node::GpuKernel::examples).
fn set<E: Executor>(
    engine: &mut Engine<E>,
    instance: &mut Instance,
    node: &NodeDef,
    example: &[Vec<u32>],
) {
    let grouped = node
        .inputs
        .iter()
        .filter(|port| port.cardinality == Cardinality::Grouped);
    // The shapes of instances come behind all offsets, see `NodeDef::all_inputs`.
    let shapes = node
        .inputs
        .iter()
        .filter(|port| port.ty.prototype.is_some())
        .flat_map(|port| {
            let shape = prototype_param(port.name);
            [shape.clone(), groups_param(&shape), total_param(port.name)]
        });
    let names = node
        .inputs
        .iter()
        .map(|port| port.name.to_string())
        .chain(grouped.map(|port| groups_param(port.name)))
        .chain(shapes);
    let mut given = 0;
    for (name, words) in names.zip(example) {
        engine.set_param_words(instance, &name, words).unwrap();
        given += 1;
    }
    assert_eq!(
        given,
        example.len(),
        "`{}` has an example with too many inputs",
        node.id
    );
}
