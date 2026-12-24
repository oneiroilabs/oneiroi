// Hands the pieces the prepass sorted over to draws which can only read images:
// eight words for each, in the order they are drawn, and an indexed draw for
// every size of grid.

// The images are `PIECE_WIDTH` wide with two words in a texel, a half in each
// channel: a host may not take images of 32 bits a channel for a material.
@group(0) @binding(11) var piece_image: texture_storage_2d<rgba16uint, write>;
// Five words for each size of grid, of which the second is how many pieces.
@group(0) @binding(12) var<storage, read_write> piece_draws: array<u32>;
// Where the pieces of each bucket start, and then the workgroups of `cs_pieces`.
@group(0) @binding(13) var<storage, read_write> piece_work: array<u32>;

fn piece_store(texel: u32, words: vec2<u32>) {
    textureStore(
        piece_image,
        vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH),
        vec4<u32>(words.x & 0xffffu, words.x >> 16u, words.y & 0xffffu, words.y >> 16u),
    );
}

// How many pieces there is room for in the image, behind its first row.
fn piece_room() -> u32 {
    let size = textureDimensions(piece_image);
    return (size.y - 1u) * (PIECE_WIDTH / PIECE_TEXELS);
}

// A single one: pieces whose grids have as many cells are drawn at once, whatever
// their shape. Where those of each size start is in the first row of the image, and how
// many copies each place has room for.
@compute @workgroup_size(1)
fn cs_piece_draws() {
    var first = 0u;
    let room = piece_room();
    for (var size = 0u; size < PIECE_SIZES; size++) {
        let start = min(first, room);
        for (var along = 0u; along <= min(size, LOD_MAX_LEVEL); along++) {
            let across = size - along;
            if (across > LOD_MAX_LEVEL) {
                continue;
            }
            let bucket = along * (LOD_MAX_LEVEL + 1u) + across;
            piece_work[bucket] = first;
            first += lod_state[LOD_COUNTS + bucket];
        }
        piece_draws[size * 5u + 1u] = min(first, room) - start;
        piece_store(size, vec2<u32>(start, copy_args.rows_each));
    }
    let workgroups = (first + 63u) / 64u;
    piece_work[LOD_BUCKETS] = min(workgroups, WORKGROUPS_PER_ROW);
    piece_work[LOD_BUCKETS + 1u] = (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW;
    piece_work[LOD_BUCKETS + 2u] = 1u;
}

// The bucket whose pieces entry `at` of the sorted list is one of: the last one
// which starts at or before it and has any.
fn piece_bucket(at: u32) -> u32 {
    var low = 0u;
    var high = LOD_BUCKETS;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (lod_state[LOD_BASES + middle] <= at) {
            low = middle;
        } else {
            high = middle;
        }
    }
    return low;
}

@compute @workgroup_size(64)
fn cs_pieces(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let at = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    if (at >= lod_state[LOD_TOTAL]) {
        return;
    }
    let bucket = piece_bucket(at);
    let piece = piece_work[bucket] + at - lod_state[LOD_BASES + bucket];
    if (piece >= piece_room()) {
        return;
    }
    let record = lod_order[at];
    var index = record & ~(LOD_SINGLE | LOD_SINGLE_MIRRORED);
    var sub = 0u;
    if (!lod_is_single(record)) {
        let base = record * LOD_RECORD_WORDS;
        index = lod_records[base];
        sub = lod_records[base + 1u] & ~LOD_MIRRORED;
    }
    sub |= select(0u, LOD_MIRRORED, lod_record_mirrored(record));
    // The level of its grid across: the detail is rounded below, which may be
    // another level.
    sub |= (bucket % (LOD_MAX_LEVEL + 1u)) << PIECE_ACROSS_SHIFT;
    let lod = lod_record_lod(record);
    let source = piece_source(index);
    let texel = PIECE_WIDTH + piece * PIECE_TEXELS;
    piece_store(texel, vec2<u32>(source.shape, source.row));
    piece_store(texel + 1u, vec2<u32>(bitcast<u32>(source.size), source.copy));
    piece_store(texel + 2u, vec2<u32>(sub, piece_pack(lod.along)));
    piece_store(texel + 3u, vec2<u32>(piece_pack(lod.across), piece_pack(lod.inside)));
}
