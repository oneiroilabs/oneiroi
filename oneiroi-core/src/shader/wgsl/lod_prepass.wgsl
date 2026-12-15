// The prepass: which pieces every patch is cut into, how fine each of them
// is drawn and whether it is seen at all, sorted into buckets of the same
// detail, so that what draws them only reads what was found here.

@group(0) @binding(7) var<storage, read_write> lod_records: array<u32>;
@group(0) @binding(8) var<storage, read_write> lod_order: array<u32>;
@group(0) @binding(9) var<storage, read_write> lod_state: array<atomic<u32>>;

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

// One invocation per patch: how many pieces it is cut into, a record for
// each of them.
@compute @workgroup_size(64)
fn cs_split(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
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

// Once all patches are cut: workgroups for every record there is.
@compute @workgroup_size(1)
fn cs_split_done() {
    lod_dispatch(LOD_LOOK_ARGS, lod_records_used(), 64u);
}

// One invocation per record: how fine its piece is drawn, and whether it
// is seen at all. A piece which is gets counted in its bucket, unless it
// faces away from the camera.
@compute @workgroup_size(64)
fn cs_look(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = (group.x + group.y * FOLD) * 64u + local.x;
    if (index >= lod_records_used()) {
        return;
    }
    let record = lod_record_of(index);
    let base = record * LOD_RECORD_WORDS;
    if (lod_records[base] == LOD_EMPTY) {
        return;
    }
    let look = lod_look(lod_record_sub(record));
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
// task shaders for all of them.
@compute @workgroup_size(1)
fn cs_buckets() {
    var start = 0u;
    var first = 0u;
    for (var bucket = 0u; bucket < LOD_BUCKETS; bucket++) {
        let count = atomicLoad(&lod_state[LOD_COUNTS + bucket]);
        atomicStore(&lod_state[LOD_BASES + bucket], start);
        let cells = vec2<u32>(1u) << lod_bucket_levels(bucket);
        let draw = LOD_DRAW_ARGS + bucket * 4u;
        atomicStore(&lod_state[draw], cells.x * cells.y * 6u);
        atomicStore(&lod_state[draw + 1u], count);
        // Where the bucket starts in the vertex buffer which tells the
        // draw which bucket it is of: all buckets before it, in turn.
        atomicStore(&lod_state[draw + 2u], first);
        atomicStore(&lod_state[draw + 3u], 0u);
        start += count;
        first += cells.x * cells.y * 6u;
    }
    atomicStore(&lod_state[LOD_TOTAL], start);
    lod_dispatch(LOD_TASK_ARGS, start, LOD_TASK_GROUP);
}

// One invocation per record: sorted into its bucket.
@compute @workgroup_size(64)
fn cs_scatter(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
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
