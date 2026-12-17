//! The shader which makes the copies of a shape on points spread over
//! another, for one view, where they are drawn: see `Scattered` of
//! oneiroi-nodes. It writes what [`cull`](super::cull) writes for
//! instances, rows and which of them are seen, so they are drawn the same
//! way after it.

use std::fmt::Write;

use crate::{
    node::{Drawable, Topology},
    shader::{
        CULL_COUNT, CULL_DRAW, CULL_TASKS, FOLD, LodShader, ShaderError, declare, read_element,
        validate,
    },
    types::{DataType, DistributeRecipe, InstanceRow, Strategy},
};

use super::distribute::distribute_surface;

/// Where the generator keeps its work in the buffer at binding 3, in
/// words: the arguments of its indirect passes, how many items it made of
/// each kind, how many points were wanted, and the scale of the fade it
/// adjusts itself, which stays from frame to frame. The words in
/// [`SCATTER_CLEARED`] are zeroed before every frame, the lists of items
/// follow [`SCATTER_HEADER_WORDS`].
pub const SCATTER_CELLS_ARGS: u64 = 0;

pub const SCATTER_TILES_ARGS: u64 = 4;

pub const SCATTER_CELLS: u64 = 8;

pub const SCATTER_TILES: u64 = 9;

pub const SCATTER_WANTED: u64 = 10;

pub const SCATTER_CLEARED: std::ops::Range<u64> = 0..12;

pub const SCATTER_FADE: u64 = 12;

pub const SCATTER_HEADER_WORDS: u64 = 16;

/// Words of an item of either list: a cell of a base grid (element, cell,
/// top level, unused) or a tile of 64 cells of one level of its tree (cell
/// item, level, first cell, the part of the cell it is in).
pub const SCATTER_ITEM_WORDS: u64 = 4;

/// How many cells of one level of a tree a tile holds.
pub const SCATTER_TILE: u32 = 64;

/// The generator for points spread over `source`, a surface: the type of
/// the elements is `Scattered` of it, the source with its recipe, the
/// scale and the align of its copies.
///
/// Bound in group 0: binding 0 the page of the elements (`array<u32>`),
/// 1 a uniform [`ScatterArgs`](super::ScatterArgs), 2 the spheres around
/// the groups of the shape put on the points, 3 the work (see
/// [`SCATTER_CELLS_ARGS`]), 4 the rows it writes (`array<u32>`,
/// [`InstanceRow`]s), 5 which rows are seen (as [`cull`](super::cull)
/// writes it) and 6 the indirect buffer, as `cull` writes it too.
///
/// Entry points, in this order: `cs_elements`, folded workgroups for all
/// elements, 64 in each; `cs_cells_args`, one; `cs_cells`, indirect at
/// [`SCATTER_CELLS_ARGS`]; `cs_tiles_args`, one; `cs_points`, indirect at
/// [`SCATTER_TILES_ARGS`]; `cs_finish`, one.
pub fn scatter(source: &Drawable) -> Result<String, ShaderError> {
    let ty = &source.ty;
    if source.topology != Topology::Surface || ty.prototype.is_some() {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "points are only spread over surfaces so far".into(),
        });
    }
    let recipe = &DistributeRecipe::INFO;
    let row = &InstanceRow::INFO;
    // The source, its recipe, and the scale and align of its copies.
    let stride = ty.words + recipe.words + 2;
    let mut wgsl = String::new();
    let out = &mut wgsl;
    let _ = writeln!(out, "// Generated to scatter over `{}`.\n", ty.name);
    let mut declared = Vec::new();
    declare(out, &mut declared, ty);
    declare(out, &mut declared, recipe);
    declare(out, &mut declared, row);
    let _ = writeln!(
        out,
        "struct ScatterArgs {{
    view_projection: mat4x4<f32>,
    viewport: vec2<f32>,
    fade: f32,
    min_pixels: f32,
    offset: u32,
    elements: u32,
    capacity: u32,
    groups: u32,
    slots: u32,
    vertices: u32,
    reach: f32,
    cells_capacity: u32,
    tiles_capacity: u32,
}}

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var<uniform> args: ScatterArgs;
@group(0) @binding(2) var<storage, read> spheres: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> work: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> rows: array<u32>;
@group(0) @binding(5) var<storage, read_write> visible: array<atomic<u32>>;
@group(0) @binding(6) var<storage, read_write> indirect: array<u32>;

const FOLD: u32 = {FOLD}u;
const STRIDE: u32 = {stride}u;
const SOURCE_WORDS: u32 = {source_words}u;
const RECIPE_WORDS: u32 = {recipe_words}u;
const ROW_WORDS: u32 = {row_words}u;
const TILE: u32 = {tile}u;
const CELLS_ARGS: u32 = {cells_args}u;
const TILES_ARGS: u32 = {tiles_args}u;
const CELLS: u32 = {cells}u;
const TILES: u32 = {tiles}u;
const WANTED: u32 = {wanted}u;
const FADE: u32 = {fade}u;
const HEADER: u32 = {header}u;
const ITEM: u32 = {item}u;
const RANDOM: u32 = {random}u;

fn base_of(index: u32) -> u32 {{
    return args.offset + index * STRIDE;
}}

fn element(index: u32) -> {piece} {{
    let base = base_of(index);
    return {read_source};
}}

fn recipe_of(index: u32) -> DistributeRecipe {{
    let base = base_of(index) + SOURCE_WORDS;
    return {read_recipe};
}}

fn scale_of(index: u32) -> f32 {{
    return bitcast<f32>(page[base_of(index) + SOURCE_WORDS + RECIPE_WORDS]);
}}

fn align_of(index: u32) -> u32 {{
    return min(page[base_of(index) + SOURCE_WORDS + RECIPE_WORDS + 1u], 2u);
}}
",
        source_words = ty.words,
        recipe_words = recipe.words,
        row_words = row.words,
        tile = SCATTER_TILE,
        cells_args = SCATTER_CELLS_ARGS,
        tiles_args = SCATTER_TILES_ARGS,
        cells = SCATTER_CELLS,
        tiles = SCATTER_TILES,
        wanted = SCATTER_WANTED,
        fade = SCATTER_FADE,
        header = SCATTER_HEADER_WORDS,
        item = SCATTER_ITEM_WORDS,
        random = Strategy::Random as u32,
        piece = ty.wgsl,
        read_source = read_element(ty, "page", "base"),
        read_recipe = read_element(recipe, "page", "base"),
    );
    let _ = writeln!(out, "{}", distribute_surface(source.wgsl, ty.wgsl));
    let _ = writeln!(
        out,
        "{SCATTER}",
        SCATTER = SCATTER
            .replace("{TASK_GROUP}", &LodShader::TASK_GROUP.to_string())
            .replace("{COUNT_GROUP}", &LodShader::COUNT_GROUP.to_string())
            .replace("{TASKS_AT}", &CULL_TASKS.to_string())
            .replace("{DRAW_AT}", &CULL_DRAW.to_string())
            .replace("{COUNT_AT}", &CULL_COUNT.to_string())
    );
    validate(ty.name, &wgsl)?;
    Ok(wgsl)
}

const SCATTER: &str = include_str!("wgsl/scatter.wgsl");
