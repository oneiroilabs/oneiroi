//! The compute pipelines of the kernels, and compiling them on another thread.

use std::collections::{HashMap, HashSet};

use godot::{
    classes::{RdShaderSpirv, RenderingDevice, rendering_device::ShaderStage},
    obj::InstanceId,
    prelude::*,
};
use oneiroi::{
    background::Background,
    compute::{GATHER_CALL_WORDS, Memory, compute, stage_entry},
    node::{DeviceCaps, GpuKernel, NodeDef},
    wgsl::ShaderError,
};

use super::GodotExecutor;

/// A shader with one entry point and its pipeline: a shader of Godot has only one
/// for each stage.
#[derive(Clone, Copy)]
pub(crate) struct Pass {
    pub shader: Rid,
    pub pipeline: Rid,
}

pub(super) struct Pipeline {
    /// `None` for what puts values together.
    pub kernel: Option<&'static GpuKernel>,
    /// One per pass, see [`Runs::Kernel`](oneiroi::device::Runs::Kernel). `None`
    /// for what the CPU makes.
    pub passes: Vec<Option<Pass>>,
    pub call_words: usize,
}

/// `None` for a node without a kernel.
pub(super) type Built = Result<Option<Pipeline>, ShaderError>;

/// The SPIR-V of the entry point `entry`, which Godot wants to be called `main`.
fn spirv(module: &naga::Module, entry: &str) -> Result<Vec<u8>, String> {
    let mut module = module.clone();
    module.entry_points.retain(|point| point.name == entry);
    let point = module.entry_points.first_mut();
    point.ok_or("the entry point is missing")?.name = "main".into();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        Memory::Arena.capabilities(),
    )
    .validate(&module)
    .map_err(|error| error.to_string())?;
    let words = naga::back::spv::write_vec(&module, &info, &Default::default(), None)
        .map_err(|error| error.to_string())?;
    Ok(bytemuck::cast_slice(&words).to_vec())
}

fn pass(
    rd: &mut Gd<RenderingDevice>,
    name: &str,
    module: &naga::Module,
    entry: &str,
) -> Result<Pass, String> {
    let mut code = RdShaderSpirv::new_gd();
    let bytes = PackedByteArray::from(spirv(module, entry)?);
    code.set_stage_bytecode(ShaderStage::COMPUTE, &bytes);
    let shader = rd.shader_create_from_spirv_ex(&code).name(name).done();
    if shader.is_invalid() {
        return Err("Godot refused the shader".into());
    }
    let pipeline = rd.compute_pipeline_create(shader);
    if pipeline.is_invalid() {
        rd.free_rid(shader);
        return Err("the driver refused the pipeline".into());
    }
    Ok(Pass { shader, pipeline })
}

/// A pass for each of `entries` of `wgsl`, or why there is none.
fn passes(
    rd: &mut Gd<RenderingDevice>,
    name: &'static str,
    wgsl: &str,
    entries: impl Iterator<Item = Option<String>>,
) -> Result<Vec<Option<Pass>>, ShaderError> {
    let invalid = |message| ShaderError::Invalid {
        node: name,
        message,
    };
    let module =
        naga::front::wgsl::parse_str(wgsl).map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    let mut passes = Vec::new();
    for entry in entries {
        let made = entry
            .map(|entry| pass(rd, name, &module, &entry))
            .transpose();
        match made {
            Ok(pass) => passes.push(pass),
            Err(message) => {
                for pass in passes.into_iter().flatten() {
                    let pass: Pass = pass;
                    rd.free_rid(pass.shader);
                }
                return Err(invalid(message));
            }
        }
    }
    Ok(passes)
}

/// [`entries`] of `wgsl` which declares more than they use. Godot wants something for
/// everything which is declared.
pub(crate) fn entries_alone<const N: usize>(
    rd: &mut Gd<RenderingDevice>,
    name: &'static str,
    wgsl: &str,
    names: [&str; N],
) -> Result<[Pass; N], ShaderError> {
    let invalid = |message| ShaderError::Invalid {
        node: name,
        message,
    };
    let module =
        naga::front::wgsl::parse_str(wgsl).map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    let mut passes = Vec::new();
    for entry in names {
        let mut module = module.clone();
        module.entry_points.retain(|point| point.name == entry);
        naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
        match pass(rd, name, &module, entry) {
            Ok(pass) => passes.push(pass),
            Err(message) => {
                for pass in passes {
                    let pass: Pass = pass;
                    rd.free_rid(pass.shader);
                }
                return Err(invalid(message));
            }
        }
    }
    Ok(passes.try_into().ok().expect("one for each"))
}

