//! Surfaces for a host whose materials read images only, like Godot.

use std::fmt::Write;

use oneiroi_core::{
    material::MaterialSettings,
    node::{Drawable, Topology},
    wgsl::{ShaderError, read_element, validate},
};

use super::{
    LOD_BUCKETS, MAX_DETAIL_LEVEL,
    draw::{DrawMaterial, Images, OwnValues, PLACE_ROWS, PLACE_ROWS_SQUARE, SETTLE, vertex_output},
    lod::{LOD_DRAW_BINDINGS, declare_subs},
};

/// How wide the images of words are, in texels of two words.
pub const PIECE_WIDTH: u32 = 4096;

/// How many texels a piece takes in its image.
pub const PIECE_TEXELS: u32 = 4;

/// How many sizes of grids there are: `1 << size` cells each.
pub const PIECE_SIZES: u32 = 2 * MAX_DETAIL_LEVEL + 1;

/// How many draws there are: one for each of the [`PIECE_SIZES`], and one for each of the
/// [`PIECE_GRIDS`].
pub const PIECE_DRAWS: u32 = PIECE_SIZES + PIECE_GRIDS;

/// How many grids small references are drawn with as a whole. More are hardly any better, and
/// each is a draw, also where it is empty: see the design of Godot in the book.
pub const PIECE_GRIDS: u32 = 5;

/// How many cells a reference which is drawn as a whole can have.
pub const REFERENCE_CELLS: u32 = 1 << 12;

/// How many cells next to each other share corners in the mesh for whole references, for each
/// of its parts: the steps a patch of such a reference can have. All parts have [`REFERENCE_CELLS`],
/// so the last strip may be cut short.
pub const REFERENCE_STRIPS: [u32; 9] = [1, 2, 3, 4, 5, 6, 8, 12, 16];

/// The mesh of the draws for whole references: cell and corner of each vertex, as `piece_vertex`
/// of a [`PieceShader`] takes them, and the indices, which go around with the clock.
pub fn reference_mesh() -> (Vec<[u32; 2]>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for steps in REFERENCE_STRIPS {
        for start in (0..REFERENCE_CELLS).step_by(steps as usize) {
            let long = steps.min(REFERENCE_CELLS - start);
            let first = vertices.len() as u32;
            // Two corners at each step, the last ones of the cell before.
            for step in 0..=long {
                let cell = start + step.min(long - 1);
                let end = u32::from(step == long) * 2;
                vertices.extend([[cell, end], [cell, end + 1]]);
            }
            let cells = (0..long).map(|cell| first + cell * 2);
            indices.extend(cells.flat_map(|at| [0, 2, 1, 1, 2, 3].map(|corner| at + corner)));
        }
    }
    (vertices, indices)
}

/// How many places are next to each other in their image.
pub const PLACES_ACROSS: u32 = PIECE_WIDTH / 4;

/// The words `cs_piece_draws` leaves for `cs_pieces`: where each bucket goes, then
/// its workgroups, from [`LOD_BUCKETS`] on, where the references to each grid go, and where all end.
pub const PIECE_WORK_WORDS: u64 = LOD_BUCKETS + 4 + PIECE_GRIDS as u64;

/// Reads a word of `words_image`.
pub(super) const WORDS_AT: &str = "fn words_at(at: u32) -> u32 {
    let texel = at / 2u;
    let halves = textureLoad(words_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    let half = select(halves.xy, halves.zw, (at & 1u) == 1u);
    return half.x | (half.y << 16u);
}
";

/// What draws a surface as fine as it appears where a draw reads neither buffers
/// nor what the prepass of a [`LodShader`](super::LodShader) leaves in them.
///
/// The prepass is the same, one view at a time. What it sorted is then handed over
/// by `hand_over`, with the bindings of the draw of a [`LodShader`](super::LodShader)
/// and three more: binding 11 the image of the pieces, 12 an indexed draw for each
/// of the [`PIECE_DRAWS`], of five words, and 13 [`PIECE_WORK_WORDS`]. Entry points:
/// `cs_piece_draws`, a single invocation, and `cs_pieces`, indirect from the end of
/// binding 13.
///
/// The drawable is a [placed](Drawable::placed) one, whose table of values is bound at
/// binding 4 of the prepass as ever.
///
/// Those of the [`PIECE_SIZES`] draw their instances with a grid of `1 << size` cells. A
/// reference which is small enough is one instance with all of its patches, see
/// [`Grids`](super::Grids), and those draws start in the part of their mesh whose cells
/// share corners along the longer side of a patch, see [`REFERENCE_STRIPS`].
///
/// The image has a first row and then [`PIECE_TEXELS`] for each instance. All images
/// are `rgba16uint`, [`PIECE_WIDTH`] wide, with two words in a texel.
///
/// `vertex` has functions only:
/// `piece_vertex(draw, piece, cell, corner) -> VertexOutput`, and what it calls.
/// They read `words_image`, an image of the words the elements are in, `piece_image`, and
/// `places_image`, `rgba32float` and as wide: four texels for each
/// [`Place`](super::Place), [`PLACES_ACROSS`] in a row, with the three rows of its world
/// and then its growth, which material it has, and the lower and the upper half of the
/// number its references are counted from.
#[derive(Debug, Clone)]
pub struct PieceShader {
    pub hand_over: String,
    pub vertex: String,
}

