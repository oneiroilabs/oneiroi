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

// Which list a copy goes to and at how many times its size it is drawn, where
// `list` is `NOT_VISIBLE` for one which is not drawn.
struct Visible {
    list: u32,
    size: f32,
}

const VISIBLE_LISTS: u32 = 4u;
const NOT_VISIBLE: u32 = VISIBLE_LISTS;

// How many places a workgroup takes in each list, and which is its first. All of
// them are taken at once: when each thread did it for itself, they waited for each
// other most of the time.
var<workgroup> visible_taken: array<atomic<u32>, VISIBLE_LISTS>;
var<workgroup> visible_first: array<u32, VISIBLE_LISTS>;

// Takes `count` places in `list` and returns the first. Every thread of a workgroup
// has to call it, once, also those with nothing for any list.
fn visible_take(lane: u32, list: u32, count: u32) -> u32 {
    var within = 0u;
    if (list < VISIBLE_LISTS) {
        within = atomicAdd(&visible_taken[list], count);
    }
    workgroupBarrier();
    if (lane < VISIBLE_LISTS) {
        let taken = atomicLoad(&visible_taken[lane]);
        if (taken > 0u) {
            visible_first[lane] = atomicAdd(&visible[lane], taken);
        }
    }
    workgroupBarrier();
    return visible_first[min(list, VISIBLE_LISTS - 1u)] + within;
}

// Puts the copy of `row` where `taken` in the list of `wanted` is. Where there is no
// room to look at more, it is drawn with the finest grid instead: that is only done
// where there is one.
fn visible_put(row: u32, wanted: Visible, taken: u32, rows: u32) {
    var list = wanted.list;
    var count = taken;
    if (list == 0u && count >= args.most_looked_at) {
        list = 3u;
        count = atomicAdd(&visible[3], 1u);
    }
    // Lists 0 and 1 share the first buffer, 2 and 3 the second.
    let half = (list >> 1u) * rows;
    let place = half + select(count, rows - 1u - count, (list & 1u) == 1u);
    atomicStore(&visible[VISIBLE_HEADER + place * 2u], row);
    atomicStore(&visible[VISIBLE_HEADER + 1u + place * 2u], bitcast<u32>(wanted.size));
}

// How many copies there are to look at.
fn visible_looked_at() -> u32 {
    return min(atomicLoad(&visible[0]), args.most_looked_at);
}
