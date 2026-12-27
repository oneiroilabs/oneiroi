// The units of places which are kept as rows, see `blocks.wgsl`.

@compute @workgroup_size(64)
fn cs_units(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let unit = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (unit >= args.units || nothing_hidden()) {
        return;
    }
    let at_place = unit / args.sections.count;
    let section = unit - at_place * args.sections.count;
    let place = row_at(args.places_offset + at_place * ROW_WORDS);
    let seen = cluster_seen(cluster_at(clusters[args.clusters + section], place.transform));
    // The last references which stay are drawn at most so many times as large.
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
        count_hidden_units(lane, 1u, seen.pixels);
        return;
    }
    list_unit(atomicAdd(&work.units, 1u), unit, seen.pixels);
    atomicAdd(&work.bins[bin_of(seen.pixels)], 1u);
}

// All units are looked at.
fn part_listed(bin: u32) -> f32 {
    return 1.0;
}

// What the packets of a unit know it by.
fn unit_entry(unit: u32) -> u32 {
    return unit;
}

fn unit_of(entry: u32) -> Unit {
    let at_place = entry / args.sections.count;
    let section = entry - at_place * args.sections.count;
    let place = row_at(args.places_offset + at_place * ROW_WORDS).transform;
    return Unit(entry, section, at_place, place);
}
