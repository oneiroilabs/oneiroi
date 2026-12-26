//! Runs the same programs on the CPU and on the GPU and compares.
//!
//! These tests need a graphics adapter. A software one is enough. Without
//! any they pass without having checked anything, unless
//! `ONEIROI_REQUIRE_GPU=1`, as on CI.

mod common;

use oneiroi_core::{cost::Prices, program::SlotId};
use oneiroi_core::{
    engine::{Engine, Executor, Instance, Metrics},
    program::{ProgramBuilder, ProgramId},
};
use oneiroi_nodes::curve::{
    ControlPoint, EvaluatedFrame, NURBS, NURBS_BATCH, SAMPLE_CURVE, SAMPLE_CURVE_BATCH,
    nurbs::clamped_uniform_knots,
};
use oneiroi_wgpu::{GpuExecutor, GpuStats, LevelStats};

/// Floats in one frame, so lengths below count frames.
const FLOATS: usize = size_of::<EvaluatedFrame>() / 4;

/// Nodes on the GPU, nodes on the CPU, compute passes and downloads.
fn counts(stats: GpuStats) -> (usize, usize, usize, usize) {
    (stats.gpu, stats.cpu, stats.dispatches, stats.downloads)
}

fn gpu() -> Option<Engine<GpuExecutor>> {
    Some(Engine::new(executor()?))
}

fn executor() -> Option<GpuExecutor> {
    let (device, queue) = device(|_| {})?;
    let mut executor = GpuExecutor::new(device, queue);
    // What is checked here is what the device does, however small.
    executor.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
    Some(executor)
}

/// One whose limits are those of the adapter after `limit`.
fn device(limit: impl FnOnce(&mut wgpu::Limits)) -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = common::instance();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        common::unchecked("no graphics adapter, nothing was checked");
        return None;
    };
    let mut limits = adapter.limits();
    limit(&mut limits);
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (oneiroi_wgpu::FEATURES | wgpu::Features::TIMESTAMP_QUERY),
        required_limits: limits,
        ..Default::default()
    };
    let Ok((device, queue)) = pollster::block_on(adapter.request_device(&descriptor)) else {
        common::unchecked("no device of the adapter, nothing was checked");
        return None;
    };
    if !GpuExecutor::supports(&device) {
        common::unchecked_without(
            common::Feature::BindingArrays,
            "no binding arrays, nothing was checked",
        );
        return None;
    }
    Some((device, queue))
}

/// A curve which bends in every direction.
fn points(count: usize) -> Vec<ControlPoint> {
    (0..count)
        .map(|i| {
            let t = i as f32;
            ControlPoint::at(glam::Vec3::new(
                (t * 0.9).sin() * 2.0,
                t * 0.7,
                (t * 1.3).cos(),
            ))
        })
        .collect()
}

/// `count` frames along every curve of `segments`.
fn sample(b: &mut ProgramBuilder, segments: SlotId, count: SlotId) -> SlotId {
    let spacing = b.constant::<f32>(&[0.0]);
    let t = b.constant::<f32>(&[]);
    b.node(&SAMPLE_CURVE, &[segments, count, spacing, t])
        .unwrap()[0]
}

/// The frames of a curve through `count` points.
fn program<E: Executor>(engine: &mut Engine<E>, count: usize) -> ProgramId {
    let mut b = ProgramBuilder::new("frames");
    let points = b.param("points", &points(count));
    let knots = b.constant(&clamped_uniform_knots(count));
    let samples = b.param_one_of::<u32>("samples", 8);
    let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
    let frames = sample(&mut b, segments, samples);
    b.output("frames", frames);
    engine.add_program(b.finish())
}

fn frames<E: Executor>(engine: &mut Engine<E>, instance: &mut Instance) -> Vec<f32> {
    engine.evaluate([&mut *instance]);
    let frames = engine.fetch::<EvaluatedFrame>(instance, "frames").unwrap();
    bytemuck::cast_slice(frames).to_vec()
}

fn assert_close(gpu: &[f32], cpu: &[f32]) {
    assert_eq!(gpu.len(), cpu.len());
    let worst = gpu
        .iter()
        .zip(cpu)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    // Frames are carried along the curve from segment to segment, so on a
    // long one both backends drift apart a little.
    assert!(worst < 1e-3, "the backends are {worst} apart");
}

#[test]
fn both_backends_compute_the_same_frames() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut cpu = Engine::default();

    for count in [4, 9, 200] {
        let (gpu_program, cpu_program) = (program(&mut gpu, count), program(&mut cpu, count));
        let mut on_gpu = gpu.instantiate(gpu_program);
        let mut on_cpu = cpu.instantiate(cpu_program);

        let a = frames(&mut gpu, &mut on_gpu);
        let b = frames(&mut cpu, &mut on_cpu);
        assert_eq!(a.len(), 8 * FLOATS);
        assert_close(&a, &b);

        // More samples than one workgroup covers.
        gpu.set_param(&mut on_gpu, "samples", &[100u32]).unwrap();
        cpu.set_param(&mut on_cpu, "samples", &[100u32]).unwrap();
        assert_close(
            &frames(&mut gpu, &mut on_gpu),
            &frames(&mut cpu, &mut on_cpu),
        );
    }

    assert!(gpu.executor().errors().is_empty());
}

#[test]
fn nodes_run_once_on_the_gpu() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let program = program(&mut gpu, 9);
    let mut instance = gpu.instantiate(program);

    // The curve and its frames are made on the GPU: the pieces of the
    // curve, its segments, and the frames, a pass each. Where the segments
    // and the frames of each curve start the CPU knows without a pass.
    frames(&mut gpu, &mut instance);
    assert_eq!(counts(gpu.executor().stats()), (2, 0, 3, 1));

    // What is in the store already is not computed again.
    frames(&mut gpu, &mut instance);
    assert_eq!(counts(gpu.executor().stats()), (2, 0, 3, 1));

    gpu.set_param(&mut instance, "samples", &[3u32]).unwrap();
    assert_eq!(frames(&mut gpu, &mut instance).len(), 3 * FLOATS);
    assert_eq!(counts(gpu.executor().stats()), (3, 0, 4, 2));
}

