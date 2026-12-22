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

// The record of invocation `index` of `cs_scatter`: every
// patch has one of its own, and the extra pieces of those which are cut
// come behind all of those.
fn lod_record_of(index: u32) -> u32 {
    let pieces = piece_count();
    if (index < pieces) {
        return index;
    }
    return args.capacity + index - pieces;
}

fn lod_records_used() -> u32 {
    return piece_count() + min(atomicLoad(&lod_state[LOD_EXTRA]), args.extra);
}

// The group patch `piece` is drawn in, of its run in the run table, see
// `LOD_RUN_WORDS`.
fn lod_group_of(piece: u32) -> u32 {
    if (args.runs == 0u) {
        return 0u;
    }
    let table = (args.capacity + args.extra) * LOD_RECORD_WORDS;
    // The last run which starts at or before it.
    var low = 0u;
    var high = args.runs;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (lod_records[table + middle * LOD_RUN_WORDS] <= piece) {
            low = middle;
        } else {
            high = middle;
        }
    }
    return lod_records[table + low * LOD_RUN_WORDS + 1u];
}

fn lod_write_sub(record: u32, piece: u32, sub: u32) {
    let base = record * LOD_RECORD_WORDS;
    lod_records[base] = piece;
    lod_records[base + 1u] = sub;
}

// Into how many pieces a side is cut which would like `wanted` steps: as
// few as hold that many, a power of two.
fn lod_cuts(wanted: f32) -> u32 {
    let most = f32(1u << args.max_level);
    let level = u32(ceil(log2(max(wanted / most, 1.0))));
    return min(1u << min(level, 15u), args.max_split);
}

fn lod_log2(value: u32) -> u32 {
    return firstTrailingBit(value);
}

// Workgroups for `count` invocations which each take `per` of them,
// folded, written to `at` of the state.
fn lod_dispatch(at: u32, count: u32, per: u32) {
    let groups = (count + per - 1u) / per;
    atomicStore(&lod_state[at], min(groups, FOLD));
    atomicStore(&lod_state[at + 1u], (groups + FOLD - 1u) / FOLD);
    atomicStore(&lod_state[at + 2u], 1u);
}

// The same for a step of all views, at `at` of `lod_views`: as many as the
// view which needs most, and one along z for every view up to this one.
fn lod_dispatch_views(at: u32, count: u32, per: u32) {
    let groups = (count + per - 1u) / per;
    atomicMax(&lod_views[at], min(groups, FOLD));
    atomicMax(&lod_views[at + 1u], (groups + FOLD - 1u) / FOLD);
    atomicMax(&lod_views[at + 2u], lod_view + 1u);
}

// Per view, before anything else: workgroups for every patch.
@compute @workgroup_size(1)
fn cs_split_args(@builtin(workgroup_id) group: vec3<u32>) {
    lod_enter(group.z);
    lod_dispatch_views(LOD_SPLIT_ARGS, piece_count(), 64u);
}

// What the invocations of a workgroup of `cs_split` take together, so that
// each workgroup adds to the counters of the view only once: how many of
// their records are left to look at, how many are small, and where the
// ones to look at start in the list.
var<workgroup> split_looks: atomic<u32>;
var<workgroup> split_small: atomic<u32>;
var<workgroup> split_first: u32;

