// The copies of a shape on points spread over the elements of a surface,
// made for one view: every element is cut into the cells of its base grid,
// the cells which can be seen into tiles of 64 cells of a level of their
// tree, and every cell of a tile holds at most one point. A point is kept
// where its level is coarse enough for how far away it is: the points of
// a level are at least `fade` pixels apart, and the finest of them grow in
// while they come closer. Rows of instances come out, as `cull` writes
// them, and as many as `capacity` has room for. Where more were wanted,
// `fade` is scaled up for the next frame, and slowly down again when
// there is room to spare: the GPU keeps to its budget on its own.

fn matrix_row(m: mat4x4<f32>, i: u32) -> vec4<f32> {
    return vec4<f32>(m[0][i], m[1][i], m[2][i], m[3][i]);
}

// Whether a sphere is entirely beyond a plane of what the camera sees.
fn beyond(plane: vec4<f32>, center: vec3<f32>, radius: f32) -> bool {
    return dot(plane.xyz, center) + plane.w < -radius * length(plane.xyz);
}

// Whether a sphere is entirely beside what the camera sees.
fn outside(center: vec3<f32>, radius: f32) -> bool {
    let m = args.view_projection;
    let x = matrix_row(m, 0u);
    let y = matrix_row(m, 1u);
    let w = matrix_row(m, 3u);
    return beyond(w + x, center, radius) || beyond(w - x, center, radius)
        || beyond(w + y, center, radius) || beyond(w - y, center, radius)
        || beyond(w, center, radius);
}

// How far in front of the camera a point is, along what it looks at.
fn depth_of(p: vec3<f32>) -> f32 {
    let w = matrix_row(args.view_projection, 3u);
    return dot(w.xyz, p) + w.w;
}

// How many pixels `size` is across at `depth`.
fn pixels(size: f32, depth: f32) -> f32 {
    let y = matrix_row(args.view_projection, 1u);
    return size * length(y.xyz) / max(depth, 1e-6) * args.viewport.y * 0.5;
}

// How far apart, in the world, the points of level 0 of a cell are.
fn spacing(recipe: DistributeRecipe) -> f32 {
    let cells = f32(max(recipe.base_x * recipe.base_y, 1u));
    return sqrt(max(recipe.size, 0.0) / cells);
}

// The fade as the GPU adjusted it to keep to the budget.
fn fade() -> f32 {
    var scale = bitcast<f32>(atomicLoad(&work[FADE]));
    if (!(scale >= 1.0)) {
        scale = 1.0;
    }
    return max(args.fade, 1e-3) * scale;
}

// The level up to which points are kept at `depth`, not a whole number: a
// level is kept below it, and grows in over the last level before it.
fn levels_at(recipe: DistributeRecipe, depth: f32) -> f32 {
    return log2(max(pixels(spacing(recipe), depth), 1e-30) / fade());
}

fn measure_of(recipe: DistributeRecipe) -> DistributeMeasure {
    var measure: DistributeMeasure;
    measure.size = recipe.size;
    measure.stretch = recipe.stretch;
    measure.extent = vec3<f32>(0.0);
    measure.base = vec3<u32>(recipe.base_x, recipe.base_y, recipe.base_z);
    measure.deepest = recipe.deepest;
    measure.fraction = recipe.fraction;
    return measure;
}

// Which cell of the base grid of `recipe` number `index` is.
fn base_cell(recipe: DistributeRecipe, index: u32) -> vec3<u32> {
    let x = max(recipe.base_x, 1u);
    return vec3<u32>(index % x, index / x, 0u);
}

// Workgroups for `count` of them, folded.
fn folded(count: u32, per: u32) -> vec2<u32> {
    let groups = (count + per - 1u) / per;
    return vec2<u32>(min(groups, FOLD), (groups + FOLD - 1u) / FOLD);
}

fn write_args(at: u32, count: u32) {
    let groups = folded(count, 1u);
    atomicStore(&work[at], groups.x);
    atomicStore(&work[at + 1u], groups.y);
    atomicStore(&work[at + 2u], 1u);
}

fn workgroup_index(id: vec3<u32>) -> u32 {
    return id.y * FOLD + id.x;
}

fn cell_item(item: u32) -> u32 {
    return HEADER + item * ITEM;
}

fn tile_item(item: u32) -> u32 {
    return HEADER + args.cells_capacity * ITEM + item * ITEM;
}