/// A value which is asked for arrives once the device is done with it, and
/// nothing waits for it before.
#[test]
fn a_value_asked_for_arrives_later() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let program = program(&mut gpu, 9);
    let mut instance = gpu.instantiate(program);
    gpu.evaluate([&mut instance]);
    let key = gpu.output_key(&instance, "frames").unwrap();
    let submits = gpu.executor().stats().submits;

    let (store, executor) = gpu.parts_mut();
    executor.request(store, &[key]);
    // Asking again while it is on its way asks for nothing.
    let buffers = executor.stats().buffers;
    executor.request(store, &[key, key]);
    assert_eq!(executor.stats().buffers, buffers);
    // It is not even copied before the next work is handed over.
    executor.receive(store);
    assert!(!store.is_resident(key));
    assert_eq!(executor.stats().submits, submits);

    executor.sync(store);
    assert_eq!(executor.stats().submits, submits + 1);
    executor.wait();
    executor.receive(store);
    assert!(store.is_resident(key));
    assert_eq!(executor.stats().downloads, 1);

    let arrived = frames(&mut gpu, &mut instance);
    assert_eq!(gpu.executor().stats().downloads, 1);
    let mut cpu = Engine::default();
    let program = self::program(&mut cpu, 9);
    let mut instance = cpu.instantiate(program);
    assert_close(&arrived, &frames(&mut cpu, &mut instance));
}

/// Work list, nodes, nodes on the GPU, dispatches and downloads of each level
/// of the last run.
fn levels(gpu: &Engine<GpuExecutor>) -> Vec<(u32, u32, u32, u32, u32)> {
    gpu.executor()
        .levels()
        .iter()
        .map(|level: &LevelStats| {
            (
                level.work_list,
                level.nodes,
                level.on_gpu,
                level.dispatches,
                level.downloads,
            )
        })
        .collect()
}

#[test]
fn each_run_says_what_its_levels_ran() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let program = program(&mut gpu, 9);
    let mut instance = gpu.instantiate(program);

    // The curve, then its frames, which read it: two levels of one work list.
    // The curve takes two passes, its pieces and its segments.
    frames(&mut gpu, &mut instance);
    assert_eq!(levels(&gpu), [(0, 1, 1, 2, 0), (0, 1, 1, 1, 0)]);

    // Only the frames run again: the levels before are forgotten.
    gpu.set_param(&mut instance, "samples", &[3u32]).unwrap();
    frames(&mut gpu, &mut instance);
    assert_eq!(levels(&gpu), [(0, 1, 1, 1, 0)]);
}

#[test]
fn levels_get_the_device_time_once_it_arrived() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    gpu.executor_mut().set_metrics(Metrics::Gpu);
    if !gpu.executor().measures_gpu() {
        common::unchecked("no timestamps, levels were not timed");
        return;
    }
    let program = program(&mut gpu, 9);
    let mut instance = gpu.instantiate(program);
    gpu.evaluate([&mut instance]);
    // Handed over, and nobody waited for the device.
    let levels = gpu.executor().levels();
    assert_eq!(levels.len(), 2);
    assert!(levels.iter().all(|level| level.gpu.is_none()), "{levels:?}");

    gpu.executor_mut().wait();
    gpu.executor_mut().receive_times();
    let levels = gpu.executor().levels();
    assert!(levels.iter().all(|level| level.gpu.is_some()), "{levels:?}");

    // The next run starts without them; what is left of the one before
    // arriving late is not taken for its levels.
    gpu.set_param(&mut instance, "samples", &[3u32]).unwrap();
    gpu.evaluate([&mut instance]);
    gpu.executor_mut().wait();
    gpu.executor_mut().receive_times();
    let levels = gpu.executor().levels();
    assert_eq!(levels.len(), 1);
    assert!(levels[0].gpu.is_some(), "{levels:?}");
}

#[test]
fn metrics_off_measure_nothing_and_change_nothing() {
    let (Some(mut off), Some(mut on)) = (gpu(), gpu()) else {
        return;
    };
    off.executor_mut().set_metrics(Metrics::Off);
    let (a, b) = (program(&mut off, 9), program(&mut on, 9));
    let (mut a, mut b) = (off.instantiate(a), on.instantiate(b));
    let off_frames = frames(&mut off, &mut a);
    let on_frames = frames(&mut on, &mut b);
    assert_eq!(off_frames, on_frames);
    // What is counted anyway is, what has to be timed is not.
    assert_eq!(off.executor().stats(), on.executor().stats());
    assert!(off.executor().levels().is_empty());
    assert!(off.executor_mut().take_phases().is_empty());
    assert!(!on.executor().levels().is_empty());
    assert!(!on.executor_mut().take_phases().is_empty());
}

#[test]
fn small_work_the_cpu_can_read_runs_there() {
    let Some(mut gpu) = executor() else {
        return;
    };
    gpu.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Cheapest);
    let mut gpu = Engine::new(gpu);
    let mut cpu = Engine::default();
    let (gpu_program, cpu_program) = (program(&mut gpu, 9), program(&mut cpu, 9));
    let (mut a, mut b) = (gpu.instantiate(gpu_program), cpu.instantiate(cpu_program));

    // The curve and a few frames are smaller than what the device is
    // worth: the CPU makes them, and nothing goes to the device or comes
    // back from it.
    gpu.evaluate([&mut a]);
    let stats = gpu.executor().stats();
    assert_eq!(
        (stats.gpu, stats.cpu, stats.submits, stats.downloads),
        (0, 2, 0, 0)
    );
    cpu.evaluate([&mut b]);
    assert_close(
        bytemuck::cast_slice(gpu.fetch::<EvaluatedFrame>(&a, "frames").unwrap()),
        bytemuck::cast_slice(cpu.read::<EvaluatedFrame>(&b, "frames").unwrap()),
    );

    // Many frames are made on the device, from the curve the CPU made,
    // which goes up instead of anything coming back.
    let samples = 4096u32;
    gpu.set_param(&mut a, "samples", &[samples]).unwrap();
    cpu.set_param(&mut b, "samples", &[samples]).unwrap();
    gpu.evaluate([&mut a]);
    let stats = gpu.executor().stats();
    assert_eq!(
        (stats.gpu, stats.cpu, stats.submits, stats.downloads),
        (1, 2, 1, 0)
    );
    assert_close(&frames(&mut gpu, &mut a), &frames(&mut cpu, &mut b));

    // Where handing work over costs nothing, a few frames go there too.
    gpu.executor_mut().set_prices(Prices {
        submit: 0.0,
        record: 0.0,
        barrier: 0.0,
        ..Prices::DESKTOP
    });
    gpu.set_param(&mut a, "samples", &[5u32]).unwrap();
    gpu.evaluate([&mut a]);
    let stats = gpu.executor().stats();
    assert_eq!((stats.gpu, stats.cpu), (2, 2));
}

