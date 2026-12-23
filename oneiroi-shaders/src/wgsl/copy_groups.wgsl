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
