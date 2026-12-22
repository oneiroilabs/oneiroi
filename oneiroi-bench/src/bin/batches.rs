//! Measures when it pays to split the calls of a node into dispatches of
//! similar sizes, instead of starting as many workgroups for each call as
//! the largest takes. Also counts how often the example graphs split.
//!
//! Run `cargo run -p oneiroi-bench --release --bin batches`.

use std::time::{Duration, Instant};

use glam::Vec3;
use oneiroi_bench::machine::gpu_device_or_why;
use oneiroi_core::{
    engine::{Engine, Instance},
    node::NodeRegistry,
    program::{ProgramBuilder, ProgramId},
    shader::WORKGROUP_SIZE,
};
use oneiroi_graph::{Library, examples};
use oneiroi_nodes::curve::{ControlPoint, NURBS, SAMPLE_CURVE, nurbs::clamped_uniform_knots};
use oneiroi_wgpu::{DISPATCH_IN_WORKGROUPS, GpuExecutor, SMALL_ON_CPU};

/// Never splits.
const NEVER: u64 = u64::MAX;
/// Splits wherever a call takes at most half of what the largest does.
const ALWAYS: u64 = 0;
/// Control points of every curve.
const POINTS: usize = 6;
/// Runs before the measured ones, for the clocks to go up.
const WARMUP: usize = 20;
/// Measured runs of both ways each, in turns.
const RUNS: usize = 60;

fn curve(call: usize, run: usize) -> Vec<ControlPoint> {
    (0..POINTS)
        .map(|i| {
            let t = i as f32 + call as f32 * 0.37 + run as f32 * 0.011;
            ControlPoint::at(Vec3::new((t * 0.9).sin() * 2.0, i as f32, (t * 1.3).cos()))
        })
        .collect()
}

fn frames(engine: &mut Engine<GpuExecutor>) -> ProgramId {
    let mut b = ProgramBuilder::new("frames");
    let points = b.param("points", &curve(0, 0));
    let knots = b.constant(&clamped_uniform_knots(POINTS));
    let samples = b.param_one_of::<u32>("samples", 8);
    let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
    let spacing = b.constant::<f32>(&[0.0]);
    let t = b.constant::<f32>(&[]);
    let frames = b
        .node(&SAMPLE_CURVE, &[segments, samples, spacing, t])
        .unwrap()[0];
    b.output("frames", frames);
    engine.add_program(b.finish())
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// One edit of every curve: how long the device took in µs, and how many
/// dispatches.
fn run(
    engine: &mut Engine<GpuExecutor>,
    instances: &mut [Instance],
    run: usize,
    dispatch: u64,
) -> (f64, usize) {
    engine.executor_mut().set_dispatch_in_workgroups(dispatch);
    for (call, instance) in instances.iter_mut().enumerate() {
        engine
            .set_param(instance, "points", &curve(call, run))
            .unwrap();
    }
    let before = engine.executor().stats().dispatches;
    engine.executor_mut().take_gpu_time();
    engine.evaluate(instances.iter_mut());
    let time = engine.executor_mut().take_gpu_time();
    let dispatches = engine.executor().stats().dispatches - before;
    engine.end_frame(0);
    let time = time.unwrap_or(Duration::ZERO).as_secs_f64() * 1e6;
    (time, dispatches)
}

/// A call of `large` workgroups among `small` of one, in one dispatch and
/// in two.
fn measure(engine: &mut Engine<GpuExecutor>, program: ProgramId, large: u32, small: usize) {
    let mut instances: Vec<Instance> = (0..=small)
        .map(|call| {
            let mut instance = engine.instantiate(program);
            let samples = if call == 0 {
                large * WORKGROUP_SIZE
            } else {
                32
            };
            engine
                .set_param(&mut instance, "samples", &[samples])
                .unwrap();
            instance
        })
        .collect();
    let mut times = [Vec::new(), Vec::new()];
    let mut dispatches = [0; 2];
    for at in 0..WARMUP + 2 * RUNS {
        // There and back, so that neither way always follows the other.
        let way = [0, 1, 1, 0][at % 4];
        let (time, count) = run(engine, &mut instances, at, [NEVER, ALWAYS][way]);
        dispatches[way] = count;
        if at >= WARMUP {
            times[way].push(time);
        }
    }
    assert_eq!(dispatches[0] + 1, dispatches[1], "one split more");
    let [one, two] = times.map(median);
    println!(
        "{large:>6} {small:>6} {:>10} {one:>10.2} {two:>10.2} {:>9.2}",
        u64::from(large - 1) * small as u64,
        one - two
    );
}

/// How many dispatches the graphs of `library` take in their first run
/// with every way to split.
fn count(name: &str, library: &Library, registry: &NodeRegistry, small_on_cpu: usize) {
    let counts = [NEVER, DISPATCH_IN_WORKGROUPS, 256, ALWAYS].map(|dispatch| {
        let (device, queue, _) = gpu_device_or_why().unwrap();
        let mut executor = GpuExecutor::new(device, queue);
        executor.set_small_on_cpu(small_on_cpu);
        executor.set_dispatch_in_workgroups(dispatch);
        let mut engine = Engine::new(executor);
        let lowered = library
            .lower_into(registry, engine.programs_mut())
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let mut instance = engine.instantiate(lowered[name]);
        engine.evaluate([&mut instance]);
        let stats = engine.executor().stats();
        assert!(engine.executor().errors().is_empty());
        (stats.dispatches, stats.gpu)
    });
    println!(
        "{name:>8} {small_on_cpu:>8} {:>9} {:>7} {:>8} {:>6} {:>7}",
        counts[0].1, counts[0].0, counts[1].0, counts[2].0, counts[3].0
    );
}

fn main() {
    let only = std::env::args().nth(1);
    let wants = |name: &str| only.as_deref().is_none_or(|only| only == name);
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let (device, queue, info) = gpu_device_or_why().unwrap_or_else(|why| panic!("{why}"));
    println!("{} on {:?}, {}", info.name, info.backend, info.driver_info);

    if wants("graphs") {
        println!("\nDispatches of the first run, by how many workgroups one is counted as");
        println!(
            "{:>8} {:>8} {:>9} {:>7} {:>8} {:>6} {:>7}",
            "graph", "small", "gpu nodes", "never", "default", "256", "always"
        );
        let mut fence = Library::default();
        fence.insert(examples::fence());
        for small_on_cpu in [SMALL_ON_CPU, 0] {
            count("fence", &fence, &registry, small_on_cpu);
            count("palace", &examples::palace(), &registry, small_on_cpu);
            count("meadow", &examples::meadow(), &registry, small_on_cpu);
        }
    }

    if wants("times") {
        let mut executor = GpuExecutor::new(device, queue);
        executor.set_small_on_cpu(0);
        assert!(executor.enable_profiling(), "no timestamps");
        let mut engine = Engine::new(executor);
        let program = frames(&mut engine);
        println!("\nOne large call among small ones of one workgroup, device time in µs");
        println!(
            "{:>6} {:>6} {:>10} {:>10} {:>10} {:>9}",
            "large", "small", "empty", "one", "split", "saved"
        );
        let start = Instant::now();
        for small in [32, 128, 512] {
            for large in [4, 16, 64, 256, 1024, 4096] {
                measure(&mut engine, program, large, small);
            }
        }
        eprintln!("{:.0} s", start.elapsed().as_secs_f64());
    }
}