#[test]
fn calls_of_one_node_share_a_pass() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut cpu = Engine::default();

    // Curves of different lengths and with different numbers of samples.
    let mut on_gpu = Vec::new();
    let mut on_cpu = Vec::new();
    for (count, samples) in [(4, 2u32), (9, 70), (30, 8), (6, 33), (12, 8)] {
        let (gpu_program, cpu_program) = (program(&mut gpu, count), program(&mut cpu, count));
        let (mut a, mut b) = (gpu.instantiate(gpu_program), cpu.instantiate(cpu_program));
        gpu.set_param(&mut a, "samples", &[samples]).unwrap();
        cpu.set_param(&mut b, "samples", &[samples]).unwrap();
        on_gpu.push(a);
        on_cpu.push(b);
    }

    // The pieces of five curves in a single pass, their segments in
    // another, then all of their frames in a third.
    assert_eq!(gpu.evaluate(&mut on_gpu), 10);
    assert_eq!(counts(gpu.executor().stats()), (10, 0, 3, 0));

    cpu.evaluate(&mut on_cpu);
    for (a, b) in on_gpu.iter().zip(&on_cpu) {
        let a = gpu.fetch::<EvaluatedFrame>(a, "frames").unwrap();
        let b = cpu.read::<EvaluatedFrame>(b, "frames").unwrap();
        assert_close(bytemuck::cast_slice(a), bytemuck::cast_slice(b));
    }
}

/// A long curve sampled finely among many short ones gets a dispatch of its
/// own, and all of them their own frames.
#[test]
fn a_large_call_does_not_pad_the_small_ones() {
    let (Some(mut gpu), mut cpu) = (gpu(), Engine::default()) else {
        return;
    };
    let programs = (program(&mut gpu, 6), program(&mut cpu, 6));
    let (mut on_gpu, mut on_cpu) = (Vec::new(), Vec::new());
    for index in 0..40u32 {
        let samples = if index == 17 { 40_000 } else { 2 + index };
        let mut a = gpu.instantiate(programs.0);
        let mut b = cpu.instantiate(programs.1);
        gpu.set_param(&mut a, "samples", &[samples]).unwrap();
        cpu.set_param(&mut b, "samples", &[samples]).unwrap();
        on_gpu.push(a);
        on_cpu.push(b);
    }
    // The curve is the same for all, made in two dispatches. The frames
    // take one for the long one and one for the others.
    gpu.evaluate(&mut on_gpu);
    assert_eq!(counts(gpu.executor().stats()), (41, 0, 4, 0));

    cpu.evaluate(&mut on_cpu);
    for (a, b) in on_gpu.iter().zip(&on_cpu) {
        let a = gpu.fetch::<EvaluatedFrame>(a, "frames").unwrap();
        let b = cpu.read::<EvaluatedFrame>(b, "frames").unwrap();
        assert_close(bytemuck::cast_slice(a), bytemuck::cast_slice(b));
    }
}

#[test]
fn nothing_is_made_again_once_it_runs() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let id = program(&mut gpu, 30);
    let mut instance = gpu.instantiate(id);
    frames(&mut gpu, &mut instance);
    let warm = gpu.executor().stats();

    // Every change runs the frames on the GPU again. None of it needs a
    // buffer of its own.
    for samples in [10u32, 12, 16, 9, 30, 4] {
        gpu.set_param(&mut instance, "samples", &[samples]).unwrap();
        gpu.plan([&mut instance]);
        gpu.flush();
        let stats = gpu.executor().stats();
        assert_eq!(stats.buffers, warm.buffers, "{stats:?}");
    }
    // Each run was handed to the device at once.
    let stats = gpu.executor().stats();
    assert_eq!(stats.submits - warm.submits, 6, "{stats:?}");
    assert!(
        stats.buffers <= 4,
        "the ring, a page and the readback: {stats:?}"
    );
}

#[test]
fn edge_cases_match_the_cpu() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut cpu = Engine::default();
    let (gpu_program, cpu_program) = (program(&mut gpu, 9), program(&mut cpu, 9));
    let mut on_gpu = gpu.instantiate(gpu_program);
    let mut on_cpu = cpu.instantiate(cpu_program);

    // A single frame is at the start, none at all is nothing.
    for (samples, expected) in [(0u32, 0), (1, 1), (2, 2)] {
        gpu.set_param(&mut on_gpu, "samples", &[samples]).unwrap();
        cpu.set_param(&mut on_cpu, "samples", &[samples]).unwrap();
        let a = frames(&mut gpu, &mut on_gpu);
        assert_eq!(a.len(), expected * FLOATS);
        assert_close(&a, &frames(&mut cpu, &mut on_cpu));
    }

    // Three points are no curve, so there is nothing to sample.
    gpu.set_param(&mut on_gpu, "points", &points(3)).unwrap();
    assert!(frames(&mut gpu, &mut on_gpu).is_empty());

    // A straight line has no curvature to derive a frame from.
    let line: Vec<_> = (0..6)
        .map(|i| ControlPoint::at(glam::Vec3::X * i as f32))
        .collect();
    gpu.set_param(&mut on_gpu, "points", &line).unwrap();
    cpu.set_param(&mut on_cpu, "points", &line).unwrap();
    gpu.set_param(&mut on_gpu, "samples", &[5u32]).unwrap();
    cpu.set_param(&mut on_cpu, "samples", &[5u32]).unwrap();
    let a = frames(&mut gpu, &mut on_gpu);
    assert!(a.iter().all(|value| value.is_finite()));
    assert_close(&a, &frames(&mut cpu, &mut on_cpu));
}

