//! Lines for a host whose materials read images only, like Godot.

use std::fmt::Write;

use oneiroi_core::{
    node::{Drawable, Topology},
    wgsl::{ROTATE_WGSL, ShaderError, declare, read_element, validate},
};

use super::pieces::{PIECE_WIDTH, WORDS_AT};

/// Writes what draws `drawable`, the copies of a line, and checks it: functions only, among
/// them
///
/// `line_vertex(value: LineValue, index: u32, u: f32) -> vec4<f32>`,
///
/// where element `index` of all copies is at `u`, with `w = 0` if there is none: groups may
/// differ in how many they have. It works all of it out of the elements, which are in
/// `words_image` like those of [pieces](super::draw_pieces), so nothing has to run before a
/// draw. `LineValue` has five words:
///
/// - the ones the elements, the rows of the copies and the offsets of the groups start at,
///   [`NO_LINE_ROWS`] for what is no copies, or not in groups,
/// - how many elements the longest group has, and how many there are in all.
pub fn draw_lines(drawable: &Drawable) -> Result<String, ShaderError> {
    let ty = &drawable.ty;
    let shape = ty.prototype.filter(|_| drawable.scatter.is_none());
    let Some(shape) = shape.filter(|_| drawable.topology == Topology::Line) else {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only lines and copies of them which are made already are drawn so".into(),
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

{WORDS_AT}
{}

struct LineValue {{
    shape: u32,
    rows: u32,
    groups: u32,
    slots: u32,
    elements: u32,
}}

fn line_vertex(value: LineValue, index: u32, u: f32) -> vec4<f32> {{
    var at = index;
    var end = value.elements;
    var transform = Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    if (value.rows != NO_ROWS) {{
        let row = value.rows + index / value.slots * {row_words}u;
        let copy = {row};
        transform = copy.transform;
        at = index % value.slots;
        if (value.groups != NO_ROWS) {{
            at += words_at(value.groups + copy.group);
            end = min(end, words_at(value.groups + copy.group + 1u));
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