fn constants(out: &mut String) {
    let _ = writeln!(
        out,
        "const PIECE_WIDTH: u32 = {PIECE_WIDTH}u;
const PIECE_TEXELS: u32 = {PIECE_TEXELS}u;
const PIECE_SIZES: u32 = {PIECE_SIZES}u;
const PIECE_DRAWS: u32 = {PIECE_DRAWS}u;
const PIECE_GRIDS: u32 = {PIECE_GRIDS}u;
const REFERENCE_CELLS: u32 = {REFERENCE_CELLS}u;
// Behind the bits of which piece it is, and `LOD_MIRRORED`. A whole reference is no piece, and
// has the number of its patches there.
const PIECE_ACROSS_SHIFT: u32 = 25u;
const PIECE_ALONG_SHIFT: u32 = 28u;
const PIECE_PATCHES: u32 = 0xffffffu;
// Its reference is enlarged, and is to be `settled`.
const PIECE_SETTLES: u32 = 1u << 31u;

// Where the element of a piece is: the word its shape starts at, the one of the row of
// its reference or `NO_ROWS`, how many times its size that is drawn at, and which refer to it is
// of those in all places.
struct PieceSource {{
    shape: u32,
    row: u32,
    size: f32,
    reference: u32,
}}

// Two numbers of steps in a word. Whole ones stay as they are, so an edge which needs
// no finer grid does not get one.
fn piece_pack(steps: vec2<f32>) -> u32 {{
    let halves = vec2<u32>(round(steps * 256.0));
    return halves.x | (halves.y << 16u);
}}

fn piece_unpack(word: u32) -> vec2<f32> {{
    return vec2<f32>(vec2<u32>(word & 0xffffu, word >> 16u)) / 256.0;
}}
"
    );
}

/// Where the rows of the references which are drawn in pieces are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PieceRows {
    /// Among all values, in the image of their words.
    Values,
    /// In an image of the view, `rows_image`, which makes them itself, see
    /// [`scatter_pieces`](super::scatter_pieces).
    View,
}

