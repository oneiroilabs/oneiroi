// The units of places which are in places themselves, see `blocks.wgsl`: a row for each
// outer place and one for each inner one, which is in all of the outer ones. Only what is
// seen is put together. The inner units next to each other are looked at 64 at a time.
//
// 1. `cs_outer` finds which 64 inner units can be seen in which outer place.
// 2. `cs_open` finds the units among those, instead of `cs_units`.
//
// The units of which references stay get a place of their own for this view, in `opened`: see
// `unit_entry`.

@compute @workgroup_size(64)
fn cs_outer(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let index = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (index >= args.outer * args.inner_clusters) {
        return;
    }
    let outer = index / args.inner_clusters;
    let cluster = index - outer * args.inner_clusters;
    let place = outer_place(outer);
    let around = clusters[args.clusters + args.sections.count + cluster];
    let seen = cluster_seen(cluster_at(around, place));
    let units = min(args.inner_units - cluster * 64u, 64u);
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
        count_hidden_units(lane, units, seen.pixels);
        return;
    }
    let at = atomicAdd(&work.outer_seen, 1u);
    if (at < args.outer_room) {
        work.list[args.outer_list + at] = index;
        atomicAdd(&work.outer_units, units);
        ask_for(at + 1u);
    }
}

// The part of the units with small references which are listed, where there may be more than
// the list has room for. The others are those of which a reference stays last.
fn part_listed(bin: u32) -> f32 {
    if (bin >= bin_of(args.thin_pixels)) {
        return 1.0;
    }
    let most = atomicLoad(&work.outer_units);
    if (most <= args.units) {
        return 1.0;
    }
    // Some room for the ones which are always listed, and for chance.
    return min(f32(args.units) * 0.9 / f32(most), 1.0);
}

fn place_at(outer: u32, inner: u32) -> Similarity {
    let near = row_at(args.places_offset + inner * ROW_WORDS).transform;
    return similarity_then(outer_place(outer), near);
}

@compute @workgroup_size(64)
fn cs_open(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let entry = id.x + id.y * WORKGROUPS_PER_ROW;
    if (entry >= min(atomicLoad(&work.outer_seen), args.outer_room)) {
        return;
    }
    let index = work.list[args.outer_list + entry];
    let outer = index / args.inner_clusters;
    let within = (index - outer * args.inner_clusters) * 64u + lane;
    if (within >= args.inner_units) {
        return;
    }
    let inner = within / args.sections.count;
    let section = within - inner * args.sections.count;
    let seen = cluster_seen(cluster_at(clusters[args.clusters + section], place_at(outer, inner)));
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
        count_hidden_units(lane, 1u, seen.pixels);
        return;
    }
    let unit = outer * args.inner_units + within;
    let bin = bin_of(seen.pixels);
    if (offset_of(unit) >= part_listed(bin)) {
        return;
    }
    let at = atomicAdd(&work.units, 1u);
    if (at >= args.units) {
        return;
    }
    list_unit(at, unit, seen.pixels);
    atomicAdd(&work.bins[bin], 1u);
}
