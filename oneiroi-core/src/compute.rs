//! Generates the compute shaders which run the kernels of nodes, and the one
//! which gathers parts together.
//!
//! A node only brings the function which computes one element of its
//! output. Everything around it is written here: the declarations of the
//! data types, the functions which read the inputs out of the pages of the
//! store, and the entry point which writes the output.

mod distribute;
#[cfg(test)]
mod tests;

pub use distribute::{distribute_surface, distribute_tree};

use std::fmt::Write;

use crate::{
    node::{GpuKernel, NodeDef},
    types::{DataType, ReferenceRow, TypeInfo},
    wgsl::{ShaderError, bindless, declare, read_element, validate_with, write_element},
};

/// How many elements one workgroup of a generated compute shader covers.
pub const WORKGROUP_SIZE: u32 = 64;

/// How many words of calls one dispatch can see.
pub const CALL_WINDOW: u32 = 1 << 14;

/// How a shader reaches the pages of the store.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Memory {
    /// Every page is a buffer of its own, all of them bound at once: the page of
    /// a call is its number.
    ///
    /// - group 0, binding 0: a read-write `binding_array<Page>`, where a `Page`
    ///   holds `words: array<u32>`
    /// - group 1, binding 0: the calls, a read-only `array<u32>` with a dynamic
    ///   offset of at most [`CALL_WINDOW`] words. A binding array and a
    ///   dynamic offset can not share a group.
    Pages,
    /// All pages are in one buffer, for hosts without arrays of buffers: the
    /// page of a call is the word it starts at.
    ///
    /// - group 0, binding 0: that buffer, a read-write `array<u32>`
    /// - group 0, binding 1: the calls of many dispatches, a read-only
    ///   `array<u32>`
    /// - immediates: [`ArenaDispatch`]
    Arena,
}

/// The immediates (push constants) of a dispatch with [`Memory::Arena`].
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ArenaDispatch {
    /// The word its calls start at.
    pub calls: u32,
    /// Godot takes them only in steps of 16 bytes.
    pub _padding: [u32; 3],
}

impl Memory {
    /// What a device needs for it, as `naga` calls it.
    pub fn capabilities(self) -> naga::valid::Capabilities {
        match self {
            Memory::Pages => bindless(),
            Memory::Arena => naga::valid::Capabilities::IMMEDIATES,
        }
    }

    fn enables(self) -> &'static str {
        match self {
            Memory::Pages => "enable wgpu_binding_array;\n",
            Memory::Arena => "",
        }
    }

    fn bindings(self) -> &'static str {
        match self {
            Memory::Pages => include_str!("compute/wgsl/bindless.wgsl"),
            Memory::Arena => include_str!("compute/wgsl/arena.wgsl"),
        }
    }

    /// The word `at` of `page`, both expressions.
    fn word(self, page: &str, at: &str) -> String {
        match self {
            Memory::Pages => format!("pages[{page}].words[{at}]"),
            Memory::Arena => format!("arena[{page} + {at}]"),
        }
    }

    /// Where an element at word `base` of `page` is, for [`read_element`].
    fn element(self) -> (&'static str, &'static str) {
        match self {
            Memory::Pages => ("pages[page].words", "base"),
            Memory::Arena => ("arena", "page + base"),
        }
    }

    /// Where the calls of a dispatch start, to add to.
    fn first_call(self) -> &'static str {
        match self {
            Memory::Pages => "",
            Memory::Arena => "dispatch.calls + ",
        }
    }
}

/// A compute shader which fills the output of one node, for any number
/// of calls of that node at once.
///
/// Every page of the store is bound at once, so a call can read its inputs
/// from wherever they are and write its output right where the store
/// reserved it. It is bound the same for every shader, see [`Memory`].
///
/// A call is [`call_words`](ComputeShader::call_words) long: page, offset and
/// length in words of every input, then page and offset of its output and how
/// many elements that gets.
///
/// There is an entry point `main_k` for every output `k` of the kernel,
/// which fills that output. The inputs of a call are the declared inputs
/// of the node and then the offsets of every grouped one. Dispatch
/// `(ceil(elements / WORKGROUP_SIZE), calls, 1)` workgroups per output,
/// with the elements of the call which has the most.
#[derive(Debug, Clone)]
pub struct ComputeShader {
    pub wgsl: String,
    pub call_words: usize,
}

