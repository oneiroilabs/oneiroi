//! Lines for a host whose materials read images only, like Godot.

use std::fmt::Write;

use oneiroi_core::{
    node::{Drawable, Topology},
    wgsl::{ROTATE_WGSL, SIMILARITY_WGSL, ShaderError, declare, read_element, validate},
};

use super::pieces::{PIECE_WIDTH, WORDS_AT};

/// Writes what draws `drawable`, the references to a line, and checks it: functions only, among
/// them
///
/// `line_vertex(value: LineValue, index: u32, u: f32) -> vec4<f32>`,
///
/// where element `index` of all references is at `u`, with `w = 0` if there is none: groups may
/// differ in how many they have. It works all of it out of the elements, which are in
/// `words_image` like those of [pieces](super::draw_pieces), so nothing has to run before a
/// draw. `LineValue` has these words:
///
/// - the ones the elements, the rows of the references and the offsets of the groups start at,
///   [`NO_LINE_ROWS`] for what is no references, or not in groups,
/// - how many elements the longest group has, and how many there are in all,
/// - of references which are [places of a block](oneiroi_core::types::ReferenceTotal::places) how many
///   rows the block has, which `rows` are those of then, and 0 of others,
/// - the word its places start at and how many there are, and the one those start at which
///   all of them are in, [`NO_LINE_ROWS`] if they are in none.
pub fn draw_lines(drawable: &Drawable) -> Result<String, ShaderError> {
    let ty = &drawable.ty;
    let shape = ty.prototype.filter(|_| drawable.scatter.is_none());
    let Some(shape) = shape.filter(|_| drawable.topology == Topology::Line) else {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only lines and references to them which are made already are drawn so".into(),
        });
    };
    let mut wgsl = String::new();
    let out = &mut wgsl;
    let _ = writeln!(out, "// Generated to draw `{}`.\n\n{ROTATE_WGSL}", ty.name);
    let mut declared = Vec::new();
    declare(out, &mut declared, shape);
    declare(out, &mut declared, ty);
    let words = |text: String| text.replace("words[", "words_at(").replace(']', ")");
    let _ = writeln!(
        out,
        "@group(0) @binding(14) var words_image: texture_2d<u32>;

const PIECE_WIDTH: u32 = {PIECE_WIDTH}u;
const NO_ROWS: u32 = {NO_LINE_ROWS}u;

{SIMILARITY_WGSL}

{WORDS_AT}
{}

struct LineValue {{
    shape: u32,
    rows: u32,
    groups: u32,
    slots: u32,
    elements: u32,
    block: u32,
    places: u32,
    inner: u32,
    outer: u32,
}}

fn line_row(at: u32) -> {row_ty} {{
    let row = at;
    return {row};
}}

fn line_vertex(value: LineValue, index: u32, u: f32) -> vec4<f32> {{
    var at = index;
    var end = value.elements;
    var transform = Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    if (value.rows != NO_ROWS) {{
        var which = index / value.slots;
        var place = 0u;
        if (value.block != 0u) {{
            place = which / value.block;
            which = which % value.block;
        }}
        let reference = line_row(value.rows + which * {row_words}u);
        transform = reference.transform;
        if (value.block != 0u) {{
            let inner = line_row(value.places + place % value.inner * {row_words}u);
            transform = similarity_then(inner.transform, transform);
            if (value.outer != NO_ROWS) {{
                let outer = line_row(value.outer + place / value.inner * {row_words}u);
                transform = similarity_then(outer.transform, transform);
            }}
        }}
        at = index % value.slots;
        if (value.groups != NO_ROWS) {{
            at += words_at(value.groups + reference.group);
            end = min(end, words_at(value.groups + reference.group + 1u));
        }}
    }}
    if (at >= end) {{
        return vec4<f32>(0.0);
    }}
    let base = value.shape + at * {shape_words}u;
    let position = line_point({shape}, u);
    return vec4<f32>(quat_rotate(transform.rotation, position) * transform.scale + transform.offset, 1.0);
}}",
        drawable.wgsl.trim(),
        row_ty = ty.wgsl,
        row_words = ty.words,
        row = words(read_element(ty, "words", "row")),
        shape_words = shape.words,
        shape = words(read_element(shape, "words", "base")),
    );
    validate(ty.name, &wgsl)?;
    Ok(wgsl)
}

/// Where a value has no rows, or no groups, see [`draw_lines`].
pub const NO_LINE_ROWS: u32 = u32::MAX;
