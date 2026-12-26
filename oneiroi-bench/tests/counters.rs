//! What the GPU executor does for one edit of every scenario: which nodes
//! run where, how many passes, submits and downloads. These numbers do not
//! depend on how fast the machine is, so they are kept as a snapshot. A
//! change shows up here before it shows up in any timing.
//!
//! Once as it runs by default, where small work runs on the CPU, and once
//! with everything a kernel takes on the device, which is what the kernels
//! do at sizes where the device takes over.
//!
//! This needs a graphics adapter which can run kernels. A software one is
//! enough. Without any it passes without having checked anything, unless
//! `ONEIROI_REQUIRE_GPU=1`, as on CI.

use std::time::Duration;

use oneiroi_bench::{
    machine::gpu_device,
    measure::{Counters, Settings, measure_gpu},
    scenario::{SCENARIOS, Size},
};
use oneiroi_wgpu::ProcessorChoice;
use serde::Serialize;

/// A single edit after one to warm up.
const ONCE: Settings = Settings {
    warmup: 1,
    min_runs: 1,
    max_runs: 1,
    min_time: Duration::ZERO,
    max_time: Duration::ZERO,
    profiled: 0,
};

#[derive(Serialize)]
struct Edit {
    scenario: &'static str,
    counters: Counters,
}

fn edits(processor_choice: ProcessorChoice) -> Option<Vec<Edit>> {
    let Some((device, queue, _)) = gpu_device() else {
        let what = "no GPU which can run kernels, nothing was checked";
        if std::env::var_os("ONEIROI_REQUIRE_GPU").is_some_and(|value| value != "0") {
            panic!("{what}, but ONEIROI_REQUIRE_GPU is set");
        }
        eprintln!("{what}");
        return None;
    };
    let size = Size::new(4, 32);
    let edits = SCENARIOS
        .iter()
        .map(|scenario| Edit {
            scenario: scenario.name,
            counters: measure_gpu(&device, &queue, scenario, size, ONCE, processor_choice)
                .counters
                .expect("the GPU executor counts"),
        })
        .collect();
    Some(edits)
}

#[test]
fn every_edit_does_what_it_did() {
    if let Some(edits) = edits(ProcessorChoice::Cheapest) {
        insta::assert_yaml_snapshot!(edits);
    }
}

#[test]
fn every_edit_on_the_device_does_what_it_did() {
    if let Some(edits) = edits(ProcessorChoice::Device) {
        insta::assert_yaml_snapshot!(edits);
    }
}
