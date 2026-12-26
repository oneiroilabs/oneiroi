//! Measures materials: how long their shaders take to compile, how long a
//! frame takes while hundreds of them are drawn, also when the shapes of
//! each graph are joined into one, and how long an edit of one takes until
//! it is on screen.
//!
//! Run `cargo run -p oneiroi-bench --release --bin materials`. Graphs and
//! materials are made from a seed, so every run draws the same.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use glam::{Affine3A, Vec3};
use oneiroi_bench::machine::{Machine, gpu_device_or_why};
use oneiroi_core::{
    engine::{Engine, Instance},
    material::{MaterialSettings, default_material, standard_material},
    node::{Drawable, NodeRegistry},
    program::ProgramId,
    store::Location,
};
use oneiroi_graph::{Context, Graph, JOINED, NodeId, NodeKind, Value};
use oneiroi_nodes::curve::nurbs::clamped_uniform_knots;
use oneiroi_render::{HDR_FORMAT, Renderer, orbit::OrbitCamera};
use oneiroi_shaders::LodColors;
use oneiroi_wgpu::{
    AutoDetail, DrawSource, DrawView, GpuExecutor, PipelineCache, SharedMaterial, ViewMaterial,
    ViewSlice,
};

const USAGE: &str = "\
Measures how materials compile and draw.

Usage: materials [options]

  --graphs <n>      graphs, each of its own materials (default 50)
  --per-graph <n>   tubes in every graph, each of its own material (default 10)
  --frames <n>      frames measured once everything is compiled (default 60)
  --seed <n>        what the materials are made from (default 1)
  --only <name>     only this scenario: distinct, standard, joined,
                    joined-distinct, joined-shared, edit, bake
  --cache <dir>     keep the pipeline cache here and measure a warm start
                    too (Vulkan only)
  --one-view        draw the slices of a joined value in one view, a draw
                    for each shader, instead of a view for each slice

WGPU_BACKEND picks the backend.";

/// The size of what is drawn into, in pixels.
const SIZE: (u32, u32) = (1280, 720);
/// How far tubes are apart.
const SPACING: f32 = 3.0;

struct Options {
    graphs: u32,
    per_graph: u32,
    frames: u32,
    seed: u64,
    only: Vec<String>,
    cache: Option<PathBuf>,
    one_view: bool,
}

fn options() -> Options {
    let mut options = Options {
        graphs: 50,
        per_graph: 10,
        frames: 60,
        seed: 1,
        only: Vec::new(),
        cache: None,
        one_view: false,
    };
    let mut args = std::env::args().skip(1);
    let number = |args: &mut dyn Iterator<Item = String>, what: &str| -> u64 {
        args.next()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("{what} needs a number"))
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--graphs" => options.graphs = number(&mut args, "--graphs") as u32,
            "--per-graph" => options.per_graph = number(&mut args, "--per-graph") as u32,
            "--frames" => options.frames = number(&mut args, "--frames") as u32,
            "--seed" => options.seed = number(&mut args, "--seed"),
            "--only" => options
                .only
                .push(args.next().expect("--only needs a scenario")),
            "--cache" => options.cache = Some(args.next().expect("--cache needs a folder").into()),
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "--one-view" => options.one_view = true,
            "--bench" => {}
            other => panic!("unknown option `{other}`\n\n{USAGE}"),
        }
    }
    options
}

/// The same numbers from the same seed, on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn color(&mut self) -> Value {
        Value::F32(vec![self.unit(), self.unit(), self.unit()])
    }
}

/// What materials are made of.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Material Outputs of random nodes, nearly every one its own shader.
    Distinct,
    /// Standard Materials of random values, all one shader.
    Standard,
    /// One Standard Material for all tubes of a graph: joined, they are
    /// one slice, what drawing slices of one shader together at best gets.
    Shared,
}

