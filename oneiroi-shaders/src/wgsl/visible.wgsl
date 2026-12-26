// The lists of visible references: first those whose patches are looked at, then one
// for each grid of steps small references are drawn with, see `Grids`. Which references
// go where is only known once all are culled, so nothing says where a list could
// start. But two of them fill the same buffer from both ends and never meet, as
// each reference is in one list, and the next two fill another such buffer behind it, each
// with `rows` places. What is drawn finds a list without any gap in it.

// Which list a reference goes to of which `radius` around its center is a sphere, `size`
// times as large as its shape: 0 if its patches have to be looked at. Those which
// reach far beside what the camera sees are, since that leaves out what is there.
// `at` is the `sight_of` its center, or `(0, 0, away)` for what casts shadows.
fn visible_list(at: vec3<f32>, radius: f32, size: f32) -> u32 {
    let nearest = at.z - radius * args.sight.lengths.z;
    let beside = abs(at.xy) + radius * args.sight.lengths.xy;
    if (nearest <= 1e-4 || any(beside > vec2<f32>(1.5 * nearest))) {
        return 0u;
    }
    // Pixels for a unit of the shape where it is nearest, with room for rounding.
    let scale = size * args.sight.lengths.y * 0.5 * args.viewport.y / nearest * 1.001;
    // From few steps to many, so each grid which is not enough counts as one.
    // Where there are fewer the last one is there again, so none is enough or one of them is.
    let few = dot(vec4<u32>(vec4<f32>(scale) > args.grid_scales[0]), vec4<u32>(1u));
    let short = few + dot(vec4<u32>(vec4<f32>(scale) > args.grid_scales[1]), vec4<u32>(1u));
    return select(short + 1u, 0u, short == 8u);
}

// Which list a reference goes to and at how many times its size it is drawn, where
// `list` is `NOT_VISIBLE` for one which is not drawn.
struct Visible {
    list: u32,
    size: f32,
}

const VISIBLE_LISTS: u32 = VISIBLE_HEADER;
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

// Puts the reference to `row` where `taken` in the list of `wanted` is. Where there is no
// room to look at more, it is drawn with the finest grid instead: that is only done
// where there is one.
fn visible_put(row: u32, wanted: Visible, taken: u32, rows: u32) {
    var list = wanted.list;
    var count = taken;
    if (list == 0u && count >= args.most_looked_at) {
        list = args.finest_list;
        count = atomicAdd(&visible[list], 1u);
    }
    // Lists 0 and 1 share the first buffer, 2 and 3 the second, and so on.
    let half = (list >> 1u) * rows;
    let place = half + select(count, rows - 1u - count, (list & 1u) == 1u);
    atomicStore(&visible[VISIBLE_HEADER + place * 2u], row);
    atomicStore(&visible[VISIBLE_HEADER + 1u + place * 2u], bitcast<u32>(wanted.size));
}

// How many references there are to look at.
fn visible_looked_at() -> u32 {
    return min(atomicLoad(&visible[0]), args.most_looked_at);
}
