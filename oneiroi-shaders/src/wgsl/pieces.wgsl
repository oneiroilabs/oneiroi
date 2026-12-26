// Hands the pieces the prepass sorted over to draws which can only read images:
// eight words for each, in the order they are drawn, and an indexed draw for
// every size of grid. References which are drawn as a whole are behind them, eight words for
// each reference, with a draw for each of their grids.

// The images are `PIECE_WIDTH` wide with two words in a texel, a half in each
// channel: a host may not take images of 32 bits a channel for a material.
@group(0) @binding(11) var piece_image: texture_storage_2d<rgba16uint, write>;
// Five words for each draw, of which the second is how many instances.
@group(0) @binding(12) var<storage, read_write> piece_draws: array<u32>;
// Where the pieces of each bucket start, then the workgroups of `cs_pieces`, and then
// where the references to each grid start, and where the last ones end.
@group(0) @binding(13) var<storage, read_write> piece_work: array<u32>;

const PIECE_WORK_GRIDS: u32 = LOD_BUCKETS + 3u;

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
// many references each place has room for.
@compute @workgroup_size(1)
fn cs_piece_draws() {
    var first = 0u;
    let room = piece_room();
    for (var size = 0u; size < PIECE_SIZES; size++) {
        let start = min(first, room);
        for (var along = 0u; along <= min(size, LOD_MAX_DETAIL_LEVEL); along++) {
            let across = size - along;
            if (across > LOD_MAX_DETAIL_LEVEL) {
                continue;
            }
            let bucket = along * (LOD_MAX_DETAIL_LEVEL + 1u) + across;
            piece_work[bucket] = first;
            first += lod_state[LOD_COUNTS + bucket];
        }
        piece_draws[size * 5u + 1u] = min(first, room) - start;
        piece_store(size, vec2<u32>(start, reference_args.rows_each));
    }
    // Not the draws the prepass left for them: those are of a mesh with powers of two.
    for (var grid = 0u; grid < PIECE_GRIDS; grid++) {
        let start = min(first, room);
        piece_work[PIECE_WORK_GRIDS + grid] = first;
        first += visible_references[1u + grid];
        let steps = grid_steps(grid);
        let draw = PIECE_SIZES + grid;
        piece_store(draw, vec2<u32>(start, reference_args.rows_each));
        // A surface only has draws for the grids its references can need, and the last ones here
        // are the same as the one before.
        if ((draw + 1u) * 5u > arrayLength(&piece_draws)) {
            continue;
        }
        piece_draws[draw * 5u] = reference_args.slots * steps.x * steps.y * 6u;
        piece_draws[draw * 5u + 1u] = min(first, room) - start;
        // The part of the mesh whose corners are shared along the longer side.
        var part = 0u;
        while (REFERENCE_STRIPS[part] < max(steps.x, steps.y)) {
            part += 1u;
        }
        piece_draws[draw * 5u + 2u] = part * REFERENCE_CELLS * 6u;
    }
    piece_work[PIECE_WORK_GRIDS + PIECE_GRIDS] = first;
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

// The first of the patches of reference `at` of those which are drawn as a whole, and its grid
// behind them.
fn piece_whole(at: u32) -> vec2<u32> {
    var grid = 0u;
    for (var next = 1u; next < PIECE_GRIDS; next++) {
        grid = select(grid, next, piece_work[PIECE_WORK_GRIDS + next] <= at);
    }
    let reference = at - piece_work[PIECE_WORK_GRIDS + grid];
    return vec2<u32>(grid_patches(grid).x + reference * reference_args.slots, grid);
}

// A piece and a whole reference are written in the same place, with what differs found before.
// With a branch around the end as well, the Vulkan driver of AMD (26.12.1) crashed while it
// compiled this.
@compute @workgroup_size(64)
fn cs_pieces(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let at = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    // Not `LOD_TOTAL`, which has the patches of whole references as well.
    let sorted = piece_work[PIECE_WORK_GRIDS];
    let whole = at >= sorted;
    var piece = at;
    var index = 0u;
    var sub = 0u;
    var mirrored = false;
    var detail_levels = vec2<u32>(0u);
    var lod: Lod;
    if (whole) {
        if (at >= piece_work[PIECE_WORK_GRIDS + PIECE_GRIDS]) {
            return;
        }
        let first = piece_whole(at);
        index = first.x;
        // They are no powers of two: the vertices take them from here.
        let fine = vec2<f32>(grid_steps(first.y));
        lod = Lod(fine.xx, fine.yy, fine);
        mirrored = grid_is_mirrored();
    } else {
        let bucket = piece_bucket(at);
        piece = piece_work[bucket] + at - lod_state[LOD_BASES + bucket];
        let record = lod_order[at];
        index = record & ~(LOD_SINGLE | LOD_SINGLE_MIRRORED);
        if (!lod_is_single(record)) {
            let base = record * LOD_RECORD_WORDS;
            index = lod_records[base];
            sub = lod_records[base + 1u] & ~LOD_MIRRORED;
        }
        detail_levels = lod_bucket_detail_levels(bucket);
        lod = lod_record_lod(record);
        mirrored = lod_record_mirrored(record);
    }
    if (piece >= piece_room()) {
        return;
    }
    let reference = piece_source(index);
    let source = reference.source;
    sub = select(sub, reference.patches, whole);
    // Which way a sorted piece goes around was found where it is.
    mirrored = mirrored != (whole && reference.mirrored);
    // The detail levels of its grid: the detail is rounded below, which may be another one.
    let bits = sub
        | select(0u, LOD_MIRRORED, mirrored)
        | select(0u, PIECE_SETTLES, reference_args.settles != 0u && source.size > 1.0)
        | (detail_levels.y << PIECE_ACROSS_SHIFT)
        | (detail_levels.x << PIECE_ALONG_SHIFT);
    let texel = PIECE_WIDTH + piece * PIECE_TEXELS;
    piece_store(texel, vec2<u32>(source.shape, source.row));
    piece_store(texel + 1u, vec2<u32>(bitcast<u32>(source.size), source.reference));
    piece_store(texel + 2u, vec2<u32>(bits, piece_pack(lod.along)));
    piece_store(texel + 3u, vec2<u32>(piece_pack(lod.across), piece_pack(lod.inside)));
}
