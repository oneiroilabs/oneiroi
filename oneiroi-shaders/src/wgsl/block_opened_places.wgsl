// The places of a view as a `Place` each, for draws of values in many places: they find a
// reference in one of those as they do anyway, and know nothing of blocks.

// From the word `args.opened_at` on a place each, and behind room for `args.opened` of
// them the unit each is of.
@group(0) @binding(7) var<storage, read_write> opened: array<u32>;
// The places once more, for draws which can only read images: as in `places_image` of
// `draw_pieces`.
@group(0) @binding(8) var opened_image: texture_storage_2d<rgba32float, write>;

// Places which are in no others are in a single one, which changes nothing.
fn outer_place(outer: u32) -> Similarity {
    if (args.outer_offset == NO_OUTER) {
        return Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    }
    return row_at(args.outer_offset + outer * ROW_WORDS).transform;
}

fn opened_store(at: u32, texel: u32, value: vec4<f32>) {
    let base = args.opened_at + at * PLACE_WORDS + texel * 4u;
    for (var i = 0u; i < 4u; i++) {
        opened[base + i] = bitcast<u32>(value[i]);
    }
    opened_place(at, texel, value);
}

fn opened_place(at: u32, texel: u32, value: vec4<f32>) {
    let corner = vec2<u32>(at % PLACES_ACROSS * 4u, at / PLACES_ACROSS);
    textureStore(opened_image, corner + vec2<u32>(texel, 0u), value);
}

// Puts a place for `unit` where the draw of the view finds it. It has room for as many as
// references stay, and each of these units has one, unless a block is so large that not all of
// its references could be numbered.
fn unit_entry(unit: u32) -> u32 {
    let outer = unit / args.inner_units;
    let within = unit - outer * args.inner_units;
    let inner = within / args.sections.count;
    let place = place_at(outer, inner);
    let at = atomicAdd(&work.opened, 1u);
    if (at >= args.opened) {
        return NO_ENTRY;
    }
    let x = quat_rotate(place.rotation, vec3<f32>(place.scale, 0.0, 0.0));
    let y = quat_rotate(place.rotation, vec3<f32>(0.0, place.scale, 0.0));
    let z = quat_rotate(place.rotation, vec3<f32>(0.0, 0.0, place.scale));
    opened_store(at, 0u, vec4<f32>(x.x, y.x, z.x, place.offset.x));
    opened_store(at, 1u, vec4<f32>(x.y, y.y, z.y, place.offset.y));
    opened_store(at, 2u, vec4<f32>(x.z, y.z, z.z, place.offset.z));
    let base = args.opened_at + at * PLACE_WORDS;
    // Some room for rounding. Which value it is: there is only one.
    let growth = abs(place.scale) * 1.0001;
    opened[base + 12u] = bitcast<u32>(growth);
    opened[base + 13u] = 0u;
    opened[args.opened_at + args.opened * PLACE_WORDS + at] = unit;
    // The number of the first of its references among all, which stays the same wherever this
    // place goes. In halves, as an image of floats may not keep all bits of a word.
    let first = (outer * args.inner + inner) * args.rows;
    opened_place(at, 3u, vec4<f32>(growth, 0.0, f32(first & 0xffffu), f32(first >> 16u)));
    return at;
}

fn unit_of(entry: u32) -> Unit {
    let unit = opened[args.opened_at + args.opened * PLACE_WORDS + entry];
    let outer = unit / args.inner_units;
    let within = unit - outer * args.inner_units;
    let inner = within / args.sections.count;
    let section = within - inner * args.sections.count;
    return Unit(unit, section, entry, place_at(outer, inner));
}
