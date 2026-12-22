//! Generates the shaders GPU backends run.
//!
//! A node only brings the function which computes one element of its
//! output. Everything around it is written here: the declarations of the
//! data types, the functions which read the inputs out of the pages of the
//! store, and the entry point which writes the output.

mod args;
mod compute;
mod distribute;
mod draw;
mod layout;
mod lod;
mod scatter;
#[cfg(test)]
mod tests;
pub mod text;

pub use args::{
    CULL_WORDS, CopyArgs, CullArgs, DrawArgs, LOD_BASES, LOD_BATCH_WORDS, LOD_BUCKET_SHIFT,
    LOD_BUCKETS, LOD_CLEARED, LOD_COUNTS, LOD_CURSORS, LOD_DRAW_ARGS, LOD_LOOK_ARGS, LOD_LOOKED,
    LOD_MAX_BATCHES, LOD_MESH_ARGS, LOD_MESH_FIRST, LOD_RECORD_WORDS, LOD_SLICE_WORDS,
    LOD_SORT_ARGS, LOD_SPLIT_ARGS, LOD_SPLIT_TAKEN, LOD_STATE_WORDS, LOD_TOTAL, LOD_TRIANGLES,
    LOD_TURNED_AWAY, LOD_VIEWS_WORDS, LightingArgs, LodArgs, ScatterArgs, eye_of,
    lod_bucket_vertex_count, lod_bucket_vertices, mirrors,
};
pub use compute::{ComputeShader, GATHER, GATHER_CALL_WORDS, compute, stage_entry};
pub use distribute::{DISTRIBUTE_PROBE_WORDS, distribute_surface, probe_distribute};
pub use draw::{
    DrawMaterial, DrawShader, HOST_LIGHT_GROUPS, IMAGE_SLOTS_BINDING, IMAGES_BINDING, Images,
    LIGHTING_GROUP, MATERIAL_BINDING, MATERIAL_PAGE_SLOTS, MATERIAL_PAGE_SLOTS_BINDING,
    MATERIAL_PAGES_BINDING, SAMPLERS_BINDING, bake, cull, draw, draw_with, probe_surface,
};
pub(crate) use layout::{declare, read_element};
pub use lod::{LodColors, LodMethod, LodShader, MAX_LOD_LEVEL, draw_lod, draw_lod_with};
pub use scatter::{
    SCATTER_CELLS, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_COPY_WORDS, SCATTER_FADE,
    SCATTER_HEADER_WORDS, SCATTER_ITEM_WORDS, SCATTER_TILE, SCATTER_TILES, SCATTER_TILES_ARGS,
    SCATTER_WANTED, scatter, scatter_words,
};

use std::fmt::{self, Write};

use crate::types::Align;

/// How many elements one workgroup of a generated compute shader covers.
pub const WORKGROUP_SIZE: u32 = 64;

/// How many words of calls one dispatch can see.
pub const CALL_WINDOW: u32 = 1 << 14;

/// What a device needs for the shaders of this module, as `naga` calls it.
fn bindless() -> naga::valid::Capabilities {
    naga::valid::Capabilities::BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY_NON_UNIFORM_INDEXING
}

const BINDLESS: &str = include_str!("shader/wgsl/bindless.wgsl");

/// `quat_rotate`, which every shader with the functions of a surface has.
pub const ROTATE_WGSL: &str = include_str!("shader/wgsl/rotate.wgsl");

/// What works on a [`Similarity`](crate::types::Similarity) and its
/// quaternion. Needs [`ROTATE_WGSL`].
pub const SIMILARITY_WGSL: &str = include_str!("shader/wgsl/similarity.wgsl");

/// `aligned_rotation`, how an [`Align`] turns a copy. Needs
/// [`SIMILARITY_WGSL`].
pub const ALIGNED_WGSL: &str = crate::wgsl!(Align::WGSL, include_str!("shader/wgsl/aligned.wgsl"));

