fn reference_group_start(group: u32) -> u32 {
    if (reference_args.groups == 0u) {
        return 0u;
    }
    return min(reference_groups[reference_args.groups_offset + group], reference_args.elements);
}

fn reference_group_end(group: u32) -> u32 {
    if (reference_args.groups == 0u) {
        return reference_args.elements;
    }
    return min(reference_groups[reference_args.groups_offset + group + 1u], reference_args.elements);
}
