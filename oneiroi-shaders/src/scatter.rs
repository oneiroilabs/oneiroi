//! The shader which makes the references to a shape on points spread over
//! another, for one view, where they are drawn: see `Scattered` of
//! oneiroi-nodes. It writes what [`cull`](super::cull) writes for
//! references, rows and which of them are seen, so they are drawn the same
//! way after it.

use std::fmt::Write;

use oneiroi_core::{
    compute::distribute_surface,
    node::{Drawable, Topology},
    types::{DataType, DistributeRecipe, ReferenceRow, TypeInfo},
    wgsl::{
        ALIGNED_WGSL, SIMILARITY_WGSL, ShaderError, VARIED_WGSL, declare, read_element, validate,
    },
};

use super::{AROUND, FRUSTUM, PIECE_WIDTH, VISIBLE_HEADER, WORKGROUPS_PER_ROW, draw::VISIBLE};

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

pub const SCATTER_ROWS: u64 = 11;

pub const SCATTER_CLEARED: std::ops::Range<u64> = 0..12;

pub const SCATTER_FADE: u64 = 12;

pub const SCATTER_HEADER_WORDS: u64 = 16;

/// Words of an item of either list: a cell of a base grid (element, cell,
/// top level, unused) or a tile of 64 cells of one level of its tree (cell
/// item, level, first cell, the part of the cell it is in).
pub const SCATTER_ITEM_WORDS: u64 = 4;

/// Words of an element after the source and its recipe: the scale and the
/// align of its references, how much smaller and how far turned they are at
/// random, and the seed of that.
pub const SCATTER_REFERENCE_WORDS: u32 = 5;

/// How many words an element of points spread over `source` has.
pub fn scatter_words(source: &TypeInfo) -> u32 {
    source.words + DistributeRecipe::INFO.words + SCATTER_REFERENCE_WORDS
}

/// How many cells of one level of a tree a tile holds.
pub const SCATTER_TILE: u32 = 64;

/// The generator for points spread over `source`, a surface: the type of
/// the elements is `Scattered` of it, the source with its recipe, and
/// [`SCATTER_REFERENCE_WORDS`] which say how each point gets its reference.
///
/// Bound in group 0: binding 0 the page of the elements (`array<u32>`),
/// 1 a uniform [`ScatterArgs`](super::ScatterArgs), 2 the spheres around
/// the groups of the shape put on the points, 3 the work (see
/// [`SCATTER_CELLS_ARGS`]), 4 the rows it writes (`array<u32>`,
/// [`ReferenceRow`]s), 5 which rows are seen (as [`cull`](super::cull)
/// writes it) and 6 the indirect buffer, as `cull` writes it too.
///
/// Entry points, in this order: `cs_elements`, wrapped workgroups for all
/// elements, 64 in each; `cs_cells_args`, one; `cs_cells`, indirect at
/// [`SCATTER_CELLS_ARGS`]; `cs_tiles_args`, one; `cs_points`, indirect at
/// [`SCATTER_TILES_ARGS`]; `cs_finish`, one.
pub fn scatter(source: &Drawable) -> Result<String, ShaderError> {
    scatter_with(source, SCATTER_SEEN, "fn row_written(row: u32) {}\n")
}

/// [`scatter`] for what is drawn in [pieces](super::draw_pieces) with rows of its own:
/// binding 7 is the image of them, `rgba16uint`, [`PIECE_WIDTH`] wide with two words in
/// a texel. With `around` it is for what casts shadows into what the camera sees, and
/// `view_projection` is [`around_of`](super::around_of) the camera, `sight` [`Sight::around`](super::Sight::around)
/// that.
pub fn scatter_pieces(source: &Drawable, around: bool) -> Result<String, ShaderError> {
    const { assert!(ReferenceRow::INFO.words.is_multiple_of(2)) };
    let sight = match around {
        true => SCATTER_AROUND,
        false => SCATTER_SEEN,
    };
    let image = include_str!("wgsl/scatter_image.wgsl");
    let image = format!("const PIECE_WIDTH: u32 = {PIECE_WIDTH}u;\n{image}");
    scatter_with(source, sight, &image)
}

fn scatter_with(source: &Drawable, sight: &str, written: &str) -> Result<String, ShaderError> {
    let ty = &source.ty;
    if source.topology != Topology::Surface || ty.prototype.is_some() {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "points are only spread over surfaces so far".into(),
        });
    }
    let recipe = &DistributeRecipe::INFO;
    let row = &ReferenceRow::INFO;
    let stride = scatter_words(ty);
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
    grid_scales: array<vec4<f32>, 2>,
    most_looked_at: u32,
    finest_list: u32,
    viewport: vec2<f32>,
    sight: Sight,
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

const WORKGROUPS_PER_ROW: u32 = {WORKGROUPS_PER_ROW}u;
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
const ROWS: u32 = {rows}u;
const VISIBLE_HEADER: u32 = {VISIBLE_HEADER}u;
const FADE: u32 = {fade}u;
const HEADER: u32 = {header}u;
const ITEM: u32 = {item}u;

fn base_of(index: u32) -> u32 {{
    return args.offset + index * STRIDE;
}}

fn element(index: u32) -> {element} {{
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

struct ReferenceRandom {{
    scale: f32,
    turn: f32,
    seed: u32,
}}

fn random_of(index: u32) -> ReferenceRandom {{
    let base = base_of(index) + SOURCE_WORDS + RECIPE_WORDS + 2u;
    return ReferenceRandom(bitcast<f32>(page[base]), bitcast<f32>(page[base + 1u]), page[base + 2u]);
}}

fn align_of(index: u32) -> u32 {{
    return min(page[base_of(index) + SOURCE_WORDS + RECIPE_WORDS + 1u], Align_Position);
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
        rows = SCATTER_ROWS,
        fade = SCATTER_FADE,
        header = SCATTER_HEADER_WORDS,
        item = SCATTER_ITEM_WORDS,
        element = ty.wgsl,
        read_source = read_element(ty, "page", "base"),
        read_recipe = read_element(recipe, "page", "base"),
    );
    let _ = writeln!(out, "{}", distribute_surface(source.wgsl, ty.wgsl));
    let _ = writeln!(out, "{sight}\n{written}\n{SCATTER}");
    validate(ty.name, &wgsl)?;
    Ok(wgsl)
}

const SCATTER_SEEN: &str = oneiroi_core::wgsl!(FRUSTUM, include_str!("wgsl/scatter_seen.wgsl"));

const SCATTER_AROUND: &str =
    oneiroi_core::wgsl!(FRUSTUM, AROUND, include_str!("wgsl/scatter_around.wgsl"));

const SCATTER: &str = oneiroi_core::wgsl!(
    SIMILARITY_WGSL,
    ALIGNED_WGSL,
    VARIED_WGSL,
    VISIBLE,
    include_str!("wgsl/scatter.wgsl"),
);
