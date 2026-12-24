//! PROBE: a hash of every output of the town and the example libraries.
use oneiroi_bench::{
    machine::gpu_device,
    scenario::{SCENARIOS, Size},
};
use oneiroi_core::{engine::Engine, node::NodeRegistry};
use oneiroi_wgpu::{GpuExecutor, Placing};
use std::hash::{DefaultHasher, Hash, Hasher};
fn main() {
    let (device, queue, _) = gpu_device().unwrap();
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    for placing in [Placing::Cheapest, Placing::Device] {
        for name in ["town", "libraries"] {
            let mut executor = GpuExecutor::new(device.clone(), queue.clone());
            executor.set_placing(placing);
            let mut engine = Engine::new(executor);
            let mut instances = Vec::new();
            if name == "town" {
                let town = SCENARIOS.iter().find(|s| s.name == "town").unwrap();
                let scene = town
                    .work
                    .scene(&registry, engine.programs_mut(), Size::new(40, 4));
                let ids: Vec<_> = scene
                    .graphs
                    .into_iter()
                    .map(|g| engine.add_program(g))
                    .collect();
                for (graph, params) in &scene.instances {
                    let mut i = engine.instantiate(ids[*graph]);
                    for (n, w) in params {
                        engine.set_param_words(&mut i, n, w).unwrap();
                    }
                    instances.push(i);
                }
            } else {
                for l in [
                    oneiroi_graph::examples::palace(),
                    oneiroi_graph::examples::meadow(),
                ] {
                    let mut ids: Vec<_> = l
                        .lower_into(&registry, engine.programs_mut())
                        .unwrap()
                        .into_iter()
                        .collect();
                    ids.sort_by(|a, b| a.0.cmp(&b.0));
                    for (_, id) in ids {
                        instances.push(engine.instantiate(id));
                    }
                }
            }
            engine.evaluate(instances.iter_mut());
            let mut hash = DefaultHasher::new();
            let (mut count, mut words) = (0, 0);
            for i in &instances {
                let names: Vec<String> = engine
                    .programs_mut()
                    .get(i.program())
                    .outputs
                    .iter()
                    .map(|o| o.name.to_string())
                    .collect();
                for n in names {
                    let w = {
                        let k = engine.output_key(i, &n).unwrap();
                        engine.fetch_key::<u32>(k).unwrap()
                    }
                    .to_vec();
                    count += 1;
                    words += w.len();
                    w.hash(&mut hash);
                }
            }
            println!(
                "{placing:?} {name}: {count} outputs, {words} words, {:016x}",
                hash.finish()
            );
        }
    }
}