/// Writes the shaders which hand a surface over and draw it, and checks them.
pub fn draw_pieces(drawable: &Drawable, rows: PieceRows) -> Result<PieceShader, ShaderError> {
    let drawable = &drawable.drawn();
    let ty = &drawable.ty;
    let shape = ty.prototype.filter(|_| drawable.placed);
    let Some(shape) = shape.filter(|_| drawable.topology == Topology::Surface) else {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only placed surfaces are drawn in pieces".into(),
        });
    };

    let mut hand_over = String::new();
    let out = &mut hand_over;
    let _ = writeln!(out, "// Generated to hand over pieces of `{}`.\n", ty.name);
    declare_subs(out, drawable);
    let _ = writeln!(out, "{LOD_DRAW_BINDINGS}");
    constants(out);
    let source = format!(
        "    let at = reference_at(index);
    let place = place_at(reference_args.places_offset, at / reference_args.rows_each);
    let value = placed_value(reference_args.values_offset, place.value);
    let reference = placed_reference(at);
    let row = value.rows + at % reference_args.rows_each * {row_words}u;
    let source = PieceSource(
        reference.start + index % reference_args.slots * {words}u,
        select(row, NO_ROWS, value.rows == NO_ROWS),
        reference_size(index),
        at,
    );
    let turned = dot(place.world[0].xyz, cross(place.world[1].xyz, place.world[2].xyz)) < 0.0;
    return PieceReference(source, (reference.end - reference.start) / {words}u, turned);",
        row_words = ty.words,
        words = shape.words,
    );
    let _ = writeln!(
        out,
        "const REFERENCE_STRIPS: array<u32, {}> = array<u32, {}>({});

// A patch of a reference, and of the reference how many patches it has and whether its place
// mirrors it.
struct PieceReference {{
    source: PieceSource,
    patches: u32,
    mirrored: bool,
}}

fn piece_source(index: u32) -> PieceReference {{\n{source}\n}}\n\n{}",
        REFERENCE_STRIPS.len(),
        REFERENCE_STRIPS.len(),
        REFERENCE_STRIPS.map(|steps| format!("{steps}u")).join(", "),
        include_str!("wgsl/pieces.wgsl"),
    );
    validate(ty.name, &hand_over)?;

    let mut vertex = String::new();
    let out = &mut vertex;
    let element = declare_subs(out, drawable);
    let _ = writeln!(out, "{LOD_DRAW_BINDINGS}");
    // What a material wants to know of a pixel is the same for all of them.
    let material = DrawMaterial {
        wgsl: "",
        settings: MaterialSettings::default(),
        values: 0,
        textures: 0,
        images: Images::Slots,
        own_values: OwnValues::Values,
        host: None,
    };
    vertex_output(out, drawable, element, false, Some(material));
    constants(out);
    let (numbered, rows_image) = match rows {
        PieceRows::Values => ("", ""),
        // Its row is another one in every frame.
        PieceRows::View => (
            "        number = reference.first;\n",
            "@group(0) @binding(17) var rows_image: texture_2d<u32>;

fn row_word(at: u32) -> u32 {
    let texel = at / 2u;
    let halves = textureLoad(rows_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    let half = select(halves.xy, halves.zw, (at & 1u) == 1u);
    return half.x | (half.y << 16u);
}
",
        ),
    };
    let words = |text: String| text.replace("words[", "words_at(").replace(']', ")");
    // The place comes last: before the words of the shape it makes the D3D12 driver of AMD
    // load those in groups of 5 instead of 8, and wait more often (`benchmarks/godot.md`).
    let read = format!(
        "    var transform = Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    var number = source.reference % rows_each;
    if (source.row != NO_ROWS) {{
        let row = source.row;
        let reference = {};
        transform = reference.transform;
{numbered}    }}
    transform.scale *= source.size;
    let base = source.shape + patch_index * {}u;
    let shape = {};
    let place = source.reference / rows_each;
    let texel = vec2<u32>(place % PLACES_ACROSS * 4u, place / PLACES_ACROSS);
    let world = place_rows(
        textureLoad(places_image, texel, 0),
        textureLoad(places_image, texel + vec2<u32>(1u, 0u), 0),
        textureLoad(places_image, texel + vec2<u32>(2u, 0u), 0),
    );
    let rest = textureLoad(places_image, texel + vec2<u32>(3u, 0u), 0);
    number += u32(rest.z) + (u32(rest.w) << 16u);
    return Placed(shape, transform, world, rest.x, number, u32(rest.y));",
        match rows {
            PieceRows::Values => words(read_element(ty, "words", "row")),
            PieceRows::View =>
                words(read_element(ty, "words", "row")).replace("words_at", "row_word"),
        },
        shape.words,
        words(read_element(shape, "words", "base")),
    );
    let _ = writeln!(
        out,
        "@group(0) @binding(14) var words_image: texture_2d<u32>;
@group(0) @binding(11) var piece_image: texture_2d<u32>;
@group(0) @binding(15) var places_image: texture_2d<f32>;

const PLACES_ACROSS: u32 = {PLACES_ACROSS}u;

{WORDS_AT}
{rows_image}
fn piece_texel(texel: u32) -> vec2<u32> {{
    let halves = textureLoad(piece_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    return halves.xz | (halves.yw << vec2<u32>(16u));
}}

fn piece_element(source: PieceSource, patch_index: u32, rows_each: u32) -> {element} {{
{read}
}}

{SETTLE}
{}",
        include_str!("wgsl/piece_vertex.wgsl")
    );
    let vertex = vertex.replace(PLACE_ROWS, PLACE_ROWS_SQUARE).replace(
        "fn world_normal(world: mat3x4<f32>",
        "fn world_normal(world: PlaceRows",
    );
    validate(ty.name, &vertex)?;
    Ok(PieceShader { hand_over, vertex })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a vertex is within its strip: how far along and on which side.
    fn place([cell, corner]: [u32; 2], long: u32) -> [i32; 2] {
        [(cell % long + (corner >> 1)) as i32, (corner & 1) as i32]
    }

    #[test]
    fn every_part_of_the_mesh_covers_each_cell_once() {
        let (vertices, indices) = reference_mesh();
        let parts = indices.chunks((REFERENCE_CELLS * 6) as usize);
        assert_eq!(parts.len(), REFERENCE_STRIPS.len());
        for (part, long) in parts.zip(REFERENCE_STRIPS) {
            for (cell, corners) in (0..).zip(part.as_chunks::<6>().0) {
                let corners = corners.map(|index| vertices[index as usize]);
                // Within a strip, which is where a patch goes on.
                assert!(corners.iter().all(|at| at[0] / long == cell / long));
                let places = corners.map(|corner| place(corner, long));
                let along = (cell % long) as i32;
                let all = [[along, 0], [along + 1, 0], [along, 1], [along + 1, 1]];
                assert!(all.iter().all(|corner| places.contains(corner)));
                // Both triangles go around the same way.
                for [a, b, c] in places.as_chunks::<3>().0 {
                    let (x, y) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
                    assert_eq!(x[0] * y[1] - x[1] * y[0], 1);
                }
            }
        }
    }
}
