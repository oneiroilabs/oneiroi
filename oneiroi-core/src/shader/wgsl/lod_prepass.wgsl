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

// The record of invocation `index` of `cs_look` and `cs_scatter`: every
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

// One invocation per patch: how many pieces it is cut into, a record for
// each of them.
@compute @workgroup_size(64)
fn cs_split(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(group.z);
    let index = (group.x + group.y * FOLD) * 64u + local.x;
    if (index >= piece_count()) {
        return;
    }
    if (!piece_present(index)) {
        lod_write_sub(index, LOD_EMPTY, 0u);
        return;
    }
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
        var record = index;
        if (k > 0u) {
            record = args.capacity + first + k - 1u;
        }
        lod_write_sub(record, index, (k / cuts.y) | ((k % cuts.y) << 8u) | levels);
    }
}

// Once all patches are cut: workgroups for every record there is, to look
// at them and to sort them.
@compute @workgroup_size(1)
fn cs_split_done(@builtin(workgroup_id) group: vec3<u32>) {
    lod_enter(group.z);
    let records = lod_records_used();
    lod_dispatch_views(LOD_LOOK_ARGS, records, LOOK_RECORDS);
    lod_dispatch_views(LOD_SCATTER_ARGS, records, 64u);
}

// `cs_look` takes `LOOK_RECORDS` records in a workgroup of 64, each with
// `LOOK_LANES` invocations: one for each point `lod_look` looks at, which
// are what takes long, and are evaluated side by side.
const LOOK_LANES: u32 = 32u;
const LOOK_RECORDS: u32 = 64u / LOOK_LANES;

var<workgroup> look_points: array<SurfacePoint, 64>;

// Per record: how fine its piece is drawn, and whether it is seen at all.
// A piece which is gets counted in its bucket, unless it faces away from
// the camera. What `lod_look` finds, with its points evaluated by an
// invocation each and taken together by the first of the record.
@compute @workgroup_size(64)
fn cs_look(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    lod_enter(group.z);
    let lane = local.x % LOOK_LANES;
    let first = local.x - lane;
    let index = (group.x + group.y * FOLD) * LOOK_RECORDS + local.x / LOOK_LANES;
    let record = lod_record_of(index);
    let base = record * LOD_RECORD_WORDS;
    let present = index < lod_records_used() && lod_records[base] != LOD_EMPTY;
    if (present && lane < LOD_LINES * LOD_LINE_POINTS) {
        look_points[local.x] = sub_point(
            lod_record_sub(record),
            lod_line_point(lane / LOD_LINE_POINTS, lane % LOD_LINE_POINTS),
        );
    }
    workgroupBarrier();
    if (!present || lane != 0u) {
        return;
    }
    var beyond = 31u;
    var facing = lod_facing_start();
    var lines: array<vec3<f32>, LOD_LINES>;
    for (var line = 0u; line < LOD_LINES; line++) {
        var points: array<SurfacePoint, LOD_LINE_POINTS>;
        for (var step = 0u; step < LOD_LINE_POINTS; step++) {
            points[step] = look_points[first + line * LOD_LINE_POINTS + step];
        }
        lines[line] = lod_edge_of(points, &beyond, &facing);
    }
    let look = lod_look_of(lines, beyond, facing);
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
        if (!look.turned_away || args.debug == LOD_FACING) {
            bucket = levels.x * (LOD_MAX_LEVEL + 1u) + levels.y;
            atomicAdd(&lod_state[LOD_COUNTS + bucket], 1u);
            atomicAdd(&lod_state[LOD_TRIANGLES], triangles);
        }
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

// Where each bucket starts in the sorted list, a draw for each, and the
// mesh shaders for all of them: an invocation for every bucket, which adds
// up those before it.
var<workgroup> bucket_sums: array<vec3<u32>, 64>;

@compute @workgroup_size(64)
fn cs_buckets(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) bucket: u32) {
    lod_enter(group.z);
    var own = vec3<u32>(0u);
    if (bucket < LOD_BUCKETS) {
        let levels = lod_bucket_levels(bucket);
        let cells = vec2<u32>(1u) << levels;
        // How many records it gets, how many vertices it takes up in the
        // vertex buffer which tells the draw which bucket it is of, and
        // how many mesh shaders draw it.
        let count = atomicLoad(&lod_state[LOD_COUNTS + bucket]);
        own = vec3<u32>(count, cells.x * cells.y * 6u, lod_mesh_groups(levels, count));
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
    if (bucket < LOD_BUCKETS) {
        let before = bucket_sums[bucket] - own;
        atomicStore(&lod_state[LOD_BASES + bucket], before.x);
        atomicStore(&lod_state[LOD_MESH_FIRST + bucket], before.z);
        let draw = LOD_DRAW_ARGS + bucket * 4u;
        atomicStore(&lod_state[draw], own.y);
        atomicStore(&lod_state[draw + 1u], own.x);
        atomicStore(&lod_state[draw + 2u], before.y);
        atomicStore(&lod_state[draw + 3u], 0u);
    }
    if (bucket == 0u) {
        let total = bucket_sums[63u];
        atomicStore(&lod_state[LOD_TOTAL], total.x);
        atomicStore(&lod_state[LOD_MESH_FIRST + LOD_BUCKETS], total.z);
        lod_dispatch(LOD_MESH_ARGS, total.z, 1u);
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
    let bucket = lod_records[base + 8u];
    if (bucket == LOD_NO_BUCKET) {
        return;
    }
    let slot = atomicLoad(&lod_state[LOD_BASES + bucket]) + atomicAdd(&lod_state[LOD_CURSORS + bucket], 1u);
    lod_order[slot] = record;
}