// One invocation per patch: how many pieces it is cut into, a record for
// each of them. The records to look at are listed in `lod_order`, which
// `cs_scatter` fills only after all of them were looked at. A patch of an
// instance known to be too small for more than one step has nothing to
// look for: its record is done here, as `cs_look` would have.
@compute @workgroup_size(64)
fn cs_split(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(group.z);
    let index = (group.x + group.y * FOLD) * 64u + local.x;
    // How many records to look at, and where the ones after the first are.
    var count = 0u;
    var first = 0u;
    if (index < piece_count()) {
        if (!piece_present(index)) {
            lod_write_sub(index, LOD_EMPTY, 0u);
        } else if (args.runs == 0u && piece_is_small(index)) {
            lod_write_sub(index, index, 0u);
            let base = index * LOD_RECORD_WORDS;
            for (var word = 2u; word < 8u; word++) {
                lod_records[base + word] = bitcast<u32>(1.0);
            }
            // The first bucket is the one of a single step both ways.
            lod_records[base + 8u] = 0u;
            atomicAdd(&split_small, 1u);
        } else {
            let split = lod_split(index);
            count = split.x;
            first = split.y;
        }
    }
    var slot = 0u;
    if (count > 0u) {
        slot = atomicAdd(&split_looks, count);
    }
    workgroupBarrier();
    if (local.x == 0u) {
        let looks = atomicLoad(&split_looks);
        if (looks > 0u) {
            split_first = atomicAdd(&lod_state[LOD_LOOKED], looks);
        }
        let small = atomicLoad(&split_small);
        if (small > 0u) {
            atomicAdd(&lod_state[LOD_COUNTS], small);
            atomicAdd(&lod_state[LOD_TRIANGLES], small * 2u);
        }
    }
    workgroupBarrier();
    slot += split_first;
    for (var k = 0u; k < count; k++) {
        lod_order[slot + k] = lod_split_record(index, first, k);
    }
}

// The record of piece `k` of patch `index`: the first has the one of the
// patch, the others the extra ones from `first` on.
fn lod_split_record(index: u32, first: u32, k: u32) -> u32 {
    return select(args.capacity + first + k - 1u, index, k == 0u);
}

// Cuts patch `index`: into how many pieces, and the first extra record.
fn lod_split(index: u32) -> vec2<u32> {
    var cuts = vec2<u32>(1u);
    LOD_SPLIT
    var count = cuts.x * cuts.y;
    var first = 0u;
    if (count > 1u) {
        first = atomicAdd(&lod_state[LOD_EXTRA], count - 1u);
        if (first + count - 1u > args.extra) {
            // No room for all of them: the ones there is room for stay
            // empty, and the patch whole.
            for (var extra = first; extra < min(first + count - 1u, args.extra); extra++) {
                lod_write_sub(args.capacity + extra, LOD_EMPTY, 0u);
            }
            cuts = vec2<u32>(1u);
            count = 1u;
        }
    }
    let levels = (lod_log2(cuts.x) << 16u) | (lod_log2(cuts.y) << 20u);
    for (var k = 0u; k < count; k++) {
        lod_write_sub(lod_split_record(index, first, k), index, (k / cuts.y) | ((k % cuts.y) << 8u) | levels);
    }
    return vec2<u32>(count, first);
}