// Every cell of the base grid of an element which can be seen, with the
// finest level which can be seen of it.
@compute @workgroup_size(64)
fn cs_elements(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let index = workgroup_index(group) * 64u + local;
    if (index >= args.elements) {
        return;
    }
    let recipe = recipe_of(index);
    if (recipe.deepest == 0u && !(recipe.fraction > 0.0)) {
        return;
    }
    let reach = args.reach * abs(scale_of(index));
    let cells = recipe.base_x * recipe.base_y;
    let size = vec2<f32>(f32(max(recipe.base_x, 1u)), f32(max(recipe.base_y, 1u)));
    for (var b = 0u; b < cells; b++) {
        let cell = vec2<f32>(base_cell(recipe, b).xy);
        // A sphere around the cell, from its middle, corners and the
        // middles of its sides, with room for what bulges between them.
        let center = distribute_position(index, vec3<f32>((cell + 0.5) / size, 0.0));
        var radius = 0.0;
        for (var i = 0u; i < 9u; i++) {
            let corner = vec2<f32>(f32(i % 3u), f32(i / 3u)) * 0.5;
            let p = distribute_position(index, vec3<f32>((cell + corner) / size, 0.0));
            radius = max(radius, distance(p, center));
        }
        radius = radius * 1.25 + reach;
        if (outside(center, radius)) {
            continue;
        }
        let top = levels_at(recipe, depth_of(center) - radius);
        if (!(top > 0.0)) {
            continue;
        }
        // An item for every 64 parts of the cell, each a workgroup of
        // `cs_cells`, or one for a cell which is not cut or not seen
        // finely enough to be.
        let deepest = min(recipe.deepest, u32(ceil(min(top, 64.0))));
        let split = split_of(recipe);
        var blocks = 1u;
        if (deepest >= split) {
            blocks = max((1u << (2u * split)) / 64u, 1u);
        }
        let first = atomicAdd(&work[CELLS], blocks);
        for (var block = 0u; block < blocks; block++) {
            let item = first + block;
            if (item >= args.cells_capacity) {
                break;
            }
            let at = cell_item(item);
            atomicStore(&work[at], index);
            atomicStore(&work[at + 1u], b);
            atomicStore(&work[at + 2u], deepest);
            atomicStore(&work[at + 3u], block);
        }
    }
}

@compute @workgroup_size(1)
fn cs_cells_args() {
    write_args(CELLS_ARGS, min(atomicLoad(&work[CELLS]), args.cells_capacity));
}

// How many tiles the levels before `levels` of a part of a cell are cut
// into, counted from the level of the part.
fn tiles_before(levels: u32) -> u32 {
    var tiles = 0u;
    for (var l = 0u; l < levels; l++) {
        let side = 1u << l;
        tiles += (side * side + TILE - 1u) / TILE;
    }
    return tiles;
}

// A part of a cell of the base grid at level `split` of its tree takes
// over its finer levels, so that what is far away or out of view of a
// large cell is left out in whole parts rather than point by point. Its
// tree goes `PART_LEVELS` deep under it, the finest level of a part has
// as many cells as 16 tiles.
const PART_LEVELS: u32 = 5u;
// A cell is cut into at most 64 × 64 parts.
const MOST_SPLIT: u32 = 6u;

fn split_of(recipe: DistributeRecipe) -> u32 {
    if (recipe.deepest <= PART_LEVELS) {
        return 0u;
    }
    return min(recipe.deepest - PART_LEVELS, MOST_SPLIT);
}

// Writes the tiles of `levels` levels of a part of cell item `item`, from
// level `start`, to the list from `slot` on. A part is `region`: which one
// it is, and at which level of the tree of the cell, in the top 8 bits.
fn write_tiles(slot: u32, item: u32, start: u32, levels: u32, region: u32) {
    var at = slot;
    for (var level = 0u; level < levels; level++) {
        let side = 1u << level;
        let cells = side * side;
        for (var first = 0u; first < cells; first += TILE) {
            if (at < args.tiles_capacity) {
                let to = tile_item(at);
                atomicStore(&work[to], item);
                atomicStore(&work[to + 1u], start + level);
                atomicStore(&work[to + 2u], first);
                atomicStore(&work[to + 3u], region);
            }
            at += 1u;
        }
    }
}

var<workgroup> tile_counts: array<u32, 64>;
var<workgroup> tile_base: u32;

