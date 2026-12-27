//! Generates the shaders which draw values and cull, cut and scatter them
//! before that.
//!
//! What a type and a material compute comes from oneiroi-core, see
//! [`node`](oneiroi_core::node), [`material`](oneiroi_core::material)
//! and [`wgsl`](oneiroi_core::wgsl) there. How it gets on screen is
//! written here.

mod args;
mod distribute;
mod draw;
mod grids;
pub mod items;
mod lines;
mod lod;
mod occlusion;
mod pick;
mod pieces;
mod scatter;
#[cfg(test)]
mod tests;

pub use args::{
    BLOCK_BINS, BLOCK_CLEARED, BlockArgs, BlockSections, CLUSTER_REFERENCES, CLUSTER_WORDS,
    CULL_WORDS, CullArgs, DrawArgs, LOD_BASES, LOD_BUCKETS, LOD_CLEARED, LOD_CORNER_BITS,
    LOD_COUNTS, LOD_CURSORS, LOD_DRAW_ARGS, LOD_DRAW_BATCH_WORDS, LOD_DRAW_WORDS, LOD_DRAWS,
    LOD_GRID_CELLS, LOD_GRID_FIRST, LOD_GRID_MAX_DETAIL_LEVEL, LOD_GRIDS, LOD_LOOK_ARGS,
    LOD_LOOKED, LOD_MAX_DRAW_BATCHES, LOD_MESH_ARGS, LOD_MESH_FIRST, LOD_PATCHES_TAKEN,
    LOD_QUAD_ARGS, LOD_RECORD_WORDS, LOD_SLICE_WORDS, LOD_SORT_ARGS, LOD_SPLIT_ARGS,
    LOD_SPLIT_TAKEN, LOD_STATE_WORDS, LOD_TOTAL, LOD_TRIANGLES, LOD_TURNED_AWAY, LOD_VIEWS_WORDS,
    LodArgs, MOST_GRIDS, MOST_SEEN, NO_OUTER, PLACE_WORDS, PLACED_VALUE_WORDS, Place, PlacedValue,
    ReferenceArgs, ScatterArgs, Sight, VISIBLE_HEADER, around_of, block_list_words, eye_of,
    lod_corners, lod_indices, mirrors, share_of,
};
pub use distribute::{DISTRIBUTE_PROBE_WORDS, probe_distribute};
pub use draw::{
    Culled, DrawMaterial, DrawShader, HOST_LIGHT_GROUPS, IMAGE_SLOTS_BINDING, IMAGES_BINDING,
    Images, MATERIAL_BINDING, MATERIAL_PAGE_SLOTS, MATERIAL_PAGE_SLOTS_BINDING,
    MATERIAL_PAGES_BINDING, MATERIALS_GROUP, OwnValues, SAMPLERS_BINDING, bake, block_clusters,
    clusters, cull, cull_around, cull_blocks, cull_blocks_in_pieces, draw, draw_with,
    probe_surface,
};
pub use grids::{Grid, GridChoice, Grids, GridsFor, Groups, NO_GRIDS};
pub use lines::{NO_LINE_ROWS, draw_lines};
pub use lod::{
    LodColors, LodMethod, LodShader, MAX_DETAIL_LEVEL, QUAD_BINDING, draw_lod, draw_lod_with,
    draws_quads, quads,
};
pub use occlusion::{
    DEPTH_MIPS, OCCLUSION_STATE_WORDS, OcclusionArgs, OcclusionFrame, OcclusionSight,
    OcclusionTest, depth_mips,
};
pub use pick::{PICK_WORK_WORDS, PickArgs, pick_pieces, picked_at};
pub use pieces::{
    PIECE_DRAWS, PIECE_GRIDS, PIECE_SIZES, PIECE_TEXELS, PIECE_WIDTH, PIECE_WORK_WORDS,
    PLACES_ACROSS, PieceRows, PieceShader, REFERENCE_CELLS, REFERENCE_STRIPS, draw_pieces,
    reference_mesh,
};
pub use scatter::{
    SCATTER_CELLS, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_FADE, SCATTER_HEADER_WORDS,
    SCATTER_ITEM_WORDS, SCATTER_REFERENCE_WORDS, SCATTER_ROWS, SCATTER_TILE, SCATTER_TILES,
    SCATTER_TILES_ARGS, SCATTER_WANTED, scatter, scatter_pieces, scatter_words,
};

use std::fmt::Write;

use oneiroi_core::wgsl::bindless;

/// How many workgroups one dimension of a dispatch takes, the rest goes on
/// in the next one: see `WORKGROUPS_PER_ROW` in the shaders.
pub const WORKGROUPS_PER_ROW: u32 = 32768;

const FRUSTUM: &str = include_str!("wgsl/frustum.wgsl");
const AROUND: &str = include_str!("wgsl/around.wgsl");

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
