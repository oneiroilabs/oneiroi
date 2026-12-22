struct CopyArgs {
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
    // Whether the view made the rows, in another order every frame.
    scattered: u32,
}

@group(0) @binding(3) var<storage, read> copy_rows: array<u32>;
@group(0) @binding(4) var<storage, read> copy_groups: array<u32>;
@group(0) @binding(5) var<uniform> copy_args: CopyArgs;
// How many copies are visible, and then which rows they are: see
// `cull`, which made it before.
@group(0) @binding(6) var<storage, read> visible_copies: array<u32>;

fn copy_place(t: Similarity, p: vec3<f32>) -> vec3<f32> {
    return quat_rotate(t.rotation, p) * t.scale + t.offset;
}

fn copy_group_start(group: u32) -> u32 {
    if (copy_args.groups == 0u) {
        return 0u;
    }
    return min(copy_groups[copy_args.groups_offset + group], copy_args.elements);
}

fn copy_group_end(group: u32) -> u32 {
    if (copy_args.groups == 0u) {
        return copy_args.elements;
    }
    return min(copy_groups[copy_args.groups_offset + group + 1u], copy_args.elements);
}
