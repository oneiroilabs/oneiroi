// The prepass: which pieces every patch is cut into, how fine each of them
// is drawn and whether it is seen at all, sorted into buckets of the same
// detail, so that what draws them only reads what was found here.
//
// It goes over all views of a type which read the same page at once:
// every step is one dispatch, with a workgroup along z for each view, and
// as many along x and y as the largest of them needs. Each view has its
// own arguments and buffers, an element of the binding arrays, and
// `lod_enter` makes those of its view the ones `args`, `lod_state` and the
// others stand for. Where there are no binding arrays, it goes over one
// view at a time, which has the bindings of the draw.

struct LodWords {
    words: array<u32>,
}

struct LodAtomicWords {
    words: array<atomic<u32>>,
}

@group(0) @binding(7) var<storage, read_write> lod_records: array<u32>;
@group(0) @binding(8) var<storage, read_write> lod_order: array<u32>;
@group(0) @binding(9) var<storage, read_write> lod_state: array<atomic<u32>>;
// How many workgroups each step takes, see `lod_dispatch_views`.
@group(0) @binding(10) var<storage, read_write> lod_views: array<atomic<u32>>;

var<private> lod_view: u32;

fn lod_enter(view: u32) {
    lod_view = view;
    LOD_ENTER
}

// How many patches got a record.
fn lod_patches_used() -> u32 {
    return min(atomicLoad(&lod_state[LOD_PATCHES_TAKEN]), args.capacity);
}

// The record of invocation `index` of `cs_sort`: first those of the patches
// which are looked at, and the extra pieces of those which are cut come
// behind the room there is for all of those.
fn lod_record_of(index: u32) -> u32 {
    let patches = lod_patches_used();
    return select(args.capacity + index - patches, index, index < patches);
}

fn lod_records_used() -> u32 {
    return lod_patches_used() + min(atomicLoad(&lod_state[LOD_SPLIT_TAKEN]), args.split_capacity);
}

// The draw batch patch `element` is drawn in, of its slice in the slice table, see
// `LOD_SLICE_WORDS`.
fn lod_draw_batch_of(element: u32) -> u32 {
    if (args.slices == 0u) {
        return 0u;
    }
    let table = (args.capacity + args.split_capacity) * LOD_RECORD_WORDS;
    // The last slice which starts at or before it.
    var low = 0u;
    var high = args.slices;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (lod_records[table + middle * LOD_SLICE_WORDS] <= element) {
            low = middle;
        } else {
            high = middle;
        }
    }
    return lod_records[table + low * LOD_SLICE_WORDS + 1u];
}

fn lod_write_sub(record: u32, element: u32, sub: u32) {
    let base = record * LOD_RECORD_WORDS;
    lod_records[base] = element;
    lod_records[base + 1u] = sub;
}

// Into how many pieces a side is cut which would like `wanted` steps: as
// few as hold that many, a power of two.
fn lod_cuts(wanted: f32) -> u32 {
    let max_steps = f32(1u << args.max_detail_level);
    let halvings = u32(ceil(log2(max(wanted / max_steps, 1.0))));
    return min(1u << min(halvings, 15u), args.max_split);
}

fn lod_log2(value: u32) -> u32 {
    return firstTrailingBit(value);
}