mod staying_on_the_gpu {
    use glam::Vec3;
    use oneiroi_core::node::{
        DeviceCaps, GpuKernel, GpuOutput, Inputs, NodeDef, Outputs, PortDecl,
    };
    use oneiroi_nodes::curve::nurbs::MovingFrame;

    use super::*;

    fn positions(inputs: &Inputs<'_>, outputs: &mut Outputs) {
        let positions: Vec<_> = inputs
            .get::<EvaluatedFrame>(0)
            .iter()
            .map(|frame| MovingFrame::from(*frame).position)
            .collect();
        outputs.set(0, &positions);
    }

    const INPUTS: &[PortDecl] = &[PortDecl::new::<EvaluatedFrame>("frames")];
    const OUTPUTS: &[PortDecl] = &[PortDecl::new::<Vec3>("positions")];

    /// Reads what another kernel computed.
    static ON_GPU: NodeDef = NodeDef {
        id: "test.positions",
        version: 0,
        inputs: INPUTS,
        outputs: OUTPUTS,
        cpu: positions,
        bounds: None,
        gpu: &[GpuKernel {
            wgsl: "fn positions(index: u32) -> vec3<f32> { return in_frames(index).position; }",
            outputs: &[GpuOutput {
                entry: "positions",
                len: |inputs| inputs.len(0),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            reads: &[],
            accepts: None,
            examples: &[],
            work: oneiroi_core::cost::write,
            stages: &[],
        }],
    };

    /// The same node without a kernel.
    static ON_CPU: NodeDef = NodeDef {
        id: "test.positions_cpu",
        version: 0,
        inputs: INPUTS,
        outputs: OUTPUTS,
        cpu: positions,
        bounds: None,
        gpu: &[],
    };

    fn chain<E: Executor>(engine: &mut Engine<E>, last: &'static NodeDef) -> ProgramId {
        let mut b = ProgramBuilder::new("positions");
        let points = b.param("points", &points(9));
        let knots = b.constant(&clamped_uniform_knots(9));
        let samples = b.constant::<u32>(&[8]);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let frames = sample(&mut b, segments, samples);
        let positions = b.node(last, &[frames]).unwrap()[0];
        b.output("frames", frames);
        b.output("positions", positions);
        engine.add_program(b.finish())
    }

    fn reference(points: Option<&[ControlPoint]>) -> (Vec<Vec3>, Vec<f32>) {
        let mut cpu = Engine::default();
        let program = chain(&mut cpu, &ON_CPU);
        let mut instance = cpu.instantiate(program);
        if let Some(points) = points {
            cpu.set_param(&mut instance, "points", points).unwrap();
        }
        cpu.evaluate([&mut instance]);
        let frames = cpu.read::<EvaluatedFrame>(&instance, "frames").unwrap();
        (
            cpu.read::<Vec3>(&instance, "positions").unwrap().to_vec(),
            bytemuck::cast_slice(frames).to_vec(),
        )
    }

    fn close(gpu: &[Vec3], cpu: &[Vec3]) {
        assert_eq!(gpu.len(), cpu.len());
        assert!(gpu.iter().zip(cpu).all(|(a, b)| a.distance(*b) < 1e-4));
    }

    #[test]
    fn a_kernel_reads_what_another_one_left_on_the_gpu() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let program = chain(&mut gpu, &ON_GPU);
        let mut instance = gpu.instantiate(program);
        gpu.evaluate([&mut instance]);

        // Three kernels ran, the curve in two passes and the others in one
        // each, and nothing came back.
        assert_eq!(counts(gpu.executor().stats()), (3, 0, 4, 0));
        assert!(gpu.read::<EvaluatedFrame>(&instance, "frames").is_none());
        assert!(gpu.read::<Vec3>(&instance, "positions").is_none());

        // Only what is asked for is brought back.
        let positions = gpu.fetch::<Vec3>(&instance, "positions").unwrap().to_vec();
        close(&positions, &reference(None).0);
        assert_eq!(gpu.executor().stats().downloads, 1);
        assert!(gpu.read::<EvaluatedFrame>(&instance, "frames").is_none());

        // Once it is here it stays here.
        gpu.fetch::<Vec3>(&instance, "positions").unwrap();
        assert_eq!(gpu.executor().stats().downloads, 1);
        assert!(gpu.read::<Vec3>(&instance, "positions").is_some());
    }

    #[test]
    fn a_node_on_the_cpu_gets_what_it_reads() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let program = chain(&mut gpu, &ON_CPU);
        let mut instance = gpu.instantiate(program);
        gpu.evaluate([&mut instance]);

        // The frames were brought back for the node which has no kernel.
        assert_eq!(counts(gpu.executor().stats()), (2, 1, 3, 1));
        close(
            gpu.read::<Vec3>(&instance, "positions").unwrap(),
            &reference(None).0,
        );
    }

    #[test]
    fn elements_can_be_taken_of_what_only_the_gpu_has() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        // The positions of the frames, one curve at a time.
        let mut b = ProgramBuilder::new("one position");
        let frame = b.param::<EvaluatedFrame>("frame", &[]);
        let position = b.node(&ON_GPU, &[frame]).unwrap()[0];
        b.output("positions", position);
        let one = gpu.add_program(b.finish());

        let mut b = ProgramBuilder::new("each position");
        let points = b.param("points", &points(9));
        let knots = b.constant(&clamped_uniform_knots(9));
        let samples = b.constant::<u32>(&[8]);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let frames = sample(&mut b, segments, samples);
        let positions = b
            .for_each(gpu.programs(), one, &[Some(frames)], 0, 1000)
            .unwrap();
        b.output("positions", positions[0]);
        let id = gpu.add_program(b.finish());
        let mut instance = gpu.instantiate(id);
        gpu.evaluate([&mut instance]);

