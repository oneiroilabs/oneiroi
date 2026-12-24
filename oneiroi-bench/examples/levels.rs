//! PROBE: counters per scenario, and what loading the example libraries takes.
use oneiroi_bench::{
    machine::gpu_device,
    measure::*,
    scenario::{SCENARIOS, Size},
};
use oneiroi_core::engine::Engine;
use oneiroi_wgpu::{GpuExecutor, Placing};
use std::time::Duration;
fn main() {
    let (device, queue, _) = gpu_device().unwrap();
    let once = Settings {
        warmup: 1,
        min_runs: 1,
        max_runs: 1,
        min_time: Duration::ZERO,
        max_time: Duration::ZERO,
        profiled: 0,
    };
    for placing in [Placing::Cheapest, Placing::Device] {
        for s in SCENARIOS {
            if std::env::var("ONLY").is_ok_and(|o| o != s.name) {
                continue;
            }
            let sizes: Vec<Size> = match s.name {
                "town" => vec![Size::new(4, 4), Size::new(64, 4), Size::new(256, 4)],
                n if n.starts_with("scene") => vec![Size::new(256, 16), Size::new(4096, 16)],
                "palace" => vec![Size::new(5, 1), Size::new(80, 1)],
                "fence" => vec![Size::new(1000, 1)],
                "chain" | "join" | "for each" => vec![Size::new(64, 6)],
                _ => continue,
            };
            for size in sizes {
                let c = measure_gpu(&device, &queue, s, size, once, placing)
                    .counters
                    .unwrap();
                println!(
                    "{placing:?}|{}|{}|gpu {} cpu {}|dispatches {}|passes {}|down {} submits {}",
                    s.name,
                    size.label(),
                    c.gpu_nodes,
                    c.cpu_nodes,
                    c.dispatches,
                    c.passes,
                    c.downloads,
                    c.submits
                );
            }
        }
        // Loading: every graph of the examples, once, together and apart.
        let mut registry = oneiroi_core::node::NodeRegistry::new();
        oneiroi_nodes::register(&mut registry);
        for pick in [
            &["fence"][..],
            &["palace"],
            &["meadow"],
            &["fence", "palace", "meadow"],
        ] {
            let mut executor = GpuExecutor::new(device.clone(), queue.clone());
            executor.set_placing(placing);
            let mut engine = Engine::new(executor);
            let mut instances = Vec::new();
            for name in pick {
                let library = match *name {
                    "palace" => oneiroi_graph::examples::palace(),
                    "meadow" => oneiroi_graph::examples::meadow(),
                    _ => {
                        let mut l = oneiroi_graph::Library::new();
                        l.insert(oneiroi_graph::examples::fence());
                        l
                    }
                };
                let programs = library
                    .lower_into(&registry, engine.programs_mut())
                    .unwrap();
                let mut ids: Vec<_> = programs.into_iter().collect();
                ids.sort_by(|a, b| a.0.cmp(&b.0));
                for (_, id) in ids {
                    instances.push(engine.instantiate(id));
                }
            }
            let nodes = engine.evaluate(instances.iter_mut());
            let s = engine.executor().stats();
            let levels = engine.executor().levels();
            println!(
                "{placing:?}|load {pick:?}|nodes {nodes}|gpu {} cpu {}|dispatches {}|passes {}|levels {} batches {}|down {}",
                s.gpu,
                s.cpu,
                s.dispatches,
                s.passes,
                levels.len(),
                levels.last().map_or(0, |l| l.batch + 1),
                s.downloads
            );
        }
    }
}