// Workgroups for `count` invocations which each take `per` of them,
// wrapped into rows, written to `at` of the state.
fn lod_dispatch(at: u32, count: u32, per: u32) {
    let workgroups = (count + per - 1u) / per;
    atomicStore(&lod_state[at], min(workgroups, WORKGROUPS_PER_ROW));
    atomicStore(&lod_state[at + 1u], (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW);
    atomicStore(&lod_state[at + 2u], 1u);
}

// The same for a step of all views, at `at` of `lod_views`: as many as the
// view which needs most, and one along z for every view up to this one.
fn lod_dispatch_views(at: u32, count: u32, per: u32) {
    let workgroups = (count + per - 1u) / per;
    atomicMax(&lod_views[at], min(workgroups, WORKGROUPS_PER_ROW));
    atomicMax(&lod_views[at + 1u], (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW);
    atomicMax(&lod_views[at + 2u], lod_view + 1u);
}

// Per view, before anything else: workgroups for every patch.
@compute @workgroup_size(1)
fn cs_split_args(@builtin(workgroup_id) workgroup_id: vec3<u32>) {
    lod_enter(workgroup_id.z);
    lod_dispatch_views(LOD_SPLIT_ARGS, element_count(), 64u);
}

// What the invocations of a workgroup of `cs_split` take together, so that
// each workgroup adds to the counters of the view only once: how many of
// their patches are looked at, how many are small, and where the records
// of the first and the places in the sorted list of the others start.
var<workgroup> split_looks: atomic<u32>;
var<workgroup> split_small: atomic<u32>;
var<workgroup> split_first: u32;
var<workgroup> split_place: u32;

// Whether a patch is drawn with a single step without looking at it. What
// is seen from one side only is looked at anyway while there is room for
// all of it: that leaves out what faces away.
fn lod_skips_look(index: u32) -> bool {
    let both_sides = all(args.eye == vec4<f32>(0.0));
    return args.slices == 0u
        && (both_sides || element_count() > args.capacity)
        && element_is_small(index);
}

// One invocation per patch: how many pieces it is cut into, a record for
// each of them. A patch of a reference known to be too small for more than one
// step has nothing to look for and gets no record: it goes right into the
// sorted list, whose first bucket is the one of a single step both ways.
// There are far more of those than of any other in a scene of many small
// references. Where the records run out, a patch goes there as well if it can
// be drawn with a single step at all.
@compute @workgroup_size(64)
fn cs_split(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(workgroup_id.z);
    let index = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    let present = index < element_count() && element_present(index);
    let small = present && lod_skips_look(index);
    let looked_at = present && !small;
    var slot = 0u;
    if (small) {
        slot = atomicAdd(&split_small, 1u);
    } else if (looked_at) {
        slot = atomicAdd(&split_looks, 1u);
    }
    workgroupBarrier();
    if (local.x == 0u) {
        let looks = atomicLoad(&split_looks);
        if (looks > 0u) {
            split_first = atomicAdd(&lod_state[LOD_PATCHES_TAKEN], looks);
        }
        let small = atomicLoad(&split_small);
        if (small > 0u) {
            split_place = lod_take_single(small);
        }
    }
    workgroupBarrier();
    var single = small;
    var place = split_place + slot;
    if (looked_at) {
        let record = split_first + slot;
        if (record < args.capacity) {
            lod_split(index, record);
        } else if (args.slices == 0u && element_has_single_step()) {
            single = true;
            place = lod_take_single(1u);
        }
    }
    if (single) {
        lod_order[place] = lod_single_entry(index);
    }
}

// What stands in the sorted list for a patch without a record. Which way it
// goes around is found here, once, and not by what draws it.
fn lod_single_entry(index: u32) -> u32 {
    let entry = index | LOD_SINGLE;
    // Both sides are drawn alike, whichever way they go around.
    if (all(args.eye == vec4<f32>(0.0))) {
        return entry;
    }
    let sub = lod_record_sub(entry);
    let along = sub_point(sub, vec2<f32>(0.75, 0.5)).position - sub_point(sub, vec2<f32>(0.25, 0.5)).position;
    let across = sub_point(sub, vec2<f32>(0.5, 0.75)).position - sub_point(sub, vec2<f32>(0.5, 0.25)).position;
    let mirrored = lod_mirrored(along, across, sub_point(sub, vec2<f32>(0.5)).normal);
    return select(entry, entry | LOD_SINGLE_MIRRORED, mirrored != (args.mirrored != 0u));
}

// Places in the sorted list for `count` patches with a single step and no
// record. Its first bucket starts at 0, so they are known before anything
// is sorted, and `cs_sort` goes on behind them.
fn lod_take_single(count: u32) -> u32 {
    atomicAdd(&lod_state[LOD_COUNTS], count);
    atomicAdd(&lod_state[LOD_TRIANGLES], count * 2u);
    return atomicAdd(&lod_state[LOD_CURSORS], count);
}

// The record of piece `k` of a patch: the first has the one of the
// patch, `own`, the others the extra ones from `first` on.
fn lod_split_record(own: u32, first: u32, k: u32) -> u32 {
    return select(args.capacity + first + k - 1u, own, k == 0u);
}

// Cuts patch `index`, whose first piece has record `own`.
fn lod_split(index: u32, own: u32) {
    var cuts = vec2<u32>(1u);
    LOD_SPLIT
    var count = cuts.x * cuts.y;
    var first = 0u;
    if (count > 1u) {
        first = atomicAdd(&lod_state[LOD_SPLIT_TAKEN], count - 1u);
        if (first + count - 1u > args.split_capacity) {
            // No room for all of them: the ones there is room for stay
            // empty, and the patch whole.
            for (var record = first; record < min(first + count - 1u, args.split_capacity); record++) {
                lod_write_sub(args.capacity + record, LOD_EMPTY, 0u);
            }
            cuts = vec2<u32>(1u);
            count = 1u;
        }
    }
    let cuts_log2 = (lod_log2(cuts.x) << 16u) | (lod_log2(cuts.y) << 20u);
    for (var k = 0u; k < count; k++) {
        lod_write_sub(lod_split_record(own, first, k), index, (k / cuts.y) | ((k % cuts.y) << 8u) | cuts_log2);
    }
}

// Once all patches are cut: workgroups for every record there is, to look at
// them, and to sort them.
@compute @workgroup_size(1)
fn cs_split_done(@builtin(workgroup_id) workgroup_id: vec3<u32>) {
    lod_enter(workgroup_id.z);
    let records = lod_records_used();
    atomicStore(&lod_state[LOD_LOOKED], records);
    lod_dispatch_views(LOD_LOOK_ARGS, records, LOOK_RECORDS);
    lod_dispatch_views(LOD_SORT_ARGS, records, 64u);
}

// `cs_look` takes `LOOK_RECORDS` records in a workgroup of 64, each with
// `LOOK_LANES` invocations: one for each point `lod_look` looks at, which
// are what takes long, and are evaluated side by side. A point on several
// lines is evaluated once, see `LOD_LOOK_POINTS`.
const LOOK_LANES: u32 = LOD_LOOK_POINTS;
const LOOK_RECORDS: u32 = 64u / LOOK_LANES;
const LOOK_INVOCATIONS: u32 = LOOK_RECORDS * LOOK_LANES;

// The steps from point to point, `LOOK_LINE_STEPS` on each line, of all
// lines of a record.
const LOOK_LINE_STEPS: u32 = LOD_LINE_POINTS - 1u;
const LOOK_STEPS: u32 = LOD_LINES * LOOK_LINE_STEPS;

// The piece of each record, read once by the first invocation of the
// record for all of them, and whether there is one.
var<workgroup> look_subs: array<Sub, LOOK_RECORDS>;
var<workgroup> look_present: array<u32, LOOK_RECORDS>;
// Where each of them is in `lod_records`.
var<workgroup> look_records: array<u32, LOOK_RECORDS>;
// Per point: where it is with its `lod_scale`, its normal, and the way the
// camera looks at it, both of length 1 or 0 where there is none. With the
// way is whether both are there, 1 or 0.
var<workgroup> look_positions: array<vec4<f32>, LOOK_INVOCATIONS>;
var<workgroup> look_normals: array<vec3<f32>, LOOK_INVOCATIONS>;
var<workgroup> look_directions: array<vec4<f32>, LOOK_INVOCATIONS>;
// Per step of the lines of each record: its length, in space and in pixels,
// and how far the line bends where it starts, see `lod_bend`.
var<workgroup> look_steps: array<vec3<f32>, LOOK_RECORDS * LOOK_STEPS>;
// Per line of each record: what `lod_edge_of` says of it.
var<workgroup> look_edges: array<vec4<f32>, LOOK_RECORDS * LOD_LINES>;
// Per record: whether it is mirrored, 1 or 0.
var<workgroup> look_mirrored: array<u32, LOOK_RECORDS>;
// Per record what all of its points, steps or quarters come together to:
// each adds itself where it is found. A loop over them would wait for one
// after the other to be read.
struct Looked {
    // The sides of what the camera sees all points are beyond, and
    // `LOOK_SURE` if all have a normal and a way.
    beyond: atomic<u32>,
    // The least of `LodFacing`, as `look_order` of it.
    away: atomic<i32>,
    bend: atomic<i32>,
    sweep: atomic<i32>,
    // The most `lod_twist` finds, its bits: they are in the same order as
    // the numbers from 0 on.
    twist: atomic<u32>,
}
var<workgroup> looked: array<Looked, LOOK_RECORDS>;

const LOOK_SURE: u32 = 32u;

// Numbers which are in the same order as `x`, and back.
fn look_order(x: f32) -> i32 {
    let bits = bitcast<i32>(x);
    return bits ^ ((bits >> 31u) & 0x7fffffff);
}

fn look_ordered(order: i32) -> f32 {
    return bitcast<f32>(order ^ ((order >> 31u) & 0x7fffffff));
}

// The invocations from `LOOK_TWISTS` on find how twisted the quarters are,
// and `LOOK_MIRRORED` whether the piece is mirrored, while those before add
// up the lines.
const LOOK_TWISTS: u32 = LOD_LINES;
const LOOK_MIRRORED: u32 = LOOK_TWISTS + 4u;

// Per record: how fine its piece is drawn, and whether it is seen at all.
// A piece which is gets counted in its bucket, unless it faces away from
// the camera. What `lod_look` finds, in four steps side by side: an
// invocation for each point, then one for every two steps between them,
// then one for each line, which adds up its steps in the order `lod_look`
// does, and one for each quarter, then the first of the record takes all of
// it together. Nothing holds all points at once, so nothing has to wait in
// scratch memory.
@compute @workgroup_size(64)
fn cs_look(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(workgroup_id.z);
    let slot = local.x / LOOK_LANES;
    let lane = local.x % LOOK_LANES;
    let first = slot * LOOK_LANES;
    // The last invocations are of no record.
    let taking_part = slot < LOOK_RECORDS;
    let index = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * LOOK_RECORDS + slot;
    if (taking_part && lane == 0u) {
        let record = lod_record_of(index);
        let present = index < atomicLoad(&lod_state[LOD_LOOKED]) && lod_records[record * LOD_RECORD_WORDS] != LOD_EMPTY;
        look_present[slot] = u32(present);
        if (present) {
            look_subs[slot] = lod_record_sub(record);
            look_records[slot] = record;
            atomicStore(&looked[slot].beyond, 31u | LOOK_SURE);
            atomicStore(&looked[slot].away, look_order(1.0));
            atomicStore(&looked[slot].bend, look_order(1.0));
            atomicStore(&looked[slot].sweep, look_order(1.0));
            atomicStore(&looked[slot].twist, 0u);
        }
    }
    workgroupBarrier();
    let present = taking_part && look_present[min(slot, LOOK_RECORDS - 1u)] != 0u;
    if (present) {
        let point = sub_point(look_subs[slot], lod_look_point(lane));
        let looking = lod_looking(point.position);
        let clip = lod_clip(point.position);
        var normal = vec3<f32>(0.0);
        if (dot(point.normal, point.normal) >= 1e-12) {
            normal = normalize(point.normal);
        }
        var direction = vec4<f32>(0.0);
        var beyond = lod_beyond(clip);
        if (any(normal != vec3<f32>(0.0)) && dot(looking, looking) >= 1e-12) {
            direction = vec4<f32>(normalize(looking), 1.0);
            beyond |= LOOK_SURE;
            atomicMin(&looked[slot].away, look_order(dot(normal, direction.xyz)));
        }
        atomicAnd(&looked[slot].beyond, beyond);
        look_positions[local.x] = vec4<f32>(point.position, lod_scale(clip));
        look_normals[local.x] = normal;
        look_directions[local.x] = direction;
    }
    workgroupBarrier();
    if (present && lane < LOOK_STEPS / 2u) {
        for (var at = lane; at < LOOK_STEPS; at += LOOK_STEPS / 2u) {
            let line = at / LOOK_LINE_STEPS;
            let step = at % LOOK_LINE_STEPS;
            // All are read whether they are needed or not, so that they are
            // all read at once.
            let start = first + lod_look_point_of(line, max(step, 1u) - 1u);
            let before = first + lod_look_point_of(line, step);
            let after = first + lod_look_point_of(line, step + 1u);
            let at_start = look_positions[start];
            let at_before = look_positions[before];
            let at_after = look_positions[after];
            let directions = array<vec4<f32>, 2>(look_directions[before], look_directions[after]);
            let normals = array<vec3<f32>, 2>(look_normals[before], look_normals[after]);
            let long = distance(at_before.xyz, at_after.xyz);
            look_steps[slot * LOOK_STEPS + at] = vec3<f32>(
                long,
                long * max(at_before.w, at_after.w),
                // The first step has no bend where it starts.
                select(0.0, lod_bend(at_start, at_before, at_after), step > 0u),
            );
            // Both have a normal, and the camera is at neither.
            if (directions[0].w * directions[1].w != 0.0) {
                atomicMin(&looked[slot].bend, look_order(dot(normals[1], normals[0])));
                atomicMin(&looked[slot].sweep, look_order(dot(directions[1].xyz, directions[0].xyz)));
            }
        }
    }
    workgroupBarrier();
    if (present && lane < LOD_LINES) {
        let at = slot * LOOK_STEPS + lane * LOOK_LINE_STEPS;
        // `LOOK_LINE_STEPS` of them, added up in the order `lod_look` does.
        let steps = array<vec3<f32>, LOOK_LINE_STEPS>(
            look_steps[at],
            look_steps[at + 1u],
            look_steps[at + 2u],
            look_steps[at + 3u],
        );
        let long = steps[0].xy + steps[1].xy + steps[2].xy + steps[3].xy;
        let off = lod_most_bend(lod_most_bend(steps[1].z, steps[1].z, steps[2].z), steps[2].z, steps[3].z);
        look_edges[slot * LOD_LINES + lane] = lod_edge_of(
            look_positions[first + lod_look_point_of(lane, 0u)].xyz,
            look_positions[first + lod_look_point_of(lane, LOOK_LINE_STEPS)].xyz,
            long.x,
            long.y,
            off,
        );
    } else if (present && lane < LOOK_MIRRORED) {
        // A quarter of the piece, between the lines along it, 0, 4 and 1.
        let quarter = lane - LOOK_TWISTS;
        let step = (quarter & 1u) * 2u;
        let near = select(0u, 4u, quarter >= 2u);
        let far = select(4u, 1u, quarter >= 2u);
        let twist = lod_twist(
            look_positions[first + lod_look_point_of(near, step)],
            look_positions[first + lod_look_point_of(far, step)],
            look_positions[first + lod_look_point_of(near, step + 2u)],
            look_positions[first + lod_look_point_of(far, step + 2u)],
        );
        atomicMax(&looked[slot].twist, bitcast<u32>(twist));
    } else if (present && lane == LOOK_MIRRORED) {
        // The way the lines through the middle lead there.
        look_mirrored[slot] = u32(lod_mirrored(
            look_positions[first + lod_look_point_of(4u, 3u)].xyz - look_positions[first + lod_look_point_of(4u, 1u)].xyz,
            look_positions[first + lod_look_point_of(5u, 3u)].xyz - look_positions[first + lod_look_point_of(5u, 1u)].xyz,
            look_normals[first + lod_look_point_of(4u, 2u)],
        ));
    }
    workgroupBarrier();
    if (!present || lane != 0u) {
        return;
    }
    let beyond = atomicLoad(&looked[slot].beyond);
    var facing = lod_facing_start();
    facing.away = look_ordered(atomicLoad(&looked[slot].away));
    facing.bend = look_ordered(atomicLoad(&looked[slot].bend));
    facing.sweep = look_ordered(atomicLoad(&looked[slot].sweep));
    facing.unsure = (beyond & LOOK_SURE) == 0u;
    let edges = slot * LOD_LINES;
    let lines = array<vec4<f32>, LOD_LINES>(
        look_edges[edges],
        look_edges[edges + 1u],
        look_edges[edges + 2u],
        look_edges[edges + 3u],
        look_edges[edges + 4u],
        look_edges[edges + 5u],
    );
    let twist = bitcast<f32>(atomicLoad(&looked[slot].twist));
    let mirrored = look_mirrored[slot] != 0u;
    let look = lod_look_of(lines, twist, beyond & 31u, facing);
    let base = look_records[slot] * LOD_RECORD_WORDS;
    let drawn_in = lod_draw_batch_of(lod_records[base]);
    let block = drawn_in * LOD_DRAW_BATCH_WORDS;
    var bucket = LOD_NO_BUCKET;
    if (!look.hidden) {
        let inside = lod_inside(look.lod);
        let detail_levels = min(vec2<u32>(lod_detail_level(inside.x), lod_detail_level(inside.y)), vec2<u32>(args.max_detail_level));
        let triangles = (1u << detail_levels.x) * (1u << detail_levels.y) * 2u;
        if (look.turned_away) {
            atomicAdd(&lod_state[LOD_TURNED_AWAY], triangles);
        }
        // Coloured by which way they face, the pieces which face away are
        // drawn too, so that what is turned away can be seen.
        if (!look.turned_away || args.debug == LodColors_Facing) {
            let detail_bucket = detail_levels.x * (LOD_MAX_DETAIL_LEVEL + 1u) + detail_levels.y;
            atomicAdd(&lod_state[block + LOD_COUNTS + detail_bucket], 1u);
            atomicAdd(&lod_state[LOD_TRIANGLES], triangles);
            bucket = drawn_in * LOD_BUCKETS + detail_bucket;
        }
    }
    if (mirrored != (args.mirrored != 0u)) {
        lod_records[base + 1u] |= LOD_MIRRORED;
    }
    let lod = look.lod;
    lod_records[base + 2u] = bitcast<u32>(lod.along.x);
    lod_records[base + 3u] = bitcast<u32>(lod.along.y);
    lod_records[base + 4u] = bitcast<u32>(lod.across.x);
    lod_records[base + 5u] = bitcast<u32>(lod.across.y);
    lod_records[base + 6u] = bitcast<u32>(lod.inside.x);
    lod_records[base + 7u] = bitcast<u32>(lod.inside.y);
    lod_records[base + 8u] = bucket;
}

// Where the triangles of a bucket of `detail_levels` start among those of all buckets, see
// `lod_indices`: behind those with fewer steps along, and as many but fewer across.
fn lod_first_index(detail_levels: vec2<u32>) -> u32 {
    let steps = vec2<u32>(1u) << detail_levels;
    return 6u * ((steps.x - 1u) * ((2u << LOD_MAX_DETAIL_LEVEL) - 1u) + steps.x * (steps.y - 1u));
}

// The same for its corners, see `lod_corners`, among every pair of detail levels up to
// `most`: a detail level has a corner more than it has steps.
fn lod_first_corner(detail_levels: vec2<u32>, most: u32) -> u32 {
    let steps = vec2<u32>(1u) << detail_levels;
    let before = steps - 1u + detail_levels;
    return before.x * ((2u << most) + most) + (steps.x + 1u) * before.y;
}

// Where each bucket of a draw batch starts in the sorted list, a draw for each,
// and the mesh shaders for all of them: a workgroup for every draw batch, along
// x, and in it an invocation for every bucket, which adds up those before
// it. The draw batches are sorted one after the other: each starts behind all
// records of the draw batches before it.
var<workgroup> bucket_sums: array<vec3<u32>, 64>;

@compute @workgroup_size(64)
fn cs_buckets(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_index) bucket: u32) {
    lod_enter(workgroup_id.z);
    // The dispatch has as many workgroups as the view with most draw batches: the others
    // only take part in the barriers.
    let taking_part = workgroup_id.x < max(args.draw_batches, 1u);
    let block = workgroup_id.x * LOD_DRAW_BATCH_WORDS;
    var own = vec3<u32>(0u);
    if (taking_part && bucket < LOD_BUCKETS) {
        let detail_levels = lod_bucket_detail_levels(bucket);
        // How many records it gets, how many mesh shaders draw it, and how many
        // records the same bucket of the draw batches before has.
        let count = atomicLoad(&lod_state[block + LOD_COUNTS + bucket]);
        var before = 0u;
        for (var other = 0u; other < workgroup_id.x; other++) {
            before += atomicLoad(&lod_state[other * LOD_DRAW_BATCH_WORDS + LOD_COUNTS + bucket]);
        }
        own = vec3<u32>(count, lod_mesh_groups(detail_levels, count), before);
    }
    // What all buckets up to this one add up to, in steps which double.
    bucket_sums[bucket] = own;
    workgroupBarrier();
    for (var reach = 1u; reach < 64u; reach <<= 1u) {
        var sum = bucket_sums[bucket];
        if (bucket >= reach) {
            sum += bucket_sums[bucket - reach];
        }
        workgroupBarrier();
        bucket_sums[bucket] = sum;
        workgroupBarrier();
    }
    let total = bucket_sums[63u];
    if (taking_part && bucket < LOD_BUCKETS) {
        let before = bucket_sums[bucket] - own;
        atomicStore(&lod_state[block + LOD_BASES + bucket], total.z + before.x);
        atomicStore(&lod_state[block + LOD_MESH_FIRST + bucket], before.y);
        let draw = block + LOD_DRAW_ARGS + bucket * LOD_DRAW_WORDS;
        let detail_levels = lod_bucket_detail_levels(bucket);
        atomicStore(&lod_state[draw], 6u << (detail_levels.x + detail_levels.y));
        atomicStore(&lod_state[draw + 1u], own.x);
        atomicStore(&lod_state[draw + 2u], lod_first_index(detail_levels));
        atomicStore(&lod_state[draw + 3u], lod_first_corner(detail_levels, LOD_MAX_DETAIL_LEVEL));
        atomicStore(&lod_state[draw + 4u], 0u);
    }
    if (taking_part && bucket < LOD_GRIDS) {
        // The references drawn with a grid: they are of the first draw batch, as references
        // have no other.
        let steps = grid_steps(bucket);
        let cells = steps.x * steps.y;
        // Steps are powers of two.
        let detail_levels = firstTrailingBit(steps);
        // Those of every grid before have as many corners as this one.
        let every = lod_first_corner(vec2<u32>(LOD_GRID_MAX_DETAIL_LEVEL + 1u, 0u), LOD_GRID_MAX_DETAIL_LEVEL);
        let corners = lod_first_corner(vec2<u32>(LOD_MAX_DETAIL_LEVEL + 1u, 0u), LOD_MAX_DETAIL_LEVEL);
        var patches = grid_patches(bucket);
        if (workgroup_id.x > 0u) {
            patches.y = 0u;
        }
        let draw = block + LOD_DRAW_ARGS + (LOD_BUCKETS + bucket) * LOD_DRAW_WORDS;
        atomicStore(&lod_state[draw], cells * 6u);
        atomicStore(&lod_state[draw + 1u], patches.y);
        atomicStore(&lod_state[draw + 2u], lod_first_index(detail_levels));
        let first = lod_first_corner(detail_levels, LOD_GRID_MAX_DETAIL_LEVEL);
        atomicStore(&lod_state[draw + 3u], corners + bucket * every + first);
        atomicStore(&lod_state[draw + 4u], 0u);
        atomicStore(&lod_state[block + LOD_GRID_FIRST + bucket], patches.x);
        atomicAdd(&lod_state[LOD_TRIANGLES], patches.y * cells * 2u);
        atomicAdd(&lod_state[LOD_TOTAL], patches.y);
    }
    if (taking_part && bucket == 0u) {
        atomicAdd(&lod_state[LOD_TOTAL], total.x);
        atomicStore(&lod_state[block + LOD_MESH_FIRST + LOD_BUCKETS], total.y);
        lod_dispatch(block + LOD_MESH_ARGS, total.y, 1u);
        let quads = workgroup_id.x == 0u && grid_is_quads(0u);
        lod_dispatch(block + LOD_QUAD_ARGS, select(0u, grid_patches(0u).y, quads), 64u);
    }
}

// One invocation per record: sorted into its bucket.
@compute @workgroup_size(64)
fn cs_sort(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(workgroup_id.z);
    let index = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    if (index >= lod_records_used()) {
        return;
    }
    let record = lod_record_of(index);
    let base = record * LOD_RECORD_WORDS;
    if (lod_records[base] == LOD_EMPTY) {
        return;
    }
    let key = lod_records[base + 8u];
    if (key == LOD_NO_BUCKET) {
        return;
    }
    let block = (key / LOD_BUCKETS) * LOD_DRAW_BATCH_WORDS;
    let bucket = key % LOD_BUCKETS;
    let slot = atomicLoad(&lod_state[block + LOD_BASES + bucket])
        + atomicAdd(&lod_state[block + LOD_CURSORS + bucket], 1u);
    lod_order[slot] = record;
}
