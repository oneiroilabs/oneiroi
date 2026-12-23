//! The compute pipelines of the kernels, and compiling them on another
//! thread.

use std::collections::{HashMap, HashSet};

use oneiroi_core::{
    node::{DeviceCaps, GpuKernel, Inputs, NodeDef},
    shader::{self, ShaderError},
};

use crate::background::{Background, PipelineCache};

use super::GpuExecutor;

/// The pipelines of the kernel `node` has for a device with `caps`, `None`
/// if it has none, or why the device refused them.
fn build_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    caps: DeviceCaps,
    cache: Option<&PipelineCache>,
    node: &'static NodeDef,
) -> Result<Option<Pipeline>, ShaderError> {
    let Some(kernel) = node.gpu_kernel(caps) else {
        return Ok(None);
    };
    let shader = shader::compute(node, kernel)?;
    let stages = kernel
        .stages
        .iter()
        .enumerate()
        .map(|(index, stage)| stage.words.is_none().then(|| shader::stage_entry(index)));
    let outputs = kernel
        .outputs
        .iter()
        .enumerate()
        .map(|(index, output)| output.words.is_none().then(|| format!("main_{index}")));
    let pipelines = stages
        .chain(outputs)
        .map(|entry| {
            entry
                .map(|entry| {
                    GpuExecutor::compute_pipeline(
                        device,
                        layout,
                        cache,
                        node.id,
                        &shader.wgsl,
                        &entry,
                    )
                })
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|message| ShaderError::Invalid {
            node: node.id,
            message,
        })?;
    Ok(Some(Pipeline {
        kernel,
        pipelines,
        call_words: shader.call_words,
    }))
}

pub(super) struct Pipeline {
    pub(super) kernel: &'static GpuKernel,
    /// One per pass: every stage, then every output, offsets included.
    /// `None` for what the CPU makes.
    pub(super) pipelines: Vec<Option<wgpu::ComputePipeline>>,
    pub(super) call_words: usize,
}

/// What one pass of a kernel makes.
#[derive(Clone, Copy)]
pub(super) struct Pass {
    /// The words of one element.
    pub(super) words: usize,
    pub(super) len: fn(&Inputs<'_>) -> usize,
    /// Made on the CPU instead.
    pub(super) words_of: Option<fn(&Inputs<'_>) -> Vec<u32>>,
    /// A stage, which every pass reads, or else an output.
    pub(super) stage: bool,
}

/// The passes of `kernel` of `node` in the order they run.
pub(super) fn passes(node: &NodeDef, kernel: &GpuKernel) -> Vec<Pass> {
    let stages = kernel.stages.iter().map(|stage| Pass {
        words: stage.ty.words as usize,
        len: stage.len,
        words_of: stage.words,
        stage: true,
    });
    let words = node
        .outputs
        .iter()
        .map(|port| port.ty.words as usize)
        .chain(node.hidden_outputs().map(|_| 1))
        .chain(node.total_outputs().map(|_| 1));
    let outputs = kernel
        .outputs
        .iter()
        .zip(words)
        .map(|(output, words)| Pass {
            words,
            len: output.len,
            words_of: output.words,
            stage: false,
        });
    stages.chain(outputs).collect()
}

impl GpuExecutor {
    /// A pipeline of one entry of `wgsl`, or the error the device gave.
    /// A shader can be fine for naga and still be refused by the compiler
    /// of the backend, which only shows here.
    pub(super) fn compute_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        cache: Option<&PipelineCache>,
        label: &str,
        wgsl: &str,
        entry: &str,
    ) -> Result<wgpu::ComputePipeline, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: cache.map(|cache| cache.get((wgsl, entry))),
        });
        match pollster::block_on(scope.pop()) {
            Some(error) => Err(error.to_string()),
            None => Ok(pipeline),
        }
    }

    pub(super) fn pipeline(&mut self, node: &'static NodeDef) -> Option<&Pipeline> {
        self.receive_pipelines();
        if !self.pipelines.contains_key(node.id) {
            // The CPU runs it until the other thread has it ready, which
            // compiles it next.
            if let Some(background) = &self.background
                && background.is_pending(&node.id)
            {
                background.hurry(&node.id);
                return None;
            }
            let bindless = self.bindless.as_ref()?;
            let built = build_pipeline(
                &self.device,
                &bindless.pipeline_layout,
                self.caps,
                self.cache.as_ref(),
                node,
            );
            self.keep_pipeline(node.id, built);
        }
        self.pipelines[node.id].as_ref()
    }

    fn keep_pipeline(&mut self, id: &'static str, built: Result<Option<Pipeline>, ShaderError>) {
        let pipeline = built.unwrap_or_else(|error| {
            // The node runs on the CPU instead.
            eprintln!("oneiroi: {error}");
            self.errors.push(error);
            None
        });
        self.pipelines.insert(id, pipeline);
    }

    fn receive_pipelines(&mut self) {
        let Some(mut background) = self.background.take() else {
            return;
        };
        background.receive(|id, built| self.keep_pipeline(id, built));
        if !background.is_done() {
            self.background = Some(background);
        }
    }

    /// Uses `cache` for every pipeline made from now on. See
    /// [`GpuExecutor::compile_in_background`] for when it is saved.
    pub fn use_pipeline_cache(&mut self, cache: PipelineCache) {
        self.cache = Some(cache);
    }

    /// Starts compiling the kernel of every one of `nodes` that has one for
    /// this device on another thread, `registry.iter()` for all there are.
    /// Call it once there is a device, before any graph is loaded: a node
    /// whose pipeline is not ready yet runs on the CPU meanwhile, instead
    /// of the frame waiting for the driver. The pipeline cache, if there
    /// is one, is saved once all of them are done.
    pub fn compile_in_background(&mut self, nodes: impl IntoIterator<Item = &'static NodeDef>) {
        let Some(layout) = self
            .bindless
            .as_ref()
            .map(|bindless| bindless.pipeline_layout.clone())
        else {
            return;
        };
        self.receive_pipelines();
        let caps = self.caps;
        let mut ids = HashSet::new();
        let nodes: Vec<&'static NodeDef> = nodes
            .into_iter()
            .filter(|node| node.gpu_kernel(caps).is_some() && !self.pipelines.contains_key(node.id))
            .filter(|node| ids.insert(node.id))
            .filter(|node| {
                !self
                    .background
                    .as_ref()
                    .is_some_and(|background| background.is_pending(&node.id))
            })
            .collect();
        if nodes.is_empty() {
            return;
        }
        let by_id: HashMap<&'static str, &'static NodeDef> =
            nodes.iter().map(|node| (node.id, *node)).collect();
        let (device, cache) = (self.device.clone(), self.cache.clone());
        let saved = self.cache.clone();
        let started = Background::spawn(
            "oneiroi kernels",
            nodes.iter().map(|node| node.id).collect(),
            move |id| build_pipeline(&device, &layout, caps, cache.as_ref(), by_id[id]),
            // Until a kernel is ready the CPU runs its node: the same result.
            || {},
            move || {
                if let Some(cache) = saved {
                    cache.save_or_warn();
                }
            },
        );
        // What an earlier call still compiles is waited for first, so
        // nothing of it gets lost.
        if let Some(mut earlier) = self.background.take() {
            earlier.wait(|id, built| self.keep_pipeline(id, built));
        }
        self.background = Some(started);
    }

    /// Whether pipelines are still being compiled on another thread.
    pub fn compiling(&self) -> bool {
        self.background
            .as_ref()
            .is_some_and(|background| !background.is_done())
    }

    /// Waits until every pipeline being compiled on another thread is ready.
    pub fn wait_for_pipelines(&mut self) {
        if let Some(mut background) = self.background.take() {
            background.wait(|id, built| self.keep_pipeline(id, built));
        }
    }
}