/// A pass for each of `names`, the entry points of `wgsl`.
pub(crate) fn entries<const N: usize>(
    rd: &mut Gd<RenderingDevice>,
    name: &'static str,
    wgsl: &str,
    names: [&str; N],
) -> Result<[Pass; N], ShaderError> {
    let passes = passes(
        rd,
        name,
        wgsl,
        names.iter().map(|name| Some((*name).into())),
    )?;
    let passes: Vec<Pass> = passes.into_iter().flatten().collect();
    Ok(passes.try_into().ok().expect("one for each"))
}

fn build(rd: &mut Gd<RenderingDevice>, node: &'static NodeDef) -> Built {
    let Some(kernel) = node.gpu_kernel(DeviceCaps::NONE) else {
        return Ok(None);
    };
    let shader = compute(node, kernel, Memory::Arena)?;
    let stages = kernel.stages.iter().enumerate();
    let stages = stages.map(|(at, stage)| stage.words.is_none().then(|| stage_entry(at)));
    let outputs = kernel.outputs.iter().enumerate();
    let outputs = outputs.map(|(at, made)| made.words.is_none().then(|| format!("main_{at}")));
    Ok(Some(Pipeline {
        kernel: Some(kernel),
        passes: passes(rd, node.id, &shader.wgsl, stages.chain(outputs))?,
        call_words: shader.call_words,
    }))
}

pub(super) fn gather(rd: &mut Gd<RenderingDevice>) -> Result<Pipeline, ShaderError> {
    let wgsl = oneiroi::compute::gather(Memory::Arena);
    let entries = std::iter::once(Some("main".into()));
    Ok(Pipeline {
        kernel: None,
        passes: passes(rd, "Oneiroi Gather", &wgsl, entries)?,
        call_words: GATHER_CALL_WORDS,
    })
}

impl GodotExecutor {
    pub(super) fn pipeline(&mut self, node: &'static NodeDef) -> Option<&Pipeline> {
        self.gather.as_ref()?;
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
            let built = build(&mut self.rd, node);
            self.keep_pipeline(node.id, built);
        }
        self.pipelines[node.id].as_ref()
    }

    fn keep_pipeline(&mut self, id: &'static str, built: Built) {
        let pipeline = built.unwrap_or_else(|error| {
            // The node runs on the CPU instead.
            godot_error!("oneiroi: {error}");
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

    /// Starts compiling the kernels of `nodes` on another thread,
    /// `registry.iter()` for all there are. Call it before any graph is loaded: a
    /// node whose pipeline is not ready yet runs on the CPU meanwhile, instead of
    /// the frame waiting for the driver.
    pub fn compile_in_background(&mut self, nodes: impl IntoIterator<Item = &'static NodeDef>) {
        if self.gather.is_none() {
            return;
        }
        // What an earlier call still compiles is waited for first, so nothing of it
        // gets lost.
        self.wait_for_pipelines();
        let mut ids = HashSet::new();
        let nodes: Vec<&'static NodeDef> = nodes
            .into_iter()
            .filter(|node| node.gpu_kernel(DeviceCaps::NONE).is_some())
            .filter(|node| !self.pipelines.contains_key(node.id) && ids.insert(node.id))
            .collect();
        if nodes.is_empty() {
            return;
        }
        let by_id: HashMap<_, _> = nodes.iter().map(|node| (node.id, *node)).collect();
        // An object of Godot can't go to another thread, its id can. Making
        // shaders and pipelines is allowed from any thread.
        let device: InstanceId = self.rd.instance_id();
        self.background = Some(Background::spawn(
            "oneiroi kernels",
            nodes.iter().map(|node| node.id).collect(),
            move |id| match Gd::<RenderingDevice>::try_from_instance_id(device) {
                Ok(mut rd) => build(&mut rd, by_id[id]),
                Err(_) => Ok(None),
            },
            || {},
            || {},
        ));
    }

    /// Waits until every pipeline being compiled on another thread is ready.
    pub fn wait_for_pipelines(&mut self) {
        if let Some(mut background) = self.background.take() {
            background.wait(|id, built| self.keep_pipeline(id, built));
        }
    }
}