/// The entry point of the pass which makes stage `index` of a kernel.
pub fn stage_entry(index: usize) -> String {
    format!("stage_{index}")
}

/// A shader which copies runs of words from wherever they are to wherever
/// they go, bound like a [`ComputeShader`]. A call is 7 words: page and
/// offset it copies from, how many words, page and offset it copies to,
/// and what is added to each word after it is clamped to the last one:
/// `min(word, clamp) + add`, see [`Piece`](crate::engine::GatherRange).
pub fn gather(memory: Memory) -> String {
    let main = include_str!("compute/wgsl/gather.wgsl")
        .replace("FIRST_CALL", memory.first_call())
        .replace("FROM", &memory.word("from_page", "calls[call + 1u] + id.x"))
        .replace("TO", &memory.word("to_page", "calls[call + 4u] + id.x"));
    format!("{}\n{}\n{main}", memory.enables(), memory.bindings())
}

/// How many words a call of [`gather`] takes.
pub const GATHER_CALL_WORDS: usize = 7;

/// Writes the compute shader which runs `kernel` for `node` on values reached
/// through `memory`, and checks that it compiles.
pub fn compute(
    node: &NodeDef,
    kernel: &GpuKernel,
    memory: Memory,
) -> Result<ComputeShader, ShaderError> {
    // The declared outputs, then the offsets of those with their own groups.
    let outputs: Vec<TypeInfo> = node
        .outputs
        .iter()
        .map(|port| port.ty)
        .chain(node.hidden_outputs().map(|_| u32::INFO))
        .chain(node.total_outputs().map(|_| u32::INFO))
        .collect();
    if kernel.outputs.len() != outputs.len() {
        return Err(ShaderError::Outputs {
            node: node.id,
            found: kernel.outputs.len(),
        });
    }
    let hidden: Vec<usize> = node.hidden_inputs().collect();
    let prototypes: Vec<usize> = node.prototype_inputs().collect();
    let inputs = node.all_inputs();
    let (page, base) = memory.element();
    let mut wgsl = String::new();
    let out = &mut wgsl;

    let _ = writeln!(out, "{}", memory.enables());
    let _ = writeln!(out, "// Generated for `{}`.\n", node.id);
    let mut declared = Vec::new();
    let stages = kernel.stages;
    for ty in node
        .inputs
        .iter()
        .map(|port| &port.ty)
        .chain(&outputs)
        .chain(stages.iter().map(|stage| &stage.ty))
        .chain(
            prototypes
                .iter()
                .filter_map(|index| node.inputs[*index].ty.prototype),
        )
    {
        declare(out, &mut declared, ty);
    }

    // A call is every input, then every stage, then where the pass writes.
    let call_words = (inputs + stages.len()) * 3 + 3;
    let _ = writeln!(out, "{}", memory.bindings());
    let _ = writeln!(
        out,
        "// Where the call this invocation works on starts in `calls`."
    );
    let _ = writeln!(out, "var<private> call: u32;\n");

    for (index, port) in node.inputs.iter().enumerate() {
        let (name, ty, words) = (port.name, port.ty.wgsl, port.ty.words);
        let (at, offset, len) = (index * 3, index * 3 + 1, index * 3 + 2);
        let _ = writeln!(
            out,
            "fn in_{name}_len() -> u32 {{\n    return calls[call + {len}u] / {words}u;\n}}\n"
        );
        let element = read_element(&port.ty, page, base);
        let _ = writeln!(
            out,
            "fn in_{name}(index: u32) -> {ty} {{\n    let page = calls[call + {at}u];\n    let base = calls[call + {offset}u] + index * {words}u;\n    return {element};\n}}\n"
        );
    }

    // The word `index` of the value whose place in a call starts at `at`.
    let word = |at: usize, index: &str| {
        memory.word(
            &format!("calls[call + {at}u]"),
            &format!("calls[call + {}u] + {index}", at + 1),
        )
    };

    // The groups of grouped inputs, from their offsets. No offsets at all
    // are a single group of everything.
    for (place, index) in hidden.iter().enumerate() {
        let name = node.inputs[*index].name;
        let at = (node.inputs.len() + place) * 3;
        let _ = writeln!(
            out,
            "fn in_{name}_offset(group: u32) -> u32 {{
    return {word};
}}

fn in_{name}_groups() -> u32 {{
    let offsets = calls[call + {}u];
    if (offsets == 0u) {{
        return 1u;
    }}
    return offsets - 1u;
}}

fn in_{name}_start(group: u32) -> u32 {{
    if (calls[call + {}u] == 0u) {{
        return 0u;
    }}
    return min(in_{name}_offset(group), in_{name}_len());
}}

fn in_{name}_end(group: u32) -> u32 {{
    if (calls[call + {}u] == 0u) {{
        return in_{name}_len();
    }}
    return min(in_{name}_offset(group + 1u), in_{name}_len());
}}

// The group an element is in, by a binary search through the offsets.
fn in_{name}_group_of(index: u32) -> u32 {{
    var low = 0u;
    var high = in_{name}_groups();
    while (high - low > 1u) {{
        let middle = (low + high) / 2u;
        if (in_{name}_start(middle) <= index) {{
            low = middle;
        }} else {{
            high = middle;
        }}
    }}
    return low;
}}
",
            at + 2,
            at + 2,
            at + 2,
            word = word(at, "group"),
        );
    }
    // An input which is not grouped is a single group of everything, read
    // the same way: a kernel which makes a thing for each group of a list
    // makes the one thing of a single one with no change.
    for (index, port) in node.inputs.iter().enumerate() {
        if hidden.contains(&index) || port.ty.prototype.is_some() {
            continue;
        }
        let name = port.name;
        let _ = writeln!(
            out,
            "fn in_{name}_groups() -> u32 {{
    return 1u;
}}