        // The frames never came over: those of each curve were read where
        // they are. Where each curve starts, to know how often to run, the
        // CPU knew already.
        assert_eq!(gpu.executor().stats().downloads, 0);
        close(
            gpu.fetch::<Vec3>(&instance, "positions").unwrap(),
            &reference(None).0,
        );
        assert_eq!(gpu.executor().stats().downloads, 1);
    }

    #[test]
    fn the_cpu_can_write_next_to_what_the_gpu_holds() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let program = chain(&mut gpu, &ON_GPU);
        let mut first = gpu.instantiate(program);
        gpu.evaluate([&mut first]);

        // More curves are built on the CPU and uploaded into the pages
        // which hold the frames of the first one.
        for count in 0..6 {
            let moved: Vec<_> = points(9)
                .into_iter()
                .map(|point| ControlPoint::at(point.position + glam::Vec3::X * count as f32))
                .collect();
            let mut other = gpu.instantiate(program);
            gpu.set_param(&mut other, "points", &moved).unwrap();
            gpu.evaluate([&mut other]);
            close(
                gpu.fetch::<Vec3>(&other, "positions").unwrap(),
                &reference(Some(&moved)).0,
            );
        }

        let frames = gpu.fetch::<EvaluatedFrame>(&first, "frames").unwrap();
        assert_close(bytemuck::cast_slice(frames), &reference(None).1);
    }
}

mod for_each {
    use oneiroi_core::types::DataType;
    use oneiroi_nodes::curve::nurbs::CurveSegment;

    use super::*;

    /// 16 frames along a curve.
    fn one_curve<E: Executor>(engine: &mut Engine<E>) -> ProgramId {
        let mut b = ProgramBuilder::new("one curve");
        let segments = b.param::<CurveSegment>("segments", &[]);
        let samples = b.constant::<u32>(&[16]);
        let frames = sample(&mut b, segments, samples);
        b.output("frames", frames);
        engine.add_program(b.finish())
    }

    /// The frames of two curves, made one curve at a time and gathered,
    /// and the same frames made at once.
    fn program<E: Executor>(engine: &mut Engine<E>) -> ProgramId {
        let one = one_curve(engine);
        let mut b = ProgramBuilder::new("each curve");
        let mut both = points(9);
        both.extend(
            points(7)
                .iter()
                .map(|point| ControlPoint::at(point.position + glam::Vec3::X * 5.0)),
        );
        let points = b.param_grouped("points", ControlPoint::INFO, bytemuck::cast_slice(&both));
        let knots = b.constant::<f32>(&[]);
        let samples = b.constant::<u32>(&[16]);
        // Both curves at once, with the batches.
        let segments = b.node(&NURBS_BATCH, &[points, knots]).unwrap()[0];
        let each = b
            .for_each(engine.programs(), one, &[Some(segments)], 0, 100)
            .unwrap();
        let (spacing, t) = (b.constant::<f32>(&[0.0]), b.constant::<f32>(&[]));
        let whole = b
            .node(&SAMPLE_CURVE_BATCH, &[segments, samples, spacing, t])
            .unwrap()[0];
        b.output("each", each[0]);
        b.output("whole", whole);
        engine.add_program(b.finish())
    }

    fn frames<E: Executor>(engine: &mut Engine<E>, instance: &Instance, name: &str) -> Vec<f32> {
        let frames = engine.fetch::<EvaluatedFrame>(instance, name).unwrap();
        bytemuck::cast_slice(frames).to_vec()
    }

    #[test]
    fn calls_for_each_group_run_on_the_gpu_too() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let mut cpu = Engine::default();
        let (on_gpu, on_cpu) = (program(&mut gpu), program(&mut cpu));
        let (mut a, mut b) = (gpu.instantiate(on_gpu), cpu.instantiate(on_cpu));
        gpu.set_param(&mut a, "points#groups", &[0u32, 9, 16])
            .unwrap();
        cpu.set_param(&mut b, "points#groups", &[0u32, 9, 16])
            .unwrap();
        gpu.evaluate([&mut a]);
        cpu.evaluate([&mut b]);

        let each = frames(&mut gpu, &a, "each");
        assert_eq!(each.len(), 2 * 16 * FLOATS);
        assert_close(&each, &frames(&mut cpu, &b, "each"));
        // Curve by curve is the same as all at once, and the curves stay
        // apart.
        assert_eq!(gpu.groups(&a, "each"), Some(&[0, 16, 32][..]));
        assert_close(&each, &frames(&mut gpu, &a, "whole"));

        // Everything on the device: the curves in two passes, the frames of
        // both in a single pass, gathered, and the frames of both at once.
        // Only what was asked for came back.
        let stats = gpu.executor().stats();
        assert_eq!(
            (stats.cpu, stats.gpu, stats.downloads),
            (0, 4, 2),
            "{stats:?}"
        );
        assert_eq!(stats.dispatches, 5, "{stats:?}");
    }
}

mod long_curves {
    use oneiroi_nodes::curve::nurbs::CurveSegment;

    use super::*;

    fn segments<E: Executor>(engine: &mut Engine<E>, count: usize) -> Vec<f32> {
        let mut b = ProgramBuilder::new("long curve");
        let points = b.param("points", &points(count));
        let knots = b.constant::<f32>(&[]);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        b.output("segments", segments);
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        let segments = engine.fetch::<CurveSegment>(&instance, "segments").unwrap();
        bytemuck::cast_slice(segments).to_vec()
    }

    #[test]
    fn long_curves_drift_apart_only_a_little() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let mut cpu = Engine::default();

        // Every segment carries the frame on from the one before, and both
        // backends round a little differently on the way. The shape of the
        // curve is the same, the stored normals move apart slowly.
        let (a, b) = (segments(&mut gpu, 2000), segments(&mut cpu, 2000));
        assert_eq!(gpu.executor().stats().gpu, 1);
        assert_eq!(a.len(), b.len());
        let words = size_of::<CurveSegment>() / 4;
        let (mut shape, mut normals) = (0.0f32, 0.0f32);
        for (a, b) in a.chunks_exact(words).zip(b.chunks_exact(words)) {
            for (a, b) in a[..18].iter().zip(&b[..18]) {
                shape = shape.max((a - b).abs() / (1.0 + b.abs()));
            }
            for (a, b) in a[18..22].iter().zip(&b[18..22]) {
                normals = normals.max((a - b).abs());
            }
        }
        assert!(shape <= 1e-4, "the shapes are {shape} apart");
        assert!(normals < 1e-3, "the normals are {normals} apart");

        // Longer ones are left to the CPU.
        let (a, b) = (segments(&mut gpu, 5000), segments(&mut cpu, 5000));
        assert_eq!(gpu.executor().stats().cpu, 1);
        assert_eq!(a, b);
    }
}

