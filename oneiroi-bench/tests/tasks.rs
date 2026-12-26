//! Every scenario computes exactly the same when kernels split their work
//! up over threads as when every kernel runs on the calling thread.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use oneiroi_bench::{measure::prepare, scenario::SCENARIOS};
use oneiroi_core::{
    engine::{CpuExecutor, Engine, Instance},
    tasks::{Inline, TaskPool},
};

/// A thread for every task, so that the tasks really run at the same
/// time, and a count of how often the work was split.
#[derive(Default)]
struct Spawning {
    splits: AtomicUsize,
}

impl TaskPool for Spawning {
    fn threads(&self) -> usize {
        8
    }

    fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync)) {
        if tasks > 1 {
            self.splits.fetch_add(1, Ordering::Relaxed);
        }
        thread::scope(|scope| {
            for index in 0..tasks {
                scope.spawn(move || task(index));
            }
        });
    }
}

/// The words of every output of every instance, in order.
fn outputs(engine: &Engine, instances: &[Instance]) -> Vec<(String, Option<Vec<u32>>)> {
    let mut all = Vec::new();
    for (index, instance) in instances.iter().enumerate() {
        let program = engine.programs().get(instance.program());
        for output in &program.outputs {
            let words = engine
                .output_key(instance, &output.name)
                .and_then(|key| engine.store().get(key))
                .map(|location| engine.store().words(location).to_vec());
            all.push((format!("{index}.{}", output.name), words));
        }
    }
    all
}

fn evaluate(
    tasks: Arc<dyn TaskPool>,
    scenario: usize,
    edits: u32,
) -> Vec<(String, Option<Vec<u32>>)> {
    let scenario = &SCENARIOS[scenario];
    let size = *scenario.quick.last().expect("every scenario has a size");
    let mut engine = Engine::new(CpuExecutor::with_tasks(tasks));
    let mut instances = prepare(&mut engine, scenario, size);
    engine.evaluate(instances.iter_mut());
    for n in 1..=edits {
        for (index, params) in scenario.work.edit(size, n) {
            for (name, words) in params {
                engine
                    .set_param_words(&mut instances[index], name, &words)
                    .expect("the scenario sets its own parameters");
            }
        }
        engine.evaluate(instances.iter_mut());
    }
    outputs(&engine, &instances)
}

#[test]
fn splitting_changes_nothing() {
    let spawning = Arc::new(Spawning::default());
    for scenario in 0..SCENARIOS.len() {
        let inline = evaluate(Arc::new(Inline), scenario, 1);
        let split = evaluate(spawning.clone(), scenario, 1);
        assert!(
            inline.iter().any(|(_, words)| words.is_some()),
            "{} has outputs",
            SCENARIOS[scenario].name
        );
        assert_eq!(inline, split, "{}", SCENARIOS[scenario].name);
    }
    // Otherwise this compared two runs on the calling thread.
    assert!(spawning.splits.load(Ordering::Relaxed) > 0);
}