fn in_{name}_start(group: u32) -> u32 {{
    return 0u;
}}

fn in_{name}_end(group: u32) -> u32 {{
    return in_{name}_len();
}}

fn in_{name}_group_of(index: u32) -> u32 {{
    return 0u;
}}
"
        );
    }

    // Which word of the rows says where the row `middle` starts.
    let row_words = ReferenceRow::INFO.words;
    let first_of_row = format!("(before + middle) * {row_words}u + {}u", row_words - 1);
    // The shapes references stand for, and their groups, read like inputs.
    for (place, index) in prototypes.iter().enumerate() {
        let port = &node.inputs[*index];
        let name = port.name;
        let shape = port.ty.prototype.expect("only references have a shape");
        let (ty, words) = (shape.wgsl, shape.words);
        let at = (node.inputs.len() + hidden.len() + 3 * place) * 3;
        let groups = at + 3;
        let total = at + 6;
        let element = read_element(shape, page, base);
        let _ = writeln!(
            out,
            "fn in_{name}_prototype_len() -> u32 {{
    return calls[call + {len}u] / {words}u;
}}

fn in_{name}_prototype(index: u32) -> {ty} {{
    let page = calls[call + {at}u];
    let base = calls[call + {offset}u] + index * {words}u;
    return {element};
}}

fn in_{name}_prototype_groups() -> u32 {{
    let offsets = calls[call + {groups_len}u];
    if (offsets == 0u) {{
        return 1u;
    }}
    return offsets - 1u;
}}

fn in_{name}_prototype_start(group: u32) -> u32 {{
    if (calls[call + {groups_len}u] == 0u) {{
        return 0u;
    }}
    return min({group}, in_{name}_prototype_len());
}}

fn in_{name}_prototype_end(group: u32) -> u32 {{
    if (calls[call + {groups_len}u] == 0u) {{
        return in_{name}_prototype_len();
    }}
    return min({next_group}, in_{name}_prototype_len());
}}

// How many elements all references have together, and how
// their rows repeat: see `ReferenceTotal`.
fn in_{name}_total_word(word: u32) -> u32 {{
    if (calls[call + {total_len}u] <= word) {{
        return 0u;
    }}
    return {total_word};
}}

fn in_{name}_total() -> u32 {{
    return in_{name}_total_word(0u);
}}

// How many rows in front are places of blocks: see `ReferenceTotal`.
fn in_{name}_places() -> u32 {{
    return in_{name}_total_word(3u);
}}