#[test]
fn a_scaled_sweep_runs_on_the_gpu() {
    use glam::Vec3;
    use oneiroi_nodes::{
        curve::{SWEEP, TubePatch, polyline},
        primitive::CIRCLE,
    };
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut registry = oneiroi_core::node::NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let mut b = ProgramBuilder::new("spike");
    let spine = b.constant(&polyline(
        &[
            Vec3::ZERO,
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 0.0),
        ],
        false,
    ));
    let radius = b.constant::<f32>(&[0.2]);
    let circle = b.node(&CIRCLE, &[radius]).unwrap()[0];
    let ends = b.constant::<u32>(&[0]);
    let scale = b.constant(&polyline(
        &[
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.7, 1.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
        ],
        false,
    ));
    let surface = b
        .generic(&registry, &SWEEP, &[spine, circle, ends, scale])
        .unwrap()[0];
    b.output("surface", surface);
    let id = gpu.add_program(b.finish());
    let mut instance = gpu.instantiate(id);
    gpu.evaluate([&mut instance]);

    // The circle and the sweep, both on the GPU.
    assert_eq!(gpu.executor().stats().cpu, 0);
    let patches = gpu
        .fetch::<TubePatch>(&instance, "surface")
        .unwrap()
        .to_vec();
    // Two segments, each in up to two pieces, and two caps: the first
    // segment is not cut, so it has a piece which is not there, and the tip
    // has no cap.
    assert_eq!(patches.len(), 2 * 2 + 2);
    let kinds: Vec<_> = patches.iter().map(TubePatch::kind).collect();
    use oneiroi_nodes::curve::PatchKind::{None, Side, Start};
    assert_eq!(kinds, [Side, None, Side, Side, Start, None]);
}

/// A curve of constant points, sampled, and moved by the only parameter: its
/// constants run on the GPU when they are folded.
#[test]
fn a_program_folds_on_the_gpu_as_on_the_cpu() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let build = || {
        let mut b = ProgramBuilder::new("folded on the device");
        let points = b.constant(&points(9));
        let knots = b.constant::<f32>(&[]);
        let curve = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let samples = b.constant::<u32>(&[16]);
        let frames = sample(&mut b, curve, samples);
        let offset = b.param_one_of::<glam::Vec3>("offset", glam::Vec3::ZERO);
        let moved = b
            .node(&oneiroi_nodes::curve::TRANSLATE, &[curve, offset])
            .unwrap()[0];
        b.output("frames", frames);
        b.output("moved", moved);
        b.finish()
    };
    let mut cpu = Engine::default();
    let on_cpu = cpu.add_program(build());
    let on_gpu = gpu.add_program(build());
    let folded = gpu.fold(on_gpu);
    // NURBS and Sample Curve are folded away, only Translate is left.
    assert_eq!(gpu.programs().get(folded).ops.len(), 1);

    let (mut a, mut b) = (cpu.instantiate(on_cpu), gpu.instantiate(folded));
    for offset in [glam::Vec3::ZERO, glam::Vec3::new(1.0, 2.0, 3.0)] {
        cpu.set_param(&mut a, "offset", &[offset]).unwrap();
        gpu.set_param(&mut b, "offset", &[offset]).unwrap();
        cpu.evaluate([&mut a]);
        gpu.evaluate([&mut b]);
        use oneiroi_nodes::curve::nurbs::CurveSegment as Segment;
        let frames = numbers::<_, EvaluatedFrame>(&mut gpu, &b, "frames");
        assert_close(
            &frames,
            &numbers::<_, EvaluatedFrame>(&mut cpu, &a, "frames"),
        );
        let moved = numbers::<_, Segment>(&mut gpu, &b, "moved");
        assert_close(&moved, &numbers::<_, Segment>(&mut cpu, &a, "moved"));
    }
}

/// The output `name` of `instance` as plain numbers.
fn numbers<E: Executor, T: oneiroi_core::types::DataType>(
    engine: &mut Engine<E>,
    instance: &Instance,
    name: &str,
) -> Vec<f32> {
    bytemuck::cast_slice(engine.fetch::<T>(instance, name).unwrap()).to_vec()
}

fn registry() -> oneiroi_core::node::NodeRegistry {
    let mut registry = oneiroi_core::node::NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    registry
}

#[test]
fn values_are_right_while_kernels_compile_in_the_background() {
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut cpu = Engine::default();
    gpu.executor_mut().compile_in_background(registry().iter());

    // Whatever is ready by now runs on the GPU and the rest on the CPU,
    // which has to come out the same either way.
    let (gpu_program, cpu_program) = (program(&mut gpu, 30), program(&mut cpu, 30));
    let (mut on_gpu, mut on_cpu) = (gpu.instantiate(gpu_program), cpu.instantiate(cpu_program));
    assert_close(
        &frames(&mut gpu, &mut on_gpu),
        &frames(&mut cpu, &mut on_cpu),
    );
    let before = gpu.executor().stats();
    assert_eq!(before.gpu + before.cpu, 2);

    // Once all are compiled, every node with a kernel runs on the GPU.
    gpu.executor_mut().wait_for_pipelines();
    assert!(!gpu.executor().compiling());
    assert!(
        gpu.executor().errors().is_empty(),
        "{:?}",
        gpu.executor().errors()
    );
    gpu.set_param(&mut on_gpu, "samples", &[40u32]).unwrap();
    cpu.set_param(&mut on_cpu, "samples", &[40u32]).unwrap();
    assert_close(
        &frames(&mut gpu, &mut on_gpu),
        &frames(&mut cpu, &mut on_cpu),
    );
    let after = gpu.executor().stats();
    assert_eq!((after.gpu - before.gpu, after.cpu - before.cpu), (1, 0));
}

mod join {
    use oneiroi_core::{
        engine::GatherRange,
        store::{ContentKey, Store},
        types::DataType,
    };

    use super::*;

