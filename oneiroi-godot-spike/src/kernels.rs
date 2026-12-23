//! Runs every kernel of oneiroi on a RenderingDevice of Godot and compares
//! what it makes with the kernel for the CPU.
use std::collections::HashMap;

use godot::{
    classes::{RdShaderSpirv, RdUniform, RenderingDevice, rendering_device::*},
    prelude::*,
};
use oneiroi::{
    engine::{CpuExecutor, Executor, Work},
    node::{Inputs, NodeDef},
    shader,
    store::Store,
    types::{DataType, Scalar},
};

/// `pages[p].words[i]` of the generated WGSL as `arena[p + i]`: a call then
/// has where the page starts in one buffer where it had its number.
pub fn in_one_buffer(wgsl: &str) -> String {
    let close = |text: &str| {
        let mut depth = 0;
        for (at, c) in text.char_indices() {
            match c {
                '[' => depth += 1,
                ']' if depth == 0 => return at,
                ']' => depth -= 1,
                _ => {}
            }
        }
        panic!("unbalanced")
    };
    let head = wgsl
        .replace("enable wgpu_binding_array;", "")
        .replace("struct Page {\n    words: array<u32>,\n}", "")
        .replace("var<storage, read_write> pages: binding_array<Page>;", "var<storage, read_write> arena: array<u32>;");
    let mut out = String::new();
    let mut rest = head.as_str();
    while let Some(at) = rest.find("pages[") {
        out.push_str(&rest[..at]);
        rest = &rest[at + 6..];
        let page = close(rest);
        let after = &rest[page + 1..];
        let after = after.strip_prefix(".words[").expect("a word of a page");
        let word = close(after);
        out.push_str(&format!("arena[{} + {}]", &rest[..page], &after[..word]));
        rest = &after[word + 1..];
    }
    out.push_str(rest);
    out
}

/// SPIR-V of one entry point, which Godot wants to be called `main`.
pub fn spirv(wgsl: &str, entry: &str) -> Result<Vec<u8>, String> {
    let mut module = naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl))?;
    module.entry_points.retain(|e| e.name == entry);
    module.entry_points[0].name = "main".into();
    let info = naga::valid::Validator::new(Default::default(), Default::default())
        .validate(&module)
        .map_err(|e| e.emit_to_string(wgsl))?;
    let words = naga::back::spv::write_vec(&module, &info, &Default::default(), None)
        .map_err(|e| e.to_string())?;
    Ok(bytemuck::cast_slice(&words).to_vec())
}

pub fn compute_shader(rd: &mut Gd<RenderingDevice>, wgsl: &str, entry: &str) -> Result<Rid, String> {
    let bytes = spirv(wgsl, entry)?;
    let mut code = RdShaderSpirv::new_gd();
    code.set_stage_bytecode(ShaderStage::COMPUTE, &PackedByteArray::from(bytes));
    let shader = rd.shader_create_from_spirv(&code);
    if shader.is_invalid() { return Err("Godot refused the SPIR-V".into()); }
    Ok(shader)
}

pub fn uniform(kind: UniformType, binding: i32, rid: Rid) -> Gd<RdUniform> {
    let mut uniform = RdUniform::new_gd();
    uniform.set_uniform_type(kind);
    uniform.set_binding(binding);
    uniform.add_id(rid);
    uniform
}

const ARENA_WORDS: usize = 1 << 23;

struct Pass { pipeline: Rid, sets: [Rid; 2] }

pub struct RdCheck {
    cpu: CpuExecutor,
    rd: Gd<RenderingDevice>,
    arena: Rid,
    calls: Rid,
    passes: HashMap<(&'static str, usize), Pass>,
    pub ran: HashMap<&'static str, usize>,
    pub worst: (f32, String),
    pub failed: Vec<String>,
}

impl RdCheck {
    pub fn new(mut rd: Gd<RenderingDevice>) -> Self {
        let arena = rd.storage_buffer_create((ARENA_WORDS * 4) as u32);
        let calls = rd.storage_buffer_create(4096);
        Self { cpu: Default::default(), rd, arena, calls, passes: HashMap::new(), ran: HashMap::new(), worst: (0., String::new()), failed: vec![] }
    }

    fn pass(&mut self, node: &'static NodeDef, index: usize, wgsl: &str, entry: &str) -> Result<(), String> {
        if self.passes.contains_key(&(node.id, index)) { return Ok(()); }
        let shader = compute_shader(&mut self.rd, wgsl, entry)?;
        let pipeline = self.rd.compute_pipeline_create(shader);
        if pipeline.is_invalid() { return Err("no pipeline".into()); }
        let sets = [self.arena, self.calls].map(|b| uniform(UniformType::STORAGE_BUFFER, 0, b));
        let [a, b] = sets;
        let sets = [self.rd.uniform_set_create(&array![&a], shader, 0), self.rd.uniform_set_create(&array![&b], shader, 1)];
        self.passes.insert((node.id, index), Pass { pipeline, sets });
        Ok(())
    }