/// A material of 5 to 40 random nodes per pixel into a Material Output.
fn random_material(graph: &mut Graph, rng: &mut Rng) -> NodeId {
    let mut vectors: Vec<(NodeId, &'static str)> = Vec::new();
    let mut numbers: Vec<(NodeId, &'static str)> = Vec::new();
    let position = graph.add("material.position");
    graph.set(position, "space", rng.below(2) as u32).unwrap();
    vectors.push((position, "position"));
    vectors.push((graph.add("material.normal"), "normal"));
    vectors.push((graph.add("material.surface_uv"), "uv"));
    let nodes = 5 + rng.below(36);
    for _ in 0..nodes {
        let pick = |list: &[(NodeId, &'static str)], rng: &mut Rng| {
            list[rng.below(list.len() as u64) as usize]
        };
        let op = match numbers.is_empty() {
            true => 0,
            false => rng.below(5),
        };
        match op {
            0 => {
                let noise = graph.add("value.noise");
                let (from, port) = pick(&vectors, rng);
                graph.connect(from, port, noise, "vectors").unwrap();
                graph.set(noise, "scale", 0.5 + rng.unit() * 8.0).unwrap();
                graph
                    .set(noise, "detail", (1 + rng.below(4)) as f32)
                    .unwrap();
                numbers.push((noise, "values"));
            }
            1 => {
                let math = graph.add("value.math");
                let (from, port) = pick(&numbers, rng);
                graph.connect(from, port, math, "a").unwrap();
                match rng.below(2) {
                    0 => {
                        let (from, port) = pick(&numbers, rng);
                        graph.connect(from, port, math, "b").unwrap();
                    }
                    _ => graph.set(math, "b", rng.unit() * 2.0).unwrap(),
                }
                // Not divide, which a noise of 0 would make infinite.
                let operation = [0u32, 1, 2, 4, 5][rng.below(5) as usize];
                graph.set(math, "operation", operation).unwrap();
                numbers.push((math, "values"));
            }
            2 => {
                let mix = graph.add("value.mix");
                let (from, port) = pick(&numbers, rng);
                graph.connect(from, port, mix, "factor").unwrap();
                graph.set(mix, "a", rng.color()).unwrap();
                match rng.below(2) {
                    0 => {
                        let (from, port) = pick(&vectors, rng);
                        graph.connect(from, port, mix, "b").unwrap();
                    }
                    _ => graph.set(mix, "b", rng.color()).unwrap(),
                }
                vectors.push((mix, "vectors"));
            }
            3 => {
                let separate = graph.add("value.separate_xyz");
                let (from, port) = pick(&vectors, rng);
                graph.connect(from, port, separate, "vectors").unwrap();
                numbers.push((separate, ["x", "y", "z"][rng.below(3) as usize]));
            }
            _ => {
                let combine = graph.add("value.combine_xyz");
                for axis in ["x", "y", "z"] {
                    let (from, port) = pick(&numbers, rng);
                    graph.connect(from, port, combine, axis).unwrap();
                }
                vectors.push((combine, "vectors"));
            }
        }
    }
    let output = graph.add("material.output");
    // The last vector made, or a mix of the last number.
    let made = vectors.len() > 3;
    match made {
        true => {
            let (from, port) = vectors[vectors.len() - 1];
            graph.connect(from, port, output, "base_color").unwrap();
        }
        false => {
            let mix = graph.add("value.mix");
            let (from, port) = numbers[numbers.len() - 1];
            graph.connect(from, port, mix, "factor").unwrap();
            graph.set(mix, "a", rng.color()).unwrap();
            graph.set(mix, "b", rng.color()).unwrap();
            graph.connect(mix, "vectors", output, "base_color").unwrap();
        }
    }
    let (from, port) = numbers[numbers.len() - 1];
    graph
        .connect(from, port, output, "perceptual_roughness")
        .unwrap();
    output
}

/// A Standard Material of random values.
fn random_standard(graph: &mut Graph, rng: &mut Rng) -> NodeId {
    let standard = graph.add("material.standard");
    graph.set(standard, "base_color", rng.color()).unwrap();
    graph
        .set(standard, "perceptual_roughness", rng.unit())
        .unwrap();
    graph
        .set(standard, "metallic", rng.below(2) as f32)
        .unwrap();
    graph
        .set(
            standard,
            "tint",
            Value::F32(vec![rng.unit() * 0.1, rng.unit() * 0.3, rng.unit() * 0.3]),
        )
        .unwrap();
    graph.set(standard, "mask", rng.below(3) as u32).unwrap();
    graph.set(standard, "layer_color", rng.color()).unwrap();
    standard
}

/// Graph `g` of `per` tubes in a row of the grid, each drawn with a
/// material of its own, and the nodes which make the materials. With
/// `joined`, the tubes are joined into one output, drawn in slices.
fn graph(g: u32, per: u32, kind: Kind, joined: bool, rng: &mut Rng) -> (Graph, Vec<NodeId>) {
    let mut materials = Vec::new();
    let mut graph = Graph::new(format!("graph {g}"));
    let join = joined.then(|| graph.add_node(NodeKind::Join));
    let shared = (kind == Kind::Shared).then(|| random_standard(&mut graph, rng));
    for i in 0..per {
        let (x, z) = (i as f32 * SPACING, g as f32 * SPACING);
        let points: Vec<f32> = [
            [x - 1.0, 0.0, z, 1.0],
            [x - 0.3, 1.0, z + 0.5, 1.0],
            [x + 0.3, -0.5, z - 0.5, 1.0],
            [x + 1.0, 0.5, z, 1.0],
        ]
        .as_flattened()
        .to_vec();
        let curve = graph.add("curve.nurbs");
        graph.set(curve, "points", Value::F32(points)).unwrap();
        graph
            .set(curve, "knots", Value::F32(clamped_uniform_knots(4)))
            .unwrap();
        let circle = graph.add("curve.circle");
        graph.set(circle, "radius", 0.4f32).unwrap();
        let sweep = graph.add("curve.sweep");
        graph.connect(curve, "segments", sweep, "spine").unwrap();
        graph.connect(circle, "circle", sweep, "profile").unwrap();
        let material = match (kind, shared) {
            (Kind::Distinct, _) => random_material(&mut graph, rng),
            (Kind::Standard, _) => random_standard(&mut graph, rng),
            (Kind::Shared, Some(shared)) => shared,
            (Kind::Shared, None) => unreachable!("made above"),
        };
        materials.push(material);
        let set = graph.add("material.set");
        graph.connect(sweep, "surface", set, "shape").unwrap();
        graph
            .connect(material, "material", set, "material")
            .unwrap();
        match join {
            Some(join) => graph.connect(set, "shape", join, "+").unwrap(),
            None => graph
                .add_output(&format!("surface {i}"), set, "shape")
                .unwrap(),
        }
    }
    if let Some(join) = join {
        graph.add_output("surfaces", join, JOINED).unwrap();
    }
    (graph, materials)
}

/// A graph lowered, added and run.
struct Ran {
    program: ProgramId,
    instance: Instance,
}

fn run(
    engine: &mut Engine<GpuExecutor>,
    registry: &NodeRegistry,
    graph: &Graph,
) -> (Ran, Duration) {
    let start = Instant::now();
    let program = graph
        .lower(Context {
            registry,
            programs: engine.programs(),
            graphs: &HashMap::new(),
        })
        .unwrap_or_else(|error| panic!("{}: {error:?}", graph.name));
    let program = engine.add_program(program);
    let mut instance = engine.instantiate(program);
    engine.evaluate([&mut instance]);
    (Ran { program, instance }, start.elapsed())
}

/// One surface and its material, as a view draws them.
#[derive(Clone)]
struct Shown {
    drawable: Drawable,
    location: Location,
    wgsl: std::sync::Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    constants: Vec<Location>,
}

fn shown(engine: &Engine<GpuExecutor>, registry: &NodeRegistry, ran: &Ran) -> Vec<Shown> {
    let program = engine.programs().get(ran.program);
    let mut shown = Vec::new();
    for (index, output) in program.outputs.iter().enumerate() {
        let Some(material) = program.material(index) else {
            continue;
        };
        let key = engine.output_key_at(&ran.instance, index).unwrap();
        let keys: Vec<_> = material
            .constants
            .iter()
            .map(|&constant| {
                engine
                    .output_key_at(&ran.instance, constant as usize)
                    .unwrap()
            })
            .collect();
        let constants = keys
            .iter()
            .map(|key| engine.store().get(*key).unwrap())
            .collect();
        shown.push(Shown {
            drawable: *registry
                .drawable(&program.slot(output.slot).ty)
                .expect("a surface"),
            location: engine.store().get(key).unwrap(),
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants,
        });
    }
    shown
}

/// The device and everything frames are drawn with.
struct Bench {
    device: wgpu::Device,
    queue: wgpu::Queue,
    registry: NodeRegistry,
    target: wgpu::TextureView,
    view: DrawView,
    /// Whether the slices of a joined value are drawn in one view.
    one_view: bool,
}

/// What one frame cost.
#[derive(Default, Clone, Copy)]
struct Frame {
    prepare: Duration,
    record: Duration,
    /// Finishing the encoder and submitting it.
    submit: Duration,
    gpu: Duration,
    wall: Duration,
}

impl Bench {
    fn renderer(&self, cache: Option<&PathBuf>) -> Renderer {
        let mut renderer = Renderer::new(&self.device, HDR_FORMAT);
        if let Some(cache) = cache.and_then(|dir| PipelineCache::open(&self.device, dir)) {
            renderer.stage.use_pipeline_cache(cache);
        }
        renderer
    }

    /// What the editor compiles when it starts: the shaders of the types,
    /// and the default and standard materials. Returns how long it took.
    fn start(&self, renderer: &mut Renderer) -> Duration {
        let start = Instant::now();
        renderer
            .stage
            .compile_in_background(&self.device, self.registry.drawables());
        let default = default_material();
        let standard = standard_material(&MaterialSettings::default());
        renderer.stage.compile_materials_in_background(
            &self.device,
            self.registry.drawables(),
            &[
                SharedMaterial {
                    wgsl: default.wgsl.clone(),
                    structure: default.structure,
                    settings: default.settings,
                    constants: 0,
                    textures: 0,
                },
                SharedMaterial::new(&standard, MaterialSettings::default()),
            ],
        );
        renderer.stage.wait_for_pipelines();
        start.elapsed()
    }

    /// Draws `shown`, every one in a view of its own, and waits for the
    /// device.
    fn frame(
        &self,
        renderer: &mut Renderer,
        engine: &mut Engine<GpuExecutor>,
        shown: &[Shown],
    ) -> Frame {
        let start = Instant::now();
        let (store, executor) = engine.parts_mut();
        executor.sync(store);
        let executor = &*executor;
        let seen = self.view.view_projection;
        renderer.look_from(&self.device, &self.queue, SIZE, seen, None);
        renderer.stage.clear();
        // Runs of the same value next to each other in the same page, if
        // they are drawn in one view.
        let mut views: Vec<&[Shown]> = Vec::new();
        let mut from = 0;
        for at in 1..=shown.len() {
            let joins = at < shown.len() && self.one_view && {
                let (before, next) = (&shown[at - 1], &shown[at]);
                before.location.page == next.location.page
                    && before.drawable.ty.name == next.drawable.ty.name
                    && before.location.offset + before.location.len == next.location.offset
            };
            if !joins {
                views.push(&shown[from..at]);
                from = at;
            }
        }
        for (index, slices) in views.iter().enumerate() {
            let constants: Vec<Vec<_>> = slices
                .iter()
                .map(|shown| {
                    shown
                        .constants
                        .iter()
                        .map(|location| (executor.page(location.page).unwrap(), *location))
                        .collect()
                })
                .collect();
            let first = &slices[0];
            let words = first.drawable.ty.words;
            let materials: Vec<_> = slices
                .iter()
                .zip(&constants)
                .map(|(shown, constants)| ViewSlice {
                    first: (shown.location.offset - first.location.offset) / words,
                    material: Some(ViewMaterial {
                        wgsl: &shown.wgsl,
                        structure: shown.structure,
                        settings: shown.settings,
                        constants,
                        images: &[],
                    }),
                })
                .collect();
            renderer.stage.use_slices(index, &materials);
            let last = &slices[slices.len() - 1];
            let location = Location {
                len: last.location.offset + last.location.len - first.location.offset,
                ..first.location
            };
            let page = executor.page(first.location.page).unwrap();
            renderer.stage.prepare_view(
                index,
                &self.device,
                &self.queue,
                SIZE,
                &first.drawable,
                DrawSource::Elements(page, location),
                &self.view,
            );
        }
        let prepared = Instant::now();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        renderer.render_all(&mut encoder, &self.target, None);
        renderer.stage.resolve_pass_times(&mut encoder);
        let recorded = Instant::now();
        self.queue.submit([encoder.finish()]);
        let submitted = Instant::now();
        let gpu = renderer
            .stage
            .take_pass_times(&self.device)
            .iter()
            .map(|pass| pass.length())
            .sum();
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        Frame {
            prepare: prepared - start,
            record: recorded - prepared,
            submit: submitted - recorded,
            gpu,
            wall: start.elapsed(),
        }
    }

    /// Draws frames until no shader is compiling anymore: how long that
    /// took and how many frames it was.
    fn until_compiled(
        &self,
        renderer: &mut Renderer,
        engine: &mut Engine<GpuExecutor>,
        shown: &[Shown],
    ) -> (Duration, u32) {
        let start = Instant::now();
        let mut frames = 0;
        loop {
            self.frame(renderer, engine, shown);
            frames += 1;
            if !renderer.stage.compiling() {
                // The frame which draws them all.
                self.frame(renderer, engine, shown);
                return (start.elapsed(), frames + 1);
            }
        }
    }

    /// The mean of `frames` frames, each drawing the next of `shown`.
    fn steady(
        &self,
        renderer: &mut Renderer,
        engine: &mut Engine<GpuExecutor>,
        shown: &[&[Shown]],
        frames: u32,
    ) -> Frame {
        // One frame to settle.
        self.frame(renderer, engine, shown[shown.len() - 1]);
        renderer.stage.time_passes(&self.device, &self.queue);
        let mut sum = Frame::default();
        for at in 0..frames {
            let frame = self.frame(renderer, engine, shown[at as usize % shown.len()]);
            sum.prepare += frame.prepare;
            sum.record += frame.record;
            sum.submit += frame.submit;
            sum.gpu += frame.gpu;
            sum.wall += frame.wall;
        }
        renderer.stage.stop_timing_passes();
        Frame {
            prepare: sum.prepare / frames,
            record: sum.record / frames,
            submit: sum.submit / frames,
            gpu: sum.gpu / frames,
            wall: sum.wall / frames,
        }
    }
}

/// `shown` with the constants of every material those of the next one of
/// the same shader: each somewhere else, the shaders the same. And how many
/// moved.
fn moved(shown: &[Shown]) -> (Vec<Shown>, usize) {
    let mut by: HashMap<u64, Vec<usize>> = HashMap::new();
    for (at, shown) in shown.iter().enumerate() {
        by.entry(shown.structure).or_default().push(at);
    }
    let mut moved = shown.to_vec();
    let mut moving = 0;
    for ats in by.values().filter(|ats| ats.len() > 1) {
        for (i, &at) in ats.iter().enumerate() {
            let from = &shown[ats[(i + 1) % ats.len()]];
            moved[at].constants = from.constants.clone();
            moving += 1;
        }
    }
    (moved, moving)
}

fn ms(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1000.0)
}

/// Every graph of `kind` lowered and run.
fn scene(
    bench: &Bench,
    engine: &mut Engine<GpuExecutor>,
    options: &Options,
    kind: Kind,
    joined: bool,
) -> (Vec<Ran>, Vec<Shown>, Duration) {
    let mut rng = Rng(options.seed.max(1) * 0x9e37_79b9_7f4a_7c15);
    let mut lowered = Duration::ZERO;
    let mut ran = Vec::new();
    for g in 0..options.graphs {
        let (graph, _) = graph(g, options.per_graph, kind, joined, &mut rng);
        let (graph, took) = run(engine, &bench.registry, &graph);
        lowered += took;
        ran.push(graph);
    }
    let shown = ran
        .iter()
        .flat_map(|ran| shown(engine, &bench.registry, ran))
        .collect();
    (ran, shown, lowered)
}

fn materials(bench: &Bench, options: &Options, kind: Kind, joined: bool, name: &str) {
    let mut engine = Engine::new(GpuExecutor::new(bench.device.clone(), bench.queue.clone()));
    let (_, shown, lowered) = scene(bench, &mut engine, options, kind, joined);
    let structures: HashSet<u64> = shown.iter().map(|shown| shown.structure).collect();
    println!(
        "\n{name}: {} materials in {} graphs, {} shaders",
        shown.len(),
        options.graphs,
        structures.len()
    );
    let stats = engine.executor().stats();
    println!(
        "  lowered and ran graphs   {}, {} nodes on the GPU in {} dispatches",
        ms(lowered),
        stats.gpu,
        stats.dispatches
    );

    let runs: &[(&str, Option<&PathBuf>)] = match &options.cache {
        Some(cache) => &[("cold", Some(cache)), ("warm", Some(cache))],
        None => &[("cold", None)],
    };
    for (run, cache) in runs {
        if *run == "cold"
            && let Some(cache) = cache
        {
            let _ = std::fs::remove_dir_all(cache);
            std::fs::create_dir_all(cache).unwrap();
        }
        let mut renderer = bench.renderer(*cache);
        let started = bench.start(&mut renderer);
        let before = renderer.stage.material_pipelines();
        let (compiled, frames) = bench.until_compiled(&mut renderer, &mut engine, &shown);
        let pipelines = renderer.stage.material_pipelines() - before;
        println!(
            "  {run}: start {}, then all drawn after {} ({frames} frames), {pipelines} pipelines{}",
            ms(started),
            ms(compiled),
            match pipelines {
                0 => String::new(),
                n => format!(", {} each", ms(compiled / n as u32)),
            }
        );
        if !renderer.stage.errors().is_empty() {
            println!("  errors: {:?}", renderer.stage.errors());
        }
        if *run == "cold" {
            let frame = bench.steady(&mut renderer, &mut engine, &[&shown], options.frames);
            let draws: Vec<usize> = (0..shown.len())
                .map(|index| renderer.stage.draws(index))
                .collect();
            println!(
                "  {} views, {} draws",
                draws.iter().filter(|draws| **draws > 0).count(),
                draws.iter().sum::<usize>()
            );
            println!(
                "  frame: prepare {}, record {}, submit {}, gpu {}, wall {}",
                ms(frame.prepare),
                ms(frame.record),
                ms(frame.submit),
                ms(frame.gpu),
                ms(frame.wall)
            );
            // Every frame all constants somewhere else: like a value which
            // all materials read, dragged.
            let (moved, moving) = moved(&shown);
            if moving > 0 {
                let frame = bench.steady(
                    &mut renderer,
                    &mut engine,
                    &[&moved, &shown],
                    options.frames,
                );
                println!(
                    "  frame, constants of {moving} materials moving: prepare {}, record {}, submit {}, gpu {}, wall {}",
                    ms(frame.prepare),
                    ms(frame.record),
                    ms(frame.submit),
                    ms(frame.gpu),
                    ms(frame.wall)
                );
            }
        }
    }
}

/// How long an edit of one material takes until it is on screen: a value
/// typed in, and a node linked in.
fn edit(bench: &Bench, options: &Options) {
    let mut engine = Engine::new(GpuExecutor::new(bench.device.clone(), bench.queue.clone()));
    let mut rng = Rng(options.seed.max(1) * 0x9e37_79b9_7f4a_7c15);
    let per = options.per_graph;
    let (mut graphs, materials): (Vec<Graph>, Vec<Vec<NodeId>>) = (0..options.graphs)
        .map(|g| graph(g, per, Kind::Distinct, false, &mut rng))
        .unzip();
    let mut ran: Vec<Ran> = graphs
        .iter()
        .map(|graph| run(&mut engine, &bench.registry, graph).0)
        .collect();
    let mut renderer = bench.renderer(None);
    bench.start(&mut renderer);
    let all = |engine: &Engine<GpuExecutor>, ran: &[Ran]| -> Vec<Shown> {
        ran.iter()
            .flat_map(|ran| shown(engine, &bench.registry, ran))
            .collect()
    };
    let shown = all(&engine, &ran);
    bench.until_compiled(&mut renderer, &mut engine, &shown);
    println!("\nedit: one material among {}", shown.len());

    // The first Material Output of the first graph.
    let output = materials[0][0];
    for (what, change) in [("value typed in", false), ("node linked in", true)] {
        let graph = &mut graphs[0];
        match change {
            false => graph.set(output, "metallic", 1.0f32).unwrap(),
            true => {
                let normal = graph.add("material.normal");
                let separate = graph.add("value.separate_xyz");
                graph
                    .connect(normal, "normal", separate, "vectors")
                    .unwrap();
                graph.connect(separate, "y", output, "metallic").unwrap();
            }
        }
        let start = Instant::now();
        let (edited, _) = run(&mut engine, &bench.registry, &graphs[0]);
        ran[0] = edited;
        let shown = all(&engine, &ran);
        let before = renderer.stage.material_pipelines();
        let (_, frames) = bench.until_compiled(&mut renderer, &mut engine, &shown);
        println!(
            "  {what}: on screen after {} ({frames} frames), {} new pipelines",
            ms(start.elapsed()),
            renderer.stage.material_pipelines() - before
        );
    }
}

/// How long a bake of noise takes, at the sizes how fine the noise is
/// picks: once, with its shader made, and again, as every edit of a
/// value does while it is dragged.
fn bake(bench: &Bench) {
    use oneiroi_core::material::{
        ConstantKind, Expr, ExprId, Generated, ShadedInput, ShaderOp, bake_plan, generate,
    };
    use oneiroi_nodes::value::{COMBINE_XYZ_PIXELS, NOISE_PIXELS};
    use oneiroi_wgpu::{
        bake::{BakeMaterial, Baker},
        images::{Images, image_access},
    };
    println!("bake: noise of the surface UV, 4 octaves, into all three images");
    let call = |node| match bench.registry.shader(node) {
        Some(ShaderOp::Function {
            name,
            library,
            fineness,
            cost,
            ..
        }) => (name, library, fineness, cost),
        _ => panic!("{} works per pixel", node.id),
    };
    let (noise, noise_library, noise_fineness, noise_cost) = call(&NOISE_PIXELS);
    let (combine, combine_library, combine_fineness, combine_cost) = call(&COMBINE_XYZ_PIXELS);
    let (device, queue) = (&bench.device, &bench.queue);
    let mut images = Images::with_access(device, queue, image_access(device));
    let mut baker = Baker::with_budget(device, u64::MAX);
    // Scales whose finest octave takes about a quarter of the texels of
    // each size.
    for (key, scale) in [(1u64, 0.6f32), (2, 2.5), (3, 10.0), (4, 40.0)] {
        // uv, scale, detail, roughness, tile, noise, colour, constants of
        // the other fields.
        let mut exprs = vec![Expr::Input(ShadedInput::SurfaceUv)];
        exprs.extend((0..4).map(|_| Expr::Constant(ConstantKind::F32)));
        exprs.push(Expr::Call {
            name: noise,
            library: noise_library,
            args: [0, 1, 2, 3, 4].into(),
            fineness: noise_fineness,
            cost: noise_cost,
        });
        exprs.push(Expr::Call {
            name: combine,
            library: combine_library,
            args: [5, 5, 5].into(),
            fineness: combine_fineness,
            cost: combine_cost,
        });
        exprs.push(Expr::Constant(ConstantKind::F32));
        exprs.push(Expr::Constant(ConstantKind::Vec3));
        let one: ExprId = 7;
        let fields = [6, one, one, 5, 5, one, 8, one];
        let values = |expr: ExprId| match expr {
            1 => Some(Vec3::splat(scale)),
            2 => Some(Vec3::splat(4.0)),
            3 => Some(Vec3::splat(0.5)),
            4 => Some(Vec3::ZERO),
            7 => Some(Vec3::ONE),
            8 => Some(Vec3::ZERO),
            _ => None,
        };
        let plan = bake_plan(&exprs, &fields, values).expect("noise of the uv bakes");
        let generated: Generated = generate(&exprs, &fields, &MaterialSettings::default());
        let words: Vec<f32> = generated
            .constants
            .iter()
            .flat_map(|expr| {
                let value = values(*expr).unwrap_or(Vec3::ZERO);
                [value.x, value.y, value.z, 0.0]
            })
            .collect();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Bake Bench"),
            size: (words.len() as u64 * 4).max(16),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&words));
        let constants: Vec<(&wgpu::Buffer, Location)> = (0..generated.constants.len() as u32)
            .map(|at| {
                let location = Location {
                    page: 0,
                    offset: at * 4,
                    len: 4,
                };
                (&buffer, location)
            })
            .collect();
        let material = BakeMaterial {
            key,
            wgsl: &generated.wgsl,
            structure: generated.structure,
            plan,
            constants: &constants,
            images: &[],
        };
        assert!(baker.admit(&mut images, &[(key, plan)])[0]);
        let start = Instant::now();
        let mut baked = baker.bake(device, queue, &mut images, std::slice::from_ref(&material));
        if baked[0].is_none() {
            baker.wait_for_pipelines();
            baked = baker.bake(device, queue, &mut images, std::slice::from_ref(&material));
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let first = start.elapsed();
        assert!(baked[0].is_some(), "{:?}", baker.take_errors());
        let times: Vec<Duration> = (0..10)
            .map(|_| {
                let start = Instant::now();
                baker.bake(device, queue, &mut images, std::slice::from_ref(&material));
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                start.elapsed()
            })
            .collect();
        let mut sorted = times.clone();
        sorted.sort();
        println!(
            "  scale {scale:>5}: {:>4}² colour, {:>4}² surface, {:.1} MB: first {} (with its shader), again median {} (min {}, max {})",
            plan.sizes[0],
            plan.sizes[1],
            plan.bytes() as f64 / 1e6,
            ms(first),
            ms(sorted[sorted.len() / 2]),
            ms(sorted[0]),
            ms(sorted[sorted.len() - 1]),
        );
    }
}

fn main() {
    let options = options();
    let (device, queue, adapter) = gpu_device_or_why().unwrap_or_else(|why| {
        eprintln!("nothing to measure on: {why}");
        std::process::exit(1);
    });
    if options.cache.is_some() && !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        println!("this device keeps no pipeline cache: warm is the driver's own cache");
    }
    let machine = Machine::new(Some(&adapter));
    println!("{} ({})", machine.id(), adapter.driver_info);
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Oneiroi Material Bench"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    // Every tube in sight.
    let width = options.per_graph as f32 * SPACING;
    let depth = options.graphs as f32 * SPACING;
    let mut camera = OrbitCamera::default();
    camera.yaw_pitch_delta(0.3, -0.5);
    camera.frame(
        Vec3::new(width / 2.0, 0.0, depth / 2.0),
        Vec3::new(width, 2.0, depth).length() * 0.6,
    );
    let view = DrawView {
        view_projection: camera.view_projection(SIZE.0 as f32 / SIZE.1 as f32),
        world: Affine3A::IDENTITY,
        light: Vec3::Y,
        color: Vec3::ONE,
        rings: 8,
        sides: 1,
        auto: Some(AutoDetail {
            error: 0.25,
            max_level: 6,
            viewport: (SIZE.0 as f32, SIZE.1 as f32),
            colors: LodColors::Shaded,
            count: false,
        }),
    };
    let bench = Bench {
        target: texture.create_view(&Default::default()),
        device,
        queue,
        registry,
        view,
        one_view: options.one_view,
    };
    let wanted =
        |name: &str| options.only.is_empty() || options.only.iter().any(|only| only == name);
    if wanted("distinct") {
        materials(&bench, &options, Kind::Distinct, false, "distinct");
    }
    if wanted("standard") {
        materials(&bench, &options, Kind::Standard, false, "standard");
    }
    if wanted("joined") {
        materials(&bench, &options, Kind::Standard, true, "joined");
    }
    if wanted("joined-distinct") {
        materials(&bench, &options, Kind::Distinct, true, "joined-distinct");
    }
    if wanted("joined-shared") {
        materials(&bench, &options, Kind::Shared, true, "joined-shared");
    }
    if wanted("edit") {
        edit(&bench, &options);
    }
    if wanted("bake") {
        bake(&bench);
    }
}
