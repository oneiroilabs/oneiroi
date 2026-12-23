struct CopyArgs {
    // The word the first row starts at, in `copy_rows`.
    rows_offset: u32,
    rows: u32,
    // The word the offsets of the groups of the shape start at, and how
    // many there are. None at all are a single group of everything.
    groups_offset: u32,
    groups: u32,
    // How many words the shape has, and elements its longest group.
    words: u32,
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
    // How many words the offsets of the groups count at a time.
    group_words: u32,
    // From the start of one group to that of the next, in offsets.
    group_step: u32,
}

@group(0) @binding(3) var<storage, read> copy_rows: array<u32>;
@group(0) @binding(4) var<storage, read> copy_groups: array<u32>;
@group(0) @binding(5) var<uniform> copy_args: CopyArgs;
// How many copies are visible, and then for each its row and how many times
// its size it is drawn at: see `cull`, which made it before.
@group(0) @binding(6) var<storage, read> visible_copies: array<u32>;

fn copy_place(t: Similarity, p: vec3<f32>) -> vec3<f32> {
    return quat_rotate(t.rotation, p) * t.scale + t.offset;
}

// The words of the shape between which the elements of a group are.
fn copy_group_start(group: u32) -> u32 {
    if (copy_args.groups == 0u) {
        return 0u;
    }
    let start = copy_groups[copy_args.groups_offset + group * copy_args.group_step];
    return min(start * copy_args.group_words, copy_args.words);
}

fn copy_group_end(group: u32) -> u32 {
    if (copy_args.groups == 0u) {
        return copy_args.words;
    }
    let end = copy_groups[copy_args.groups_offset + group * copy_args.group_step + 1u];
    return min(end * copy_args.group_words, copy_args.words);
}