const SURFACE_POINT: &str = "struct SurfacePoint {
    position: vec3<f32>,
    normal: vec3<f32>,
}
";

const FRUSTUM: &str = include_str!("shader/wgsl/frustum.wgsl");

/// `pcg`, a hash which scatters neighbouring numbers.
pub const PCG: &str = include_str!("shader/wgsl/pcg.wgsl");

/// `varied_scale` and `varied_rotation`, how the copies of a shape differ
/// from each other. Needs [`ALIGNED_WGSL`] and [`PCG`].
pub const VARIED_WGSL: &str = include_str!("shader/wgsl/varied.wgsl");

/// What a device needs to draw `material`, as `naga` calls it.
fn material_capabilities(material: Option<DrawMaterial<'_>>) -> naga::valid::Capabilities {
    // Only the host knows what its light needs, and that the device has it.
    if material.is_some_and(|material| material.host.is_some()) {
        return naga::valid::Capabilities::all();
    }
    match reads_arrays(material) {
        true => {
            bindless()
                | naga::valid::Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY
                | naga::valid::Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING
        }
        false => naga::valid::Capabilities::empty(),
    }
}

/// Whether the draw shader of `material` reads out of binding arrays, the
/// pages of its constants and the array of all images, which needs
/// `enable wgpu_binding_array;` first. Without a material, or with one
/// bound in [slots](Images::Slots), it draws on any device.
fn reads_arrays(material: Option<DrawMaterial<'_>>) -> bool {
    match material {
        Some(material) => match material.images {
            Images::Bindless => true,
            Images::Slots => false,
        },
        None => false,
    }
}

/// The directives the draw shader of `material` starts with.
fn material_enables(out: &mut String, material: Option<DrawMaterial<'_>>) {
    const ARRAYS: &str = "enable wgpu_binding_array;";
    if reads_arrays(material) {
        let _ = writeln!(out, "{ARRAYS}");
    }
    let host = material.and_then(|material| material.host);
    for enable in host.unwrap_or_default().lines().filter(is_enable) {
        if !(reads_arrays(material) && enable.trim() == ARRAYS) {
            let _ = writeln!(out, "{enable}");
        }
    }
    out.push('\n');
}

fn is_enable(line: &&str) -> bool {
    line.trim_start().starts_with("enable ")
}

/// `wgsl` without its `enable` directives, which only go at the start of a
/// shader, see [`material_enables`].
fn without_enables(wgsl: &str) -> String {
    let lines = wgsl.lines().filter(|line| !is_enable(line));
    lines.flat_map(|line| [line, "\n"]).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderError {
    /// A kernel needs an entry for every output, offsets included.
    Outputs { node: &'static str, found: usize },
    /// The shader does not compile. This is a bug in the kernel of the node.
    Invalid { node: &'static str, message: String },
}

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Outputs { node, found } => {
                write!(
                    f,
                    "the kernel of `{node}` has {found} outputs, not one for each"
                )
            }
            Self::Invalid { node, message } => {
                write!(f, "the shader of `{node}` is invalid:\n{message}")
            }
        }
    }
}

impl std::error::Error for ShaderError {}

/// How many workgroups one dimension of a dispatch takes, the rest goes on
/// in the next one: see `WORKGROUPS_PER_ROW` in the shaders.
pub const WORKGROUPS_PER_ROW: u32 = 32768;

fn validate(node: &'static str, wgsl: &str) -> Result<(), ShaderError> {
    validate_with(node, wgsl, naga::valid::Capabilities::empty())
}

fn validate_with(
    node: &'static str,
    wgsl: &str,
    capabilities: naga::valid::Capabilities,
) -> Result<(), ShaderError> {
    let invalid = |message| ShaderError::Invalid { node, message };
    let module =
        naga::front::wgsl::parse_str(wgsl).map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    Ok(())
}