    /// Two curves of their own, joined, and the frames along each.
    fn program<E: Executor>(engine: &mut Engine<E>) -> ProgramId {
        let mut b = ProgramBuilder::new("joined curves");
        let curve = |b: &mut ProgramBuilder, name: &str, count: usize, x: f32| {
            let points: Vec<_> = points(count)
                .iter()
                .map(|point| ControlPoint::at(point.position + glam::Vec3::X * x))
                .collect();
            let points = b.param(name, &points);
            let knots = b.constant::<f32>(&[]);
            b.node(&NURBS, &[points, knots]).unwrap()[0]
        };
        let (one, two) = (curve(&mut b, "one", 9, 0.0), curve(&mut b, "two", 7, 5.0));
        let joined = b.join(&[one, two]).unwrap();
        let samples = b.constant::<u32>(&[16]);
        let (spacing, t) = (b.constant::<f32>(&[0.0]), b.constant::<f32>(&[]));
        let frames = b
            .node(&SAMPLE_CURVE_BATCH, &[joined, samples, spacing, t])
            .unwrap()[0];
        b.output("joined", joined);
        b.output("frames", frames);
        engine.add_program(b.finish())
    }

    #[test]
    fn curves_are_joined_on_the_gpu() {
        let Some(mut gpu) = gpu() else {
            return;
        };
        let mut cpu = Engine::default();
        let (on_gpu, on_cpu) = (program(&mut gpu), program(&mut cpu));
        let (mut a, mut b) = (gpu.instantiate(on_gpu), cpu.instantiate(on_cpu));
        gpu.evaluate([&mut a]);
        cpu.evaluate([&mut b]);

        // Everything ran on the device, and nothing came back on the way:
        // where the second curve starts is known from how long the first is.
        let stats = gpu.executor().stats();
        assert_eq!((stats.cpu, stats.downloads), (0, 0), "{stats:?}");
        assert_eq!(gpu.groups(&a, "joined"), Some(&[0, 6, 10][..]));
        assert_eq!(gpu.groups(&a, "joined"), cpu.groups(&b, "joined"));

        // The curves the backends made differ in their last bits only.
        let joined: Vec<f32> = gpu.fetch::<f32>(&a, "joined").unwrap().to_vec();
        assert_close(&joined, cpu.read::<f32>(&b, "joined").unwrap());
        let frames: Vec<f32> =
            bytemuck::cast_slice(gpu.fetch::<EvaluatedFrame>(&a, "frames").unwrap()).to_vec();
        assert_eq!(frames.len(), 2 * 16 * FLOATS);
        let expected: &[f32] =
            bytemuck::cast_slice(cpu.read::<EvaluatedFrame>(&b, "frames").unwrap());
        assert_close(&frames, expected);
    }

    #[test]
    fn small_curves_the_cpu_has_are_joined_there() {
        let Some(mut gpu) = executor() else {
            return;
        };
        gpu.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Cheapest);
        let mut gpu = Engine::new(gpu);
        let mut cpu = Engine::default();
        let (on_gpu, on_cpu) = (program(&mut gpu), program(&mut cpu));
        let (mut a, mut b) = (gpu.instantiate(on_gpu), cpu.instantiate(on_cpu));
        gpu.evaluate([&mut a]);
        cpu.evaluate([&mut b]);

        // Both curves, their join and the frames: nothing on the device.
        let stats = gpu.executor().stats();
        assert_eq!(
            (stats.cpu, stats.submits, stats.downloads),
            (3, 0, 0),
            "{stats:?}"
        );
        assert_eq!(gpu.groups(&a, "joined"), cpu.groups(&b, "joined"));
        assert_eq!(
            gpu.fetch::<f32>(&a, "joined").unwrap(),
            cpu.read::<f32>(&b, "joined").unwrap()
        );
    }

    #[test]
    fn offsets_only_the_gpu_has_are_moved_there() {
        let Some(mut gpu) = executor() else {
            return;
        };
        let mut store = Store::new();
        let offsets = [0u32, 2, 5];
        let known = ContentKey::of_data(&u32::INFO, &offsets);
        store.insert(known, &offsets);
        // A copy made on the device, which only the device has.
        let remote = ContentKey::of_data(&u32::INFO, &[1]);
        gpu.gather(&mut store, &[known], remote);
        assert!(!store.is_resident(remote));
        // As the engine does between a join and one which reads it. Without it
        // both share a dispatch, and which goes first is up to the device.
        gpu.execute(&mut store, &[]);

        let moved = ContentKey::of_data(&u32::INFO, &[2]);
        let ranges = [
            GatherRange::whole(known, 3),
            GatherRange {
                key: remote,
                start: 1,
                len: 2,
                add: 10,
                clamp: 4,
            },
        ];
        gpu.gather_ranges(&mut store, &ranges, moved);
        assert!(!store.is_resident(moved));
        assert_eq!(gpu.stats().downloads, 0);

        gpu.download(&mut store, &[moved]);
        assert_eq!(store.read::<u32>(moved), Some(&[0, 2, 5, 12, 14][..]));
    }
}

#[test]
fn many_small_uploads_leave_what_only_the_gpu_has_alone() {
    use oneiroi_nodes::curve::nurbs::CurveSegment;

    let Some(mut gpu) = gpu() else {
        return;
    };
    fn curve<E: Executor>(engine: &mut Engine<E>, program: ProgramId, x: usize) -> Instance {
        let mut points = points(4);
        points[0] = ControlPoint::at(glam::Vec3::new(x as f32, 0.0, 0.0));
        let mut instance = engine.instantiate(program);
        engine
            .set_param(&mut instance, "points", &points)
            .expect("a parameter");
        instance
    }
    fn program<E: Executor>(engine: &mut Engine<E>) -> ProgramId {
        let mut b = ProgramBuilder::new("curve");
        let points = b.param("points", &points(4));
        let knots = b.constant(&clamped_uniform_knots(4));
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        b.output("segments", segments);
        engine.add_program(b.finish())
    }

    // Curves which stay next to ones which go, which leaves holes between
    // what only the GPU has.
    const COUNT: usize = 1400;
    let id = program(&mut gpu);
    let (mut kept, mut gone) = (Vec::new(), Vec::new());
    for x in 0..COUNT {
        for (curves, x) in [(&mut kept, x), (&mut gone, COUNT + x)] {
            let mut instance = curve(&mut gpu, id, x);
            gpu.evaluate([&mut instance]);
            curves.push(instance);
        }
    }
    drop(gone);
    for _ in 0..3 {
        gpu.evaluate(&mut kept);
        gpu.end_frame(0);
    }

    // The parameters of new ones go into the holes, all in one upload.
    let mut new: Vec<_> = (0..COUNT)
        .map(|x| curve(&mut gpu, id, 2 * COUNT + x))
        .collect();
    gpu.evaluate(&mut new);

    let mut cpu = Engine::default();
    let id = program(&mut cpu);
    for (x, instance) in kept.iter().chain(&new).enumerate().step_by(7) {
        let x = if x < COUNT { x } else { COUNT + x };
        let mut reference = curve(&mut cpu, id, x);
        cpu.evaluate([&mut reference]);
        let [gpu, cpu] = [
            gpu.fetch::<CurveSegment>(instance, "segments"),
            cpu.fetch::<CurveSegment>(&reference, "segments"),
        ]
        .map(|segments| bytemuck::cast_slice::<_, f32>(segments.unwrap()).to_vec());
        for (gpu, cpu) in gpu.iter().zip(&cpu) {
            assert!((gpu - cpu).abs() <= 1e-3 * cpu.abs().max(1.0), "curve {x}");
        }
    }
}

