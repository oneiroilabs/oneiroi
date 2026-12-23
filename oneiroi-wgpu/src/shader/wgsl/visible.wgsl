// The lists of visible copies: first those whose patches are looked at, then one
// for each grid of steps small copies are drawn with, see `Grids`. Which copies
// go where is only known once all are culled, so nothing says where a list could
// start. But two of them fill the same buffer from both ends and never meet, as
// each copy is in one list, and four fill two such buffers one behind the other,
// each with `rows` places. What is drawn finds a list without any gap in it.

// Which list a copy goes to of which `radius` around `center` is a sphere, `size`
// times as large as its shape: 0 if its patches have to be looked at. Those which
// reach far beside what the camera sees are, since that leaves out what is there.
fn visible_list(center: vec3<f32>, radius: f32, size: f32) -> u32 {
    let m = args.view_projection;
    let clip = m * vec4<f32>(center, 1.0);
    let x = length(matrix_row(m, 0u).xyz);
    let y = length(matrix_row(m, 1u).xyz);
    let nearest = clip.w - radius * length(matrix_row(m, 3u).xyz);
    let beside = abs(clip.xy) + radius * vec2<f32>(x, y);
    if (nearest <= 1e-4 || any(beside > vec2<f32>(1.5 * nearest))) {
        return 0u;
    }
    // Pixels for a unit of the shape where it is nearest, with room for rounding.
    let scale = size * y * 0.5 * args.viewport.y / nearest * 1.001;
    // From few steps to many, so each grid which is not enough counts as one.
    let short = dot(vec3<u32>(vec3<f32>(scale) > args.grid_scales), vec3<u32>(1u));
    return select(short + 1u, 0u, short == 3u);
}

// Takes the next place in `list`. Each counter has an atomic of its own: where all
// threads of a wave add to the same one, the driver adds once for all of them, which
// it can't where each thread picks one.
fn visible_take(list: u32) -> u32 {
    switch list {
        case 0u: { return atomicAdd(&visible[0], 1u); }
        case 1u: { return atomicAdd(&visible[1], 1u); }
        case 2u: { return atomicAdd(&visible[2], 1u); }
        default: { return atomicAdd(&visible[3], 1u); }
    }
}

// Puts the copy of `row` into `wanted`, drawn at `size` times its size. Where there
// is no room to look at more, it is drawn with the finest grid instead: that is only
// done where there is one.
fn visible_add(row: u32, size: f32, wanted: u32, rows: u32) {
    var list = wanted;
    var count = visible_take(list);
    if (list == 0u && count >= args.most_looked_at) {
        list = 3u;
        count = visible_take(list);
    }
    // Lists 0 and 1 share the first buffer, 2 and 3 the second.
    let half = (list >> 1u) * rows;
    let place = half + select(count, rows - 1u - count, (list & 1u) == 1u);
    atomicStore(&visible[VISIBLE_HEADER + place * 2u], row);
    atomicStore(&visible[VISIBLE_HEADER + 1u + place * 2u], bitcast<u32>(size));
}

// How many copies there are to look at.
fn visible_looked_at() -> u32 {
    return min(atomicLoad(&visible[0]), args.most_looked_at);
}