// How many rows in front of those are places of all of them: see `ReferenceTotal`.
fn in_{name}_outer() -> u32 {{
    return in_{name}_total_word(4u);
}}

// The reference the element `index` of all references belongs to, which is its row unless
// there are places: the block it is in by dividing, and then the row among the rows
// of the first block.
fn in_{name}_row_of(index: u32) -> u32 {{
    let before = in_{name}_places() + in_{name}_outer();
    var rows = in_{name}_total_word(1u);
    var elements = in_{name}_total_word(2u);
    var block = 0u;
    var within = index;
    // Written the other way around, or with `%`, AMD's Vulkan driver crashes while it
    // compiles some of the shaders with this, see Design > Godot in the book.
    let repeats = rows != 0u && elements != 0u;
    if (repeats) {{
        block = index / elements;
        within = index - block * elements;
    }} else {{
        rows = in_{name}_len();
    }}
    var low = 0u;
    var high = rows;
    while (high - low > 1u) {{
        let middle = (low + high) / 2u;
        // Only the word which says where the row starts.
        let first = {first};
        if (first <= within) {{
            low = middle;
        }} else {{
            high = middle;
        }}
    }}
    return block * rows + low;
}}
",
            len = at + 2,
            offset = at + 1,
            groups_len = groups + 2,
            group = word(groups, "group"),
            next_group = word(groups, "group + 1u"),
            total_len = total + 2,
            total_word = word(total, "word"),
            first = word(*index * 3, &first_of_row),
        );
    }

    // The stages, read like inputs.
    for (index, stage) in stages.iter().enumerate() {
        let (name, ty, words) = (stage.name, stage.ty.wgsl, stage.ty.words);
        let at = (inputs + index) * 3;
        let _ = writeln!(
            out,
            "fn stage_{name}_len() -> u32 {{\n    return calls[call + {}u] / {words}u;\n}}\n",
            at + 2
        );
        let element = read_element(&stage.ty, page, base);
        let _ = writeln!(
            out,
            "fn stage_{name}(index: u32) -> {ty} {{\n    let page = calls[call + {at}u];\n    let base = calls[call + {}u] + index * {words}u;\n    return {element};\n}}\n",
            at + 1
        );
    }

    // Where the pass writes comes last in a call.
    let output = (inputs + stages.len()) * 3;
    let _ = writeln!(
        out,
        "fn output_len() -> u32 {{\n    return calls[call + {}u];\n}}\n",
        output + 2
    );

    let _ = writeln!(out, "{}\n", kernel.wgsl.trim());

    // An entry point for every stage made on the GPU and every output,
    // which fills one element of it.
    let passes = stages
        .iter()
        .enumerate()
        .filter(|(_, stage)| stage.words.is_none())
        .map(|(index, stage)| (stage_entry(index), stage.ty, stage.entry))
        .chain(
            outputs
                .iter()
                .zip(kernel.outputs)
                .enumerate()
                .map(|(index, (ty, entry))| (format!("main_{index}"), *ty, entry.entry)),
        );
    for (main, ty, entry) in passes {
        let ty = &ty;
        let _ = writeln!(
            out,
            "@compute @workgroup_size({WORKGROUP_SIZE})\nfn {main}(\n    @builtin(global_invocation_id) id: vec3<u32>,\n    @builtin(workgroup_id) group: vec3<u32>,\n) {{"
        );
        let _ = writeln!(
            out,
            "    call = {}group.y * {call_words}u;",
            memory.first_call()
        );
        let _ = writeln!(
            out,
            "    if (id.x >= output_len()) {{\n        return;\n    }}"
        );
        let _ = writeln!(out, "    let value = {entry}(id.x);");
        let _ = writeln!(out, "    let page = calls[call + {output}u];");
        let _ = writeln!(
            out,
            "    let base = calls[call + {}u] + id.x * {}u;",
            output + 1,
            ty.words
        );
        write_element(out, ty, "value", page, base);
        let _ = writeln!(out, "}}\n");
    }

    validate_with(node.id, &wgsl, memory.capabilities())?;
    Ok(ComputeShader { wgsl, call_words })
}