// Every tile of the levels of a cell which can be seen, a workgroup for
// every 64 of its parts, an invocation for each: the levels above its
// split over all of it, by the first of the first workgroup, the ones
// below for every part which can be seen, as deep as it can be seen. The
// tiles of all invocations are counted together and reserved with one
// atomic.
@compute @workgroup_size(64)
fn cs_cells(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let item = workgroup_index(group);
    let at = cell_item(item);
    let index = atomicLoad(&work[at]);
    let top = atomicLoad(&work[at + 2u]);
    let block = atomicLoad(&work[at + 3u]);
    let recipe = recipe_of(index);
    let split = split_of(recipe);

    // Above the split, over all of the cell.
    var above = 0u;
    if (block == 0u && local == 0u) {
        above = min(top + 1u, split);
    }
    // This invocation's part, if it is seen.
    var below = 0u;
    let side = 1u << split;
    let part = block * 64u + local;
    if (top >= split && part < side * side) {
        let size = vec2<f32>(f32(max(recipe.base_x, 1u)), f32(max(recipe.base_y, 1u)));
        let cell = vec2<f32>(base_cell(recipe, atomicLoad(&work[at + 1u])).xy);
        let span = 1.0 / f32(side);
        let corner = cell + vec2<f32>(f32(part % side), f32(part / side)) * span;
        let center = distribute_position(index, vec3<f32>((corner + 0.5 * span) / size, 0.0));
        var radius = 0.0;
        for (var i = 0u; i < 9u; i++) {
            let at_corner = vec2<f32>(f32(i % 3u), f32(i / 3u)) * 0.5 * span;
            let p = distribute_position(index, vec3<f32>((corner + at_corner) / size, 0.0));
            radius = max(radius, distance(p, center));
        }
        radius = radius * 1.25 + args.reach * abs(scale_of(index));
        if (!outside(center, radius)) {
            let levels = levels_at(recipe, depth_of(center) - radius);
            if (levels > f32(split)) {
                below = min(top, u32(ceil(min(levels, 64.0)))) - split + 1u;
            }
        }
    }
    let mine = tiles_before(above) + tiles_before(below);

    // Where the tiles of each invocation start, after those before it.
    tile_counts[local] = mine;
    workgroupBarrier();
    for (var reach = 1u; reach < 64u; reach <<= 1u) {
        var sum = tile_counts[local];
        if (local >= reach) {
            sum += tile_counts[local - reach];
        }
        workgroupBarrier();
        tile_counts[local] = sum;
        workgroupBarrier();
    }
    if (local == 63u) {
        tile_base = atomicAdd(&work[TILES], tile_counts[63]);
    }
    workgroupBarrier();
    let slot = tile_base + tile_counts[local] - mine;
    write_tiles(slot, item, 0u, above, 0u);
    write_tiles(slot + tiles_before(above), item, split, below, part | (split << 24u));
}

@compute @workgroup_size(1)
fn cs_tiles_args() {
    write_args(TILES_ARGS, min(atomicLoad(&work[TILES]), args.tiles_capacity));
}

