//! An executor for a device which only turns up later.

use std::sync::Arc;

use oneiroi_core::{
    engine::{CpuExecutor, Executor, GatherRange, Metrics, Work},
    store::{ContentKey, Store},
    tasks::TaskPool,
};

use super::GpuExecutor;

/// An [`Executor`] for when the graphics device only turns up later, as it
/// does inside a user interface which owns it.
///
/// Until a device is [attached](DeferredExecutor::attach) everything runs
/// on the CPU. Nothing is lost by that: what the CPU computed is uploaded
/// once the device is there.
#[derive(Default)]
pub struct DeferredExecutor {
    gpu: Option<GpuExecutor>,
    cpu: CpuExecutor,
    metrics: Metrics,
}

impl DeferredExecutor {
    pub fn attach(&mut self, device: wgpu::Device, queue: wgpu::Queue) {
        let mut gpu = GpuExecutor::new(device, queue);
        gpu.set_tasks(self.cpu.tasks().clone());
        gpu.set_metrics(self.metrics);
        self.gpu = Some(gpu);
    }

    /// What is measured, see [`GpuExecutor::set_metrics`]: also by the
    /// executor of a device attached later.
    pub fn set_metrics(&mut self, metrics: Metrics) {
        if let Some(gpu) = &mut self.gpu {
            gpu.set_metrics(metrics);
        }
        self.cpu.set_metrics(metrics);
        self.metrics = metrics;
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// Where the CPU kernels split their work up, see [`CpuExecutor::set_tasks`].
    pub fn set_tasks(&mut self, tasks: Arc<dyn TaskPool>) {
        if let Some(gpu) = &mut self.gpu {
            gpu.set_tasks(tasks.clone());
        }
        self.cpu.set_tasks(tasks);
    }

    pub fn gpu(&self) -> Option<&GpuExecutor> {
        self.gpu.as_ref()
    }

    pub fn gpu_mut(&mut self) -> Option<&mut GpuExecutor> {
        self.gpu.as_mut()
    }

    /// See [`GpuExecutor::take_phases`] and [`CpuExecutor::take_phases`].
    pub fn take_phases(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        match &mut self.gpu {
            Some(gpu) => gpu.take_phases(),
            None => self.cpu.take_phases(),
        }
    }
}

impl Executor for DeferredExecutor {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        match &mut self.gpu {
            Some(gpu) => gpu.execute(store, work),
            None => self.cpu.execute(store, work),
        }
    }

    fn download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        if let Some(gpu) = &mut self.gpu {
            gpu.download(store, keys);
        }
    }

    fn submit(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            gpu.submit();
        }
    }

    fn gather_ranges(&mut self, store: &mut Store, ranges: &[GatherRange], output: ContentKey) {
        match &mut self.gpu {
            Some(gpu) => gpu.gather_ranges(store, ranges, output),
            None => self.cpu.gather_ranges(store, ranges, output),
        }
    }
}
