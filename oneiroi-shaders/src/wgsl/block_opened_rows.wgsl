// The places of a view as rows, like any others. The rows of the block are behind all of
// those, so a draw reads two rows for each reference.

@group(0) @binding(7) var<storage, read_write> opened: array<u32>;

fn outer_place(outer: u32) -> Similarity {
    return row_at(args.outer_offset + outer * ROW_WORDS).transform;
}

// Puts a row for `unit` where the draw of the view finds it. It has room for as many as
// references stay, and each of these units has one.
fn unit_entry(unit: u32) -> u32 {
    let outer = unit / args.inner_units;
    let within = unit - outer * args.inner_units;
    let inner = within / args.sections.count;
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
    // first of its references among all, which stays the same wherever this row goes.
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
    return Unit(unit, unit % args.sections.count, entry, place);
}
