//! Compares how much work the kernels of nodes say they do with how long the
//! CPU takes for it, as the cost model places nodes by that.
//!
//! Every example of every kernel runs on one thread. The slowest of a node
//! counts: in the small ones a call takes longer than its elements. What is
//! more than [`OFF`] times off is listed with a mark, its
//! [`ElementCost`](oneiroi_core::cost::ElementCost) should be another one.

use std::time::{Duration, Instant};

use oneiroi_core::{
    cost::Prices,
    engine::{CpuExecutor, Executor, Metrics, Work},
    node::{GpuKernel, Inputs, NodeDef, NodeRegistry},
    store::{ContentKey, Store},
};

/// How many times off an estimate may be. The model still picks well with all
/// of them three times off, and the classes are up to six times apart.
const OFF: f64 = 4.0;

/// What a call with an example took, and what it should have, in nanoseconds.
struct Timed {
    elements: usize,
    took: f64,
    said: f64,
}

fn time(node: &'static NodeDef, kernel: &GpuKernel, example: &[Vec<u32>]) -> Timed {
    let mut store = Store::new();
    let mut executor = CpuExecutor::default();
    executor.set_metrics(Metrics::Off);
    let inputs: Box<[ContentKey]> = (0..node.all_inputs())
        .map(|input| {
            let key = ContentKey::derive("input", input as u32, &[]);
            store.insert(key, example.get(input).map_or(&[], Vec::as_slice));
            key
        })
        .collect();
    let mut elements = 0;
    let mut times = Vec::new();
    let started = Instant::now();
    while times.len() < 20 || started.elapsed() < Duration::from_millis(5) {
        // Every run makes values of its own, as after an edit.
        let run = ContentKey::derive("run", times.len() as u32, &[]);
        let work = Work {
            node,
            inputs: inputs.clone(),
            outputs: (0..node.all_outputs())
                .map(|output| ContentKey::derive("output", output as u32, &[run]))
                .collect(),
        };
        let start = Instant::now();
        executor.execute(&mut store, std::slice::from_ref(&work));
        times.push(start.elapsed().as_nanos() as f64);
        elements = node
            .outputs
            .iter()
            .zip(&work.outputs)
            .filter_map(|(port, key)| Some(store.get(*key)?.len / port.ty.words))
            .max()
            .unwrap_or(0) as usize;
    }
    times.sort_by(f64::total_cmp);
    let locations: Vec<_> = inputs.iter().filter_map(|key| store.get(*key)).collect();
    let work = (kernel.work)(&Inputs::new(&store, node, &locations), elements);
    Timed {
        elements,
        took: times[times.len() / 2],
        said: work.nanos as f64 + f64::from(Prices::DESKTOP.call_on_cpu),
    }
}

fn main() {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    let mut nodes: Vec<(&str, Timed)> = registry
        .iter()
        .filter_map(|node| {
            let kernel = node.gpu.first()?;
            let largest = kernel
                .examples
                .iter()
                .map(|example| time(node, kernel, &example()))
                .max_by(|a, b| a.took.total_cmp(&b.took))?;
            Some((node.id, largest))
        })
        .collect();
    nodes.sort_by(|(_, a), (_, b)| (b.took / b.said).total_cmp(&(a.took / a.said)));
    println!(
        "{:<70} {:>8} {:>10} {:>10}",
        "node", "elements", "took ns", "said ns"
    );
    let mut off = 0;
    for (id, timed) in &nodes {
        let ratio = timed.took / timed.said;
        let mark = match (1.0 / OFF..=OFF).contains(&ratio) {
            true => "",
            false => "  <- off",
        };
        off += usize::from(!mark.is_empty());
        println!(
            "{id:<70} {:>8} {:>10.0} {:>10.0}{mark}",
            timed.elements, timed.took, timed.said
        );
    }
    println!("{off} of {} are more than {OFF} times off", nodes.len());
}