// Where a copy goes on `frame`, turned as `align` says: the same as
// `aligned` of oneiroi-nodes.
fn rotation_of(frame: DistributeFrame, align: u32) -> vec4<f32> {
    if (align == 0u) {
        let binormal = cross(frame.normal, frame.tangent);
        return quat_from_basis(frame.normal, binormal, frame.tangent);
    }
    if (align == 1u) {
        var heading = vec3<f32>(frame.tangent.x, 0.0, frame.tangent.z);
        let len = length(heading);
        if (len > 1e-30) {
            heading = heading / len;
        } else {
            heading = vec3<f32>(1.0, 0.0, 0.0);
        }
        let up = vec3<f32>(0.0, 1.0, 0.0);
        return quat_from_basis(heading, up, cross(heading, up));
    }
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

// The rotation which takes x, y and z to the columns `x`, `y` and `z`.
fn quat_from_basis(x: vec3<f32>, y: vec3<f32>, z: vec3<f32>) -> vec4<f32> {
    let trace = x.x + y.y + z.z;
    var q: vec4<f32>;
    if (trace > 0.0) {
        let s = 0.5 / sqrt(trace + 1.0);
        q = vec4<f32>((y.z - z.y) * s, (z.x - x.z) * s, (x.y - y.x) * s, 0.25 / s);
    } else if (x.x > y.y && x.x > z.z) {
        let s = 2.0 * sqrt(max(1.0 + x.x - y.y - z.z, 0.0));
        q = vec4<f32>(0.25 * s, (y.x + x.y) / s, (z.x + x.z) / s, (y.z - z.y) / s);
    } else if (y.y > z.z) {
        let s = 2.0 * sqrt(max(1.0 + y.y - x.x - z.z, 0.0));
        q = vec4<f32>((y.x + x.y) / s, 0.25 * s, (z.y + y.z) / s, (z.x - x.z) / s);
    } else {
        let s = 2.0 * sqrt(max(1.0 + z.z - x.x - y.y, 0.0));
        q = vec4<f32>((z.x + x.z) / s, (z.y + y.z) / s, 0.25 * s, (x.y - y.x) / s);
    }
    return normalize(q);
}

fn write_row(row: u32, rotation: vec4<f32>, offset: vec3<f32>, scale: f32, group: u32) {
    let at = row * ROW_WORDS;
    rows[at] = bitcast<u32>(rotation.x);
    rows[at + 1u] = bitcast<u32>(rotation.y);
    rows[at + 2u] = bitcast<u32>(rotation.z);
    rows[at + 3u] = bitcast<u32>(rotation.w);
    rows[at + 4u] = bitcast<u32>(offset.x);
    rows[at + 5u] = bitcast<u32>(offset.y);
    rows[at + 6u] = bitcast<u32>(offset.z);
    rows[at + 7u] = bitcast<u32>(scale);
    rows[at + 8u] = group;
    rows[at + 9u] = 0u;
}

// The point of every cell of a tile, if it has one and it can be seen.
@compute @workgroup_size(64)
fn cs_points(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let tile = tile_item(workgroup_index(group));
    let item = cell_item(atomicLoad(&work[tile]));
    let level = atomicLoad(&work[tile + 1u]);
    let c = atomicLoad(&work[tile + 2u]) + local;
    // The part of the cell the tile is in, see `write_tiles`.
    let region = atomicLoad(&work[tile + 3u]);
    let split = region >> 24u;
    let part = region & 0xffffffu;
    let side = 1u << (level - split);
    if (c >= side * side) {
        return;
    }
    let parts = 1u << split;
    let corner = vec2<u32>(part % parts, part / parts) * side;
    let index = atomicLoad(&work[item]);
    let recipe = recipe_of(index);
    let id = DistributeId(
        recipe.group,
        recipe.element,
        base_cell(recipe, atomicLoad(&work[item + 1u])),
        level,
        vec3<u32>(corner.x + c % side, corner.y + c / side, 0u),
    );
    let candidate = distribute_candidate(index, measure_of(recipe), id, recipe.seed, recipe.strategy, recipe.jitter);
    if (!candidate.kept) {
        return;
    }
    let frame = distribute_frame(index, candidate.p);
    // Kept where its level is coarse enough, growing in over the last
    // level.
    let grown = clamp(levels_at(recipe, depth_of(frame.position)) - f32(level), 0.0, 1.0);
    if (!(grown > 0.0)) {
        return;
    }
    let scale = scale_of(index) * smoothstep(0.0, 1.0, grown);
    let radius = args.reach * abs(scale) * 1.1 + 1e-4;
    if (outside(frame.position, radius)) {
        return;
    }
    let depth = depth_of(frame.position);
    if (depth > radius && pixels(radius * 2.0, depth) < args.min_pixels) {
        return;
    }
    atomicAdd(&work[WANTED], 1u);
    let first = atomicAdd(&visible[0], args.groups);
    if (first + args.groups > args.capacity) {
        return;
    }
    let rotation = rotation_of(frame, align_of(index));
    for (var g = 0u; g < args.groups; g++) {
        write_row(first + g, rotation, frame.position, scale, g);
        atomicStore(&visible[1u + first + g], first + g);
    }
}

// Keeps to the budget, and writes the arguments of what is drawn.
@compute @workgroup_size(1)
fn cs_finish() {
    let count = min(atomicLoad(&visible[0]), args.capacity);
    atomicStore(&visible[0], count);

    // Points go with the square of their spacing on a surface, so the fade
    // grows with the root of how many too many were wanted.
    let wanted = f32(atomicLoad(&work[WANTED]) * args.groups);
    let room = f32(max(args.capacity, 1u));
    var scale = bitcast<f32>(atomicLoad(&work[FADE]));
    if (!(scale >= 1.0)) {
        scale = 1.0;
    }
    // Fewer cells are not to be had by fading, only fewer tiles.
    let overflowed = atomicLoad(&work[TILES]) > args.tiles_capacity;
    if (wanted > room || overflowed) {
        scale *= max(sqrt(wanted / room), 1.0) * 1.05;
    } else if (wanted < room * 0.5) {
        // As far back as would fill three quarters, half way at most, so
        // that a view which turns away from a crowd is soon fine again.
        scale = max(scale * clamp(sqrt(wanted / (room * 0.75)), 0.5, 0.98), 1.0);
    }
    atomicStore(&work[FADE], bitcast<u32>(min(scale, 1e6)));

    let pieces = count * args.slots;
    let tasks = folded(pieces, {TASK_GROUP}u);
    indirect[{TASKS_AT}] = tasks.x;
    indirect[{TASKS_AT} + 1] = tasks.y;
    indirect[{TASKS_AT} + 2] = 1u;
    indirect[{DRAW_AT}] = args.vertices;
    indirect[{DRAW_AT} + 1] = pieces;
    indirect[{DRAW_AT} + 2] = 0u;
    indirect[{DRAW_AT} + 3] = 0u;
    let counted = folded(pieces, {COUNT_GROUP}u);
    indirect[{COUNT_AT}] = counted.x;
    indirect[{COUNT_AT} + 1] = counted.y;
    indirect[{COUNT_AT} + 2] = 1u;
}
