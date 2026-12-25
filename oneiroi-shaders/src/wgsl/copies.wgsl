struct CopyArgs {
    // The grids of steps small copies are drawn with, steps along in the lower
    // half of each and across in the upper one. Then whether triangles go around
    // the other way than those.
    grids: array<vec4<u32>, 2>,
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
    // the values start at, and how many copies each place has room for. Of copies which
    // are places of a block: where those start, in `copy_rows`, and the rows of the block.
    places_offset: u32,
    values_offset: u32,
    rows_each: u32,
    // Whether every group has as many elements as the longest.
    full: u32,
    // One divided by `rows_each`, see `share_of`.
    share: f32,
    // Whether the first of the grids is a single quad for each copy instead, see
    // `quad.wgsl`, and where all of it is looked at from.
    quads: u32,
    eye: vec4<f32>,
    // The middle of the shape, around which a copy is enlarged.
    middle: vec4<f32>,
}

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

// Where a copy is once it is `size` times as large. Its middle stays where it is: around
// its origin, what is far from that would move away, like a chimney from its house.
fn copy_enlarged(t: Similarity, size: f32) -> Similarity {
    let middle = quat_rotate(t.rotation, copy_args.middle.xyz) * t.scale;
    return Similarity(t.rotation, t.offset + middle * (1.0 - size), t.scale * size);
}