// Once all patches are cut: workgroups for the listed records, to look at
// them, and for every record there is, to sort them.
@compute @workgroup_size(1)
fn cs_split_done(@builtin(workgroup_id) group: vec3<u32>) {
    lod_enter(group.z);
    lod_dispatch_views(LOD_LOOK_ARGS, atomicLoad(&lod_state[LOD_LOOKED]), LOOK_RECORDS);
    lod_dispatch_views(LOD_SCATTER_ARGS, lod_records_used(), 64u);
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
// Per point: where it is with its `lod_scale`, its normal and the way the
// camera looks at it, both of length 1 or 0 where there is none, how much
// it faces away, 1 where it says nothing of that, and the sides of what the
// camera sees it is beyond, with `LOOK_UNSURE` where it says nothing.
var<workgroup> look_positions: array<vec4<f32>, LOOK_INVOCATIONS>;
var<workgroup> look_normals: array<vec3<f32>, LOOK_INVOCATIONS>;
var<workgroup> look_ways: array<vec3<f32>, LOOK_INVOCATIONS>;
var<workgroup> look_away: array<f32, LOOK_INVOCATIONS>;
var<workgroup> look_beyond: array<u32, LOOK_INVOCATIONS>;
// Per step of the lines of each record: its length, how far the line
// bends where it starts, see `lod_bend`, and the cosines of how far the
// normal and the way the camera looks turn over it, 1 where either end
// says nothing of that. And how long it is in pixels.
var<workgroup> look_steps: array<vec4<f32>, LOOK_RECORDS * LOOK_STEPS>;
var<workgroup> look_step_pixels: array<f32, LOOK_RECORDS * LOOK_STEPS>;
// Per line of each record: what `lod_edge_of` says of it, and the least of
// the cosines of its steps.
var<workgroup> look_edges: array<vec4<f32>, LOOK_RECORDS * LOD_LINES>;
var<workgroup> look_turns: array<vec2<f32>, LOOK_RECORDS * LOD_LINES>;
// Per record, `LOOK_LANES` apart: how twisted its quarters are, and then
// whether it is mirrored, 1 or 0. The invocations from `LOOK_TWISTS` on
// find that while those before add up the lines.
var<workgroup> look_shapes: array<f32, LOOK_INVOCATIONS>;
const LOOK_TWISTS: u32 = LOD_LINES;
const LOOK_MIRRORED: u32 = LOOK_TWISTS + 4u;

const LOOK_UNSURE: u32 = 32u;

// Per record: how fine its piece is drawn, and whether it is seen at all.
// A piece which is gets counted in its bucket, unless it faces away from
// the camera. What `lod_look` finds, in four steps side by side: an
// invocation for each point, then one for every two steps between them,
// then one for each line, which adds up its steps in the order `lod_look`
// does, and one for each quarter, then the first of the record takes all of
// it together. Nothing holds all points at once, so nothing has to wait in
// scratch memory.
@compute @workgroup_size(64)
fn cs_look(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(group.z);
    let slot = local.x / LOOK_LANES;
    let lane = local.x % LOOK_LANES;
    let first = slot * LOOK_LANES;
    // The last invocations are of no record.
    let taking_part = slot < LOOK_RECORDS;
    let index = (group.x + group.y * FOLD) * LOOK_RECORDS + slot;
    if (taking_part && lane == 0u) {
        let present = index < atomicLoad(&lod_state[LOD_LOOKED]);
        look_present[slot] = u32(present);
        if (present) {
            look_subs[slot] = lod_record_sub(lod_order[index]);
        }
    }
    workgroupBarrier();
    let present = taking_part && look_present[min(slot, LOOK_RECORDS - 1u)] != 0u;
    if (present) {
        let point = sub_point(look_subs[slot], lod_look_point(lane));
        let looking = lod_looking(point.position);
        var normal = vec3<f32>(0.0);
        var way = vec3<f32>(0.0);
        var away = 1.0;
        let clip = lod_clip(point.position);
        var beyond = lod_beyond(clip);
        if (dot(point.normal, point.normal) >= 1e-12) {
            normal = normalize(point.normal);
        }
        if (any(normal != vec3<f32>(0.0)) && dot(looking, looking) >= 1e-12) {
            way = normalize(looking);
            away = dot(normal, way);
        } else {
            beyond |= LOOK_UNSURE;
        }
        look_positions[local.x] = vec4<f32>(point.position, lod_scale(clip));
        look_normals[local.x] = normal;
        look_ways[local.x] = way;
        look_away[local.x] = away;
        look_beyond[local.x] = beyond;
    }
    workgroupBarrier();
    if (present && lane < LOOK_STEPS / 2u) {
        for (var at = lane; at < LOOK_STEPS; at += LOOK_STEPS / 2u) {
            let line = at / LOOK_LINE_STEPS;
            let step = at % LOOK_LINE_STEPS;
            let before = first + lod_look_point_of(line, step);
            let after = first + lod_look_point_of(line, step + 1u);
            let at_before = look_positions[before];
            let at_after = look_positions[after];
            let long = distance(at_before.xyz, at_after.xyz);
            // How far the line bends where the step starts.
            var off = 0.0;
            if (step > 0u) {
                let start = first + lod_look_point_of(line, step - 1u);
                off = lod_bend(look_positions[start], at_before, at_after);
            }
            var bend = 1.0;
            var sweep = 1.0;
            // Both have a normal, and the camera is at neither.
            if (((look_beyond[before] | look_beyond[after]) & LOOK_UNSURE) == 0u) {
                bend = dot(look_normals[after], look_normals[before]);
                sweep = dot(look_ways[after], look_ways[before]);
            }
            look_step_pixels[slot * LOOK_STEPS + at] = long * max(at_before.w, at_after.w);
            look_steps[slot * LOOK_STEPS + at] = vec4<f32>(
                long,
                off,
                bend,
                sweep,
            );
        }
    }
    workgroupBarrier();
    if (present && lane < LOD_LINES) {
        var length = 0.0;
        var pixels = 0.0;
        var off = 0.0;
        var turns = vec2<f32>(1.0);
        let steps = slot * LOOK_STEPS + lane * LOOK_LINE_STEPS;
        for (var at = steps; at < steps + LOOK_LINE_STEPS; at++) {
            let taken = look_steps[at];
            length += taken.x;
            pixels += look_step_pixels[at];
            // The first step has no bend where it starts, and the second
            // none before.
            if (at > steps) {
                let before = select(look_steps[at - 1u].y, taken.y, at == steps + 1u);
                off = lod_most_bend(off, before, taken.y);
            }
            turns = min(turns, taken.zw);
        }
        look_edges[slot * LOD_LINES + lane] = lod_edge_of(
            look_positions[first + lod_look_point_of(lane, 0u)].xyz,
            look_positions[first + lod_look_point_of(lane, LOOK_LINE_STEPS)].xyz,
            length,
            pixels,
            off,
        );
        look_turns[slot * LOD_LINES + lane] = turns;
    } else if (present && lane < LOOK_MIRRORED) {
        // A quarter of the piece, between the lines along it, 0, 4 and 1.
        let quarter = lane - LOOK_TWISTS;
        let step = (quarter & 1u) * 2u;
        let near = select(0u, 4u, quarter >= 2u);
        let far = select(4u, 1u, quarter >= 2u);
        look_shapes[first + quarter] = lod_twist(
            look_positions[first + lod_look_point_of(near, step)],
            look_positions[first + lod_look_point_of(far, step)],
            look_positions[first + lod_look_point_of(near, step + 2u)],
            look_positions[first + lod_look_point_of(far, step + 2u)],
        );
    } else if (present && lane == LOOK_MIRRORED) {
        // The way the lines through the middle lead there.
        look_shapes[first + LOOK_MIRRORED - LOOK_TWISTS] = f32(lod_mirrored(
            look_positions[first + lod_look_point_of(4u, 3u)].xyz - look_positions[first + lod_look_point_of(4u, 1u)].xyz,
            look_positions[first + lod_look_point_of(5u, 3u)].xyz - look_positions[first + lod_look_point_of(5u, 1u)].xyz,
            look_normals[first + lod_look_point_of(4u, 2u)],
        ));
    }
    workgroupBarrier();
    if (!present || lane != 0u) {
        return;
    }
    var beyond = 31u;
    var facing = lod_facing_start();
    for (var at = first; at < first + LOD_LOOK_POINTS; at++) {
        let flags = look_beyond[at];
        facing.away = min(facing.away, look_away[at]);
        facing.unsure = facing.unsure || (flags & LOOK_UNSURE) != 0u;
        beyond &= flags;
    }
    let edges = slot * LOD_LINES;
    for (var at = edges; at < edges + LOD_LINES; at++) {
        let turns = look_turns[at];
        facing.bend = min(facing.bend, turns.x);
        facing.sweep = min(facing.sweep, turns.y);
    }
    let lines = array<vec4<f32>, LOD_LINES>(
        look_edges[edges],
        look_edges[edges + 1u],
        look_edges[edges + 2u],
        look_edges[edges + 3u],
        look_edges[edges + 4u],
        look_edges[edges + 5u],
    );
    var twist = 0.0;
    for (var quarter = first; quarter < first + 4u; quarter++) {
        twist = max(twist, look_shapes[quarter]);
    }
    let mirrored = look_shapes[first + LOOK_MIRRORED - LOOK_TWISTS] != 0.0;
    let look = lod_look_of(lines, twist, beyond, facing);
    let base = lod_order[index] * LOD_RECORD_WORDS;
    let drawn_in = lod_group_of(lod_records[base]);
    let block = drawn_in * LOD_GROUP_WORDS;
    var bucket = LOD_NO_BUCKET;
    if (!look.hidden) {
        let inside = lod_inside(look.lod);
        let levels = min(vec2<u32>(lod_level(inside.x), lod_level(inside.y)), vec2<u32>(args.max_level));
        let triangles = (1u << levels.x) * (1u << levels.y) * 2u;
        if (look.turned_away) {
            atomicAdd(&lod_state[LOD_TURNED_AWAY], triangles);
        }
        // Coloured by which way they face, the pieces which face away are
        // drawn too, so that what is turned away can be seen.
        if (!look.turned_away || args.debug == LodColors_Facing) {
            let level_bucket = levels.x * (LOD_MAX_LEVEL + 1u) + levels.y;
            atomicAdd(&lod_state[block + LOD_COUNTS + level_bucket], 1u);
            atomicAdd(&lod_state[LOD_TRIANGLES], triangles);
            bucket = drawn_in * LOD_BUCKETS + level_bucket;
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

// Where each bucket of a group starts in the sorted list, a draw for each,
// and the mesh shaders for all of them: a workgroup for every group, along
// x, and in it an invocation for every bucket, which adds up those before
// it. The groups are sorted one after the other: each starts behind all
// records of the groups before it.
var<workgroup> bucket_sums: array<vec4<u32>, 64>;

@compute @workgroup_size(64)
fn cs_buckets(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) bucket: u32) {
    lod_enter(group.z);
    // The dispatch has as many groups as the view with most: the others
    // only take part in the barriers.
    let taking_part = group.x < max(args.groups, 1u);
    let block = group.x * LOD_GROUP_WORDS;
    var own = vec4<u32>(0u);
    if (taking_part && bucket < LOD_BUCKETS) {
        let levels = lod_bucket_levels(bucket);
        let cells = vec2<u32>(1u) << levels;
        // How many records it gets, how many vertices it takes up in the
        // vertex buffer which tells the draw which bucket it is of, how
        // many mesh shaders draw it, and how many records the same bucket
        // of the groups before has.
        let count = atomicLoad(&lod_state[block + LOD_COUNTS + bucket]);
        var before = 0u;
        for (var other = 0u; other < group.x; other++) {
            before += atomicLoad(&lod_state[other * LOD_GROUP_WORDS + LOD_COUNTS + bucket]);
        }
        own = vec4<u32>(count, cells.x * cells.y * 6u, lod_mesh_groups(levels, count), before);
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
        atomicStore(&lod_state[block + LOD_BASES + bucket], total.w + before.x);
        atomicStore(&lod_state[block + LOD_MESH_FIRST + bucket], before.z);
        let draw = block + LOD_DRAW_ARGS + bucket * 4u;
        atomicStore(&lod_state[draw], own.y);
        atomicStore(&lod_state[draw + 1u], own.x);
        atomicStore(&lod_state[draw + 2u], before.y);
        atomicStore(&lod_state[draw + 3u], 0u);
    }
    if (taking_part && bucket == 0u) {
        atomicAdd(&lod_state[LOD_TOTAL], total.x);
        atomicStore(&lod_state[block + LOD_MESH_FIRST + LOD_BUCKETS], total.z);
        lod_dispatch(block + LOD_MESH_ARGS, total.z, 1u);
    }
}

// One invocation per record: sorted into its bucket.
@compute @workgroup_size(64)
fn cs_scatter(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(group.z);
    let index = (group.x + group.y * FOLD) * 64u + local.x;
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
    let block = (key / LOD_BUCKETS) * LOD_GROUP_WORDS;
    let bucket = key % LOD_BUCKETS;
    let slot = atomicLoad(&lod_state[block + LOD_BASES + bucket])
        + atomicAdd(&lod_state[block + LOD_CURSORS + bucket], 1u);
    lod_order[slot] = record;
}