/// A device which takes much less at once than a page of the store can have.
fn small_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    device(|limits| {
        limits.max_storage_buffer_binding_size = 2 << 20;
        limits.max_buffer_size = 4 << 20;
    })
}

#[test]
fn values_larger_than_a_binding_or_a_buffer_are_made_on_the_cpu() {
    let (Some((device, queue)), mut cpu) = (small_device(), Engine::default()) else {
        return;
    };
    let mut executor = GpuExecutor::new(device.clone(), queue.clone());
    executor.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
    let mut gpu = Engine::new(executor);
    let programs = (program(&mut gpu, 6), program(&mut cpu, 6));
    let mebibyte = (1 << 20) / size_of::<EvaluatedFrame>() as u32;
    for (samples, on_device, page, whole) in [
        (mebibyte, 1, true, true),
        // Not to be bound as a whole, but there to be drawn in parts.
        (3 * mebibyte, 0, true, false),
        (5 * mebibyte, 0, false, false),
        // Again next to those.
        (mebibyte / 2, 1, true, true),
    ] {
        let (mut a, mut b) = (gpu.instantiate(programs.0), cpu.instantiate(programs.1));
        gpu.set_param(&mut a, "samples", &[samples]).unwrap();
        cpu.set_param(&mut b, "samples", &[samples]).unwrap();
        let before = gpu.executor().stats().cpu;
        gpu.evaluate([&mut a]);
        cpu.evaluate([&mut b]);
        let on_cpu = gpu.executor().stats().cpu - before;
        assert_eq!(on_cpu, 1 - on_device, "{samples} samples");

        let key = gpu.output_key(&a, "frames").unwrap();
        let (store, executor) = gpu.parts_mut();
        executor.sync(store);
        let index = store.get(key).unwrap().page;
        assert_eq!(executor.page(index).is_some(), page, "{samples} samples");
        assert_eq!(executor.whole_page(index).is_some(), whole);

        let a = gpu.fetch::<EvaluatedFrame>(&a, "frames").unwrap();
        let b = cpu.read::<EvaluatedFrame>(&b, "frames").unwrap();
        assert_eq!(b.len(), samples as usize);
        assert_close(bytemuck::cast_slice(a), bytemuck::cast_slice(b));
    }
}

/// What the device has at `location` in `page`.
fn words_of(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    page: &wgpu::Buffer,
    location: oneiroi_core::store::Location,
) -> Vec<u32> {
    let size = u64::from(location.len) * 4;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(page, u64::from(location.offset) * 4, &staging, 0, size);
    queue.submit([encoder.finish()]);
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::pod_collect_to_vec(&staging.get_mapped_range(..).unwrap())
}

/// More than a single buffer holds goes up and comes down in several.
#[test]
fn many_values_are_moved_through_several_buffers() {
    let (Some((device, queue)), mut cpu) = (small_device(), Engine::default()) else {
        return;
    };
    let mut executor = GpuExecutor::new(device.clone(), queue.clone());
    executor.set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
    let mut gpu = Engine::new(executor);
    let programs = (program(&mut gpu, 6), program(&mut cpu, 6));
    let samples = |n: u32| (1 << 20) / size_of::<EvaluatedFrame>() as u32 - n;
    let mut on_gpu = Vec::new();
    for n in 0..6 {
        let mut instance = gpu.instantiate(programs.0);
        gpu.set_param(&mut instance, "samples", &[samples(n)])
            .unwrap();
        on_gpu.push(instance);
    }
    gpu.evaluate(&mut on_gpu);
    let keys: Vec<_> = on_gpu
        .iter()
        .map(|instance| gpu.output_key(instance, "frames").unwrap())
        .collect();

    // 40 pages of a MiB each, which only the CPU has so far.
    let page = |n: u32| -> Vec<u32> { (0..1 << 18).map(|word| word ^ (n << 20)).collect() };
    let inserted: Vec<_> = (0..40)
        .map(|n| oneiroi_core::key::ContentKey::derive("page", n, &[]))
        .collect();
    let (store, executor) = gpu.parts_mut();
    for (n, key) in inserted.iter().enumerate() {
        store.insert(*key, &page(n as u32));
    }
    executor.download(store, &keys);
    executor.sync(store);
    for (n, key) in keys.iter().enumerate() {
        let mut instance = cpu.instantiate(programs.1);
        cpu.set_param(&mut instance, "samples", &[samples(n as u32)])
            .unwrap();
        cpu.evaluate([&mut instance]);
        let expected = cpu.read::<EvaluatedFrame>(&instance, "frames").unwrap();
        let frames = store.read::<EvaluatedFrame>(*key).expect("it came down");
        assert_close(bytemuck::cast_slice(frames), bytemuck::cast_slice(expected));
    }
    for (n, key) in inserted.iter().enumerate() {
        let location = store.get(*key).unwrap();
        let mirrored = executor.page(location.page).unwrap();
        let words = words_of(&device, &queue, mirrored, location);
        assert!(words == page(n as u32), "page {n}");
    }
}
