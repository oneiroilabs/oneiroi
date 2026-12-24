//! Surfaces for a host whose materials read images only, like Godot.

use std::fmt::Write;

use oneiroi_core::{
    material::MaterialSettings,
    node::{Drawable, Topology},
    wgsl::{ShaderError, read_element, validate},
};

use super::{
    LOD_BUCKETS, MAX_LOD_LEVEL,
    draw::{DrawMaterial, Images, Looks, vertex_output},
    lod::{LOD_DRAW_BINDINGS, declare_subs},
};

/// How wide the images of words are, in texels of two words.
pub const PIECE_WIDTH: u32 = 4096;

/// How many texels a piece takes in its image.
pub const PIECE_TEXELS: u32 = 4;

/// How many sizes of grids there are: `1 << size` cells each.
pub const PIECE_SIZES: u32 = 2 * MAX_LOD_LEVEL + 1;

/// The words `cs_piece_draws` leaves for `cs_pieces`: where each bucket goes, then
/// its workgroups, from [`LOD_BUCKETS`] on.
pub const PIECE_WORK_WORDS: u64 = LOD_BUCKETS + 3;

/// What draws a surface as fine as it appears where a draw reads neither buffers
/// nor what the prepass of a [`LodShader`](super::LodShader) leaves in them.
///
/// The prepass is the same, one view at a time. What it sorted is then handed over
/// by `hand_over`, with the bindings of the draw of a [`LodShader`](super::LodShader)
/// and three more: binding 11 the image of the pieces, 12 an indexed draw for each
/// of the [`PIECE_SIZES`], of five words, and 13 [`PIECE_WORK_WORDS`]. Entry points:
/// `cs_piece_draws`, a single invocation, and `cs_pieces`, indirect from the end of
/// binding 13.
///
/// The image has a first row and then [`PIECE_TEXELS`] for each piece. All images
/// are `rgba16uint`, [`PIECE_WIDTH`] wide, with two words in a texel.
///
/// `vertex` has functions only:
/// `piece_vertex(size, piece, cell, corner) -> VertexOutput`, and what it calls.
/// They read `words_image`, an image of the words the elements are in, and
/// `piece_image`.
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
// Behind the bits of which piece it is, and `LOD_MIRRORED`.
const PIECE_ACROSS_SHIFT: u32 = 25u;

// Where the element of a piece is: the word its shape starts at, for a copy the one
// of its row and how many times its size it is drawn at, and the number of the copy.
struct PieceSource {{
    shape: u32,
    row: u32,
    size: f32,
    number: u32,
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

/// Writes the shaders which hand a surface over and draw it, and checks them.
pub fn draw_pieces(drawable: &Drawable) -> Result<PieceShader, ShaderError> {
    let drawable = &drawable.drawn();
    let ty = &drawable.ty;
    if drawable.topology != Topology::Surface || drawable.placed {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only surfaces and their copies are drawn in pieces".into(),
        });
    }

    let mut hand_over = String::new();
    let out = &mut hand_over;
    let _ = writeln!(out, "// Generated to hand over pieces of `{}`.\n", ty.name);
    declare_subs(out, drawable);
    let _ = writeln!(out, "{LOD_DRAW_BINDINGS}");
    constants(out);
    let source = match ty.prototype {
        None => format!(
            "    return PieceSource(args.offset + index * {}u, 0u, 1.0, 0u);",
            ty.words
        ),
        Some(shape) => format!(
            "    let at = copy_at(index);
    let row = copy_row(at);
    let element = copy_group_start(row.group) + index % copy_args.slots;
    let number = select(at, row.first, copy_args.numbered != 0u);
    return PieceSource(args.offset + element * {}u, copy_args.rows_offset + at * {}u, copy_size(index), number);",
            shape.words, ty.words
        ),
    };
    let _ = writeln!(
        out,
        "fn piece_source(index: u32) -> PieceSource {{\n{source}\n}}\n\n{}",
        include_str!("wgsl/pieces.wgsl")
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
        constants: 0,
        textures: 0,
        images: Images::Slots,
        looks: Looks::Same,
        host: None,
    };
    vertex_output(out, drawable, element, false, Some(material));
    constants(out);
    let words = |text: String| text.replace("words[", "words_at(").replace(']', ")");
    let read = match ty.prototype {
        None => format!(
            "    let base = source.shape;\n    return {};",
            words(read_element(ty, "words", "base"))
        ),
        Some(shape) => format!(
            "    let row = source.row;
    var transform = {};
    let base = source.shape;
    transform.transform.scale *= source.size;
    return Placed({}, transform.transform, source.number);",
            words(read_element(ty, "words", "row")),
            words(read_element(shape, "words", "base")),
        ),
    };
    let _ = writeln!(
        out,
        "@group(0) @binding(14) var words_image: texture_2d<u32>;
@group(0) @binding(11) var piece_image: texture_2d<u32>;

fn words_at(at: u32) -> u32 {{
    let texel = at / 2u;
    let halves = textureLoad(words_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    let half = select(halves.xy, halves.zw, (at & 1u) == 1u);
    return half.x | (half.y << 16u);
}}

fn piece_texel(texel: u32) -> vec2<u32> {{
    let halves = textureLoad(piece_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    return halves.xz | (halves.yw << vec2<u32>(16u));
}}

fn piece_element(source: PieceSource) -> {element} {{
{read}
}}

{}",
        include_str!("wgsl/piece_vertex.wgsl")
    );
    validate(ty.name, &vertex)?;
    Ok(PieceShader { hand_over, vertex })
}
