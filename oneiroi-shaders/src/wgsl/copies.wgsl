struct CopyArgs {
    // The grids of steps small copies are drawn with, steps along in the lower
    // half of each and across in the upper one. Then whether triangles go around
    // the other way than those.
    grids: vec3<u32>,
    grids_mirrored: u32,
    // The word the first row starts at, in `copy_rows`.
    rows_offset: u32,
    rows: u32,
    // The word the offsets of the groups of the shape start at, and how
    // many there are. None at all are a single group of everything.
    groups_offset: u32,
    groups: u32,
    // How many elements the shape has, and its longest group.
    elements: u32,
    slots: u32,
    // How far from its origin the shape reaches, and how far it is off
    // when each of its patches is drawn with a single step, both at scale
    // 1: less than 0 where some patch takes more however small it is. Then
    // how long the longest line is which its detail is found along.
    reach: f32,
    single_step_error: f32,
    longest_line: f32,
    // Whether `first` of a row is the number of its copy.
    numbered: u32,
    // Of values in many places, see `places.wgsl`: the words the places and
    // the values start at, and how many copies each place has room for.
    places_offset: u32,
    values_offset: u32,
    rows_each: u32,
    // Whether every group has as many elements as the longest.
    full: u32,
    // How the smallest copies are drawn, see `quad.wgsl`: the middle of the shape and
    // half its length, the way it is longest and half its width, 0 if they are not.
    quad_center: vec4<f32>,
    quad_axis: vec4<f32>,
    // Where the camera is, also where what faces away is drawn.
    quad_eye: vec4<f32>,
    // Normals of points of the shape, and which patch and where on it.
    quad_points: array<vec4<u32>, QUAD_POINTS>,
    // Which of those are seen from where, 16 bits for each of 9 by 9 directions.
    quad_visible: array<vec4<u32>, 11>,
}

const QUAD_POINTS: u32 = 16u;

@group(0) @binding(3) var<storage, read> copy_rows: array<u32>;
@group(0) @binding(4) var<storage, read> copy_groups: array<u32>;
@group(0) @binding(5) var<uniform> copy_args: CopyArgs;
// How many copies are in each list, and then for each its row and how many times
// its size it is drawn at: see `visible.wgsl`, which made it before.
@group(0) @binding(6) var<storage, read> visible_copies: array<u32>;

fn copy_place(t: Similarity, p: vec3<f32>) -> vec3<f32> {
    return quat_rotate(t.rotation, p) * t.scale + t.offset;
}

// The row of the copy of element `index`.
fn copy_at(index: u32) -> u32 {
    return visible_copies[VISIBLE_HEADER + index / copy_args.slots * 2u];
}

// How many times its size that copy is drawn at.
fn copy_size(index: u32) -> f32 {
    return bitcast<f32>(visible_copies[VISIBLE_HEADER + 1u + index / copy_args.slots * 2u]);
}