    fn check(&mut self, store: &Store, item: &Work) -> Result<(), String> {
        let node = item.node;
        let Some(kernel) = node.gpu.first() else { return Ok(()) };
        let generated = shader::compute(node, kernel).map_err(|e| e.to_string())?;
        let wgsl = in_one_buffer(&generated.wgsl);
        let handles: Vec<_> = item.inputs.iter().map(|k| store.get(*k).unwrap()).collect();
        let view = Inputs::new(store, node, &handles);
        if kernel.accepts.is_some_and(|accepts| !accepts(&view)) { return Ok(()); }

        let mut words: Vec<u32> = Vec::new();
        let mut call: Vec<u32> = Vec::new();
        for h in &handles {
            call.extend([0, words.len() as u32, h.len]);
            words.extend(store.words(*h));
        }
        // Stages: made on the CPU, or by a pass before.
        let mut passes = Vec::new();
        for (i, stage) in kernel.stages.iter().enumerate() {
            let len = (stage.len)(&view);
            let at = words.len() as u32;
            match stage.words {
                Some(make) => { let w = make(&view); call.extend([0, at, w.len() as u32]); words.extend(w); }
                None => {
                    let n = len * stage.ty.words as usize;
                    call.extend([0, at, n as u32]);
                    words.resize(words.len() + n, 0);
                    passes.push((shader::stage_entry(i), at, len, None));
                }
            }
        }
        let types = node.outputs.iter().map(|p| (p.ty.words, p.ty.scalar))
            .chain(node.hidden_outputs().map(|_| (1, u32::INFO.scalar)))
            .chain(node.total_outputs().map(|_| (1, u32::INFO.scalar)));
        for (i, (output, (stride, scalar))) in kernel.outputs.iter().zip(types).enumerate() {
            if output.words.is_some() { continue; }
            let len = (output.len)(&view);
            let at = words.len() as u32;
            words.resize(words.len() + len * stride as usize, 0xdead_beef);
            passes.push((format!("main_{i}"), at, len, Some((i, stride, scalar))));
        }
        if words.len() > ARENA_WORDS { return Err("too large for the test".into()); }
        if !words.is_empty() {
            let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&words));
            self.rd.buffer_update(self.arena, 0, bytes.len() as u32, &bytes);
        }
        let mut ran = false;
        for (index, (entry, at, len, output)) in passes.iter().enumerate() {
            if *len == 0 { continue; }
            self.pass(node, index, &wgsl, entry)?;
            let mut call = call.clone();
            call.extend([0, *at, *len as u32]);
            let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&call));
            self.rd.buffer_update(self.calls, 0, bytes.len() as u32, &bytes);
            let pass = &self.passes[&(node.id, index)];
            let list = self.rd.compute_list_begin();
            self.rd.compute_list_bind_compute_pipeline(list, pass.pipeline);
            self.rd.compute_list_bind_uniform_set(list, pass.sets[0], 0);
            self.rd.compute_list_bind_uniform_set(list, pass.sets[1], 1);
            self.rd.compute_list_dispatch(list, len.div_ceil(64) as u32, 1, 1);
            self.rd.compute_list_end();
            self.rd.submit();
            self.rd.sync();
            ran = true;
            let Some((output, stride, scalar)) = output else { continue };
            let n = len * *stride as usize;
            let made = self.rd.buffer_get_data_ex(self.arena).offset_bytes(at * 4).size_bytes((n * 4) as u32).done();
            let made: Vec<u32> = bytemuck::pod_collect_to_vec(made.as_slice());
            let expected = store.words(store.get(item.outputs[*output]).unwrap());
            if expected.len() != n { return Err(format!("output {output}: {n} words, not {}", expected.len())); }
            for (word, (a, b)) in made.iter().zip(expected).enumerate() {
                let off = match scalar {
                    Scalar::F32 => {
                        let (a, b) = (f32::from_bits(*a), f32::from_bits(*b));
                        if a.is_nan() && b.is_nan() || a == b { 0. } else { (a - b).abs() / (1. + b.abs()) }
                    }
                    Scalar::U32 => if a == b { 0. } else { f32::INFINITY },
                };
                if !(off <= self.worst.0) { self.worst = (off, format!("{} output {output} word {word}", node.id)); }
                if !(off <= 1e-4) { return Err(format!("output {output} word {word}: {a:x} not {b:x}, {off:e} off")); }
            }
        }
        if ran { *self.ran.entry(node.id).or_default() += 1; }
        Ok(())
    }
}

impl Executor for RdCheck {
    fn execute(&mut self, store: &mut Store, work: &[Work]) {
        self.cpu.execute(store, work);
        for item in work {
            if let Err(error) = self.check(store, item) {
                self.failed.push(format!("{}: {}", item.node.id, error.lines().take(6).collect::<Vec<_>>().join(" | ")));
            }
        }
    }
}
