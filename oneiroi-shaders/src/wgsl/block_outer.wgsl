// The units of places which are in places themselves, see `blocks.wgsl`: a row for each
// outer place and one for each inner one, which is in all of the outer ones. Only what is
// seen is put together. The inner units next to each other are looked at 64 at a time.
//
// 1. `cs_outer` finds which 64 inner units can be seen in which outer place.
// 2. `cs_open` finds the units among those, instead of `cs_units`.
//
// The units of which copies stay get a row of their own for this view, in `opened`, with
// the rows of the block behind all of those. So a draw reads two rows for each copy,
// like for any other places.

@group(0) @binding(7) var<storage, read_write> opened: array<u32>;

@compute @workgroup_size(64)
fn cs_outer(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let index = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (index >= args.outer * args.inner_groups) {
        return;
    }
    let outer = index / args.inner_groups;
    let group = index - outer * args.inner_groups;
    let place = row_at(args.outer_offset + outer * ROW_WORDS).transform;
    let around = clusters[args.clusters + args.chunks.count + group];
    let seen = cluster_seen(cluster_at(around, place));
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
        return;
    }
    let at = atomicAdd(&work.outer_seen, 1u);
    if (at < args.outer_room) {
        work.list[args.outer_list + at] = index;
        atomicAdd(&work.outer_units, min(args.inner_units - group * 64u, 64u));
        ask_for(at + 1u);
    }
}

// The part of the units with small copies which are listed, where there may be more than
// the list has room for. The others are those of which a copy stays last.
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
    let far = row_at(args.outer_offset + outer * ROW_WORDS).transform;
    let near = row_at(args.places_offset + inner * ROW_WORDS).transform;
    return similarity_then(far, near);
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
    let outer = index / args.inner_groups;
    let within = (index - outer * args.inner_groups) * 64u + lane;
    if (within >= args.inner_units) {
        return;
    }
    let inner = within / args.chunks.count;
    let chunk = within - inner * args.chunks.count;
    let seen = cluster_seen(cluster_at(clusters[args.clusters + chunk], place_at(outer, inner)));
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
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
    work.list[at * 2u] = unit;
    work.list[at * 2u + 1u] = bitcast<u32>(seen.pixels);
    atomicAdd(&work.bins[bin], 1u);
}

// Puts a row for `unit` where the draw of the view finds it. It has room for as many as
// copies stay, and each of these units has one.
fn unit_entry(unit: u32) -> u32 {
    let outer = unit / args.inner_units;
    let within = unit - outer * args.inner_units;
    let inner = within / args.chunks.count;
    let place = place_at(outer, inner);
    let at = atomicAdd(&work.opened, 1u);
    let base = at * ROW_WORDS;
    opened[base] = bitcast<u32>(place.rotation.x);
    opened[base + 1u] = bitcast<u32>(place.rotation.y);
    opened[base + 2u] = bitcast<u32>(place.rotation.z);
    opened[base + 3u] = bitcast<u32>(place.rotation.w);
    opened[base + 4u] = bitcast<u32>(place.offset.x);
    opened[base + 5u] = bitcast<u32>(place.offset.y);
    opened[base + 6u] = bitcast<u32>(place.offset.z);
    opened[base + 7u] = bitcast<u32>(place.scale);
    // The group of a place means nothing otherwise, and its `first` is the number of the
    // first of its copies among all, which stays the same wherever this row goes.
    opened[base + 8u] = unit;
    opened[base + 9u] = (outer * args.inner + inner) * args.rows;
    return at;
}

fn unit_of(entry: u32) -> Unit {
    let base = entry * ROW_WORDS;
    let place = Similarity(
        bitcast<vec4<f32>>(vec4<u32>(opened[base], opened[base + 1u], opened[base + 2u], opened[base + 3u])),
        bitcast<vec3<f32>>(vec3<u32>(opened[base + 4u], opened[base + 5u], opened[base + 6u])),
        bitcast<f32>(opened[base + 7u]),
    );
    let unit = opened[base + 8u];
    return Unit(unit, unit % args.chunks.count, entry, place);
}
