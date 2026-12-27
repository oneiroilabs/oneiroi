struct ReferenceArgs {
    // The grids of steps small references are drawn with, steps along in the lower
    // half of each and across in the upper one. Then whether triangles go around
    // the other way than those.
    grids: array<vec4<u32>, 2>,
    grids_mirrored: u32,
    // The word the first row starts at, in `reference_rows`.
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
    // Whether `first` of a row is the number of its reference.
    numbered: u32,
    // Of values in many places, see `places.wgsl`: the words the places and
    // the values start at, and how many references each place has room for. Of references which
    // are places of a block: where those start, in `reference_rows`, and the rows of the block.
    places_offset: u32,
    values_offset: u32,
    rows_each: u32,
    // Whether every group has as many elements as the longest.
    full: u32,
    // One divided by `rows_each`, see `share_of`.
    share: f32,
    // Whether the first of the grids is a single quad for each reference instead, see
    // `quad.wgsl`, and where all of it is looked at from.
    quads: u32,
    // Whether the back of the shape is not drawn, for those quads.
    one_sided: u32,
    // Whether enlarged references are `settled`, see `settle.wgsl`.
    settles: u32,
    eye: vec4<f32>,
    // The middle of the shape, around which a reference is enlarged.
    middle: vec4<f32>,
}

@group(0) @binding(3) var<storage, read> reference_rows: array<u32>;
@group(0) @binding(4) var<storage, read> reference_groups: array<u32>;
@group(0) @binding(5) var<uniform> reference_args: ReferenceArgs;
// How many references are in each list, and then for each its row and how many times
// its size it is drawn at: see `visible.wgsl`, which made it before.
@group(0) @binding(6) var<storage, read> visible_references: array<u32>;

fn reference_place(t: Similarity, p: vec3<f32>) -> vec3<f32> {
    return quat_rotate(t.rotation, p) * t.scale + t.offset;
}

// The row of the reference to element `index`.
fn reference_at(index: u32) -> u32 {
    return visible_references[VISIBLE_HEADER + index / reference_args.slots * 2u];
}

// How many times its size that reference is drawn at.
fn reference_size(index: u32) -> f32 {
    return bitcast<f32>(visible_references[VISIBLE_HEADER + 1u + index / reference_args.slots * 2u]);
}

// How far to move a shape before it is made `size` times as large, so that its middle
// stays where it is: around its origin, what is far from that would move away, like a
// chimney from its house.
fn reference_shift(size: f32) -> vec3<f32> {
    return reference_args.middle.xyz * (1.0 / size - 1.0);
}
