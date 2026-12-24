// Copies which are places of a block, whatever they are of: whole chunks of a block are
// looked at first, and then only as many copies as there is room for. A chunk has up to
// a few thousand rows, and a chunk in one of the places is a unit.
//
// 1. `cs_units` finds the units which can be seen and counts them by how large their
//    copies are.
// 2. `cs_fit` finds from which size on copies are thinned out so that the rest fits.
// 3. `cs_spread` cuts each unit into groups of 64 copies. Of near ones those are
//    clusters. Of far ones they are the first copies in the order they are thinned out
//    in, so the others are never read.
// 4. `cs_copies` culls the copies of each group.

// What the culling keeps between its steps.
struct Work {
    // From how many pixels on copies are thinned out, and to which part at least.
    thin_pixels: f32,
    thin_least: f32,
    // How many units are seen, how many groups and copies they are.
    units: atomic<u32>,
    groups: atomic<u32>,
    copies: atomic<u32>,
    // How many units have copies of each size, see `bin_of`.
    bins: array<atomic<u32>, BINS>,
    // Two words for each unit, `args.units` of them, then three for each group.
    list: array<u32>,
}

// Of a group which is made of the first copies in the order of `ranks`.
const FAR: u32 = 0x80000000u;

// Copies may be thinned out to this part of them where there is no room for more. Less than
// one of a unit is one of some units, see `offset_of`.
const LEAST_OF_ALL: f32 = 1.0 / 65536.0;

@group(0) @binding(5) var<storage, read_write> work: Work;
@group(0) @binding(6) var<storage, read> clusters: array<Cluster>;
// The arguments of the step after this one.
@group(1) @binding(0) var<storage, read_write> next: array<atomic<u32>, 3>;

fn thin_pixels() -> f32 {
    return work.thin_pixels;
}

fn thin_least() -> f32 {
    return work.thin_least;
}

// Four bins for each time the size doubles. The last ones are for all which are larger.
fn bin_of(pixels: f32) -> u32 {
    return u32(clamp(floor(log2(max(pixels, 1e-6)) * 4.0) + 20.0, 0.0, f32(BINS - 1u)));
}

// How large the largest copies of a bin are.
fn bin_pixels(bin: u32) -> f32 {
    return exp2((f32(bin) - 19.0) * 0.25);
}

// `value % args.chunks.rows`, for less than 2^22.
fn in_chunk(value: u32) -> u32 {
    return value - u32((f32(value) + 0.5) * args.chunks.share) * args.chunks.rows;
}

// Where the cluster of a block is in one of its places.
fn cluster_at(cluster: Cluster, t: Similarity) -> Cluster {
    let scale = abs(t.scale);
    return Cluster(
        quat_rotate(t.rotation, cluster.center) * t.scale + t.offset,
        select(cluster.radius * scale + 1e-4, -1.0, cluster.radius < 0.0),
        cluster.largest * scale + 1e-4,
    );
}

@compute @workgroup_size(64)
fn cs_units(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let unit = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (unit >= args.units) {
        return;
    }
    let at_place = unit / args.chunks.count;
    let chunk = unit - at_place * args.chunks.count;
    let place = row_at(args.places_offset + at_place * ROW_WORDS);
    let seen = cluster_seen(cluster_at(clusters[args.clusters + chunk], place.transform));
    // The last copies which stay are drawn at most so many times as large.
    if (!seen.any || seen.pixels < args.min_pixels * sqrt(LEAST_OF_ALL)) {
        return;
    }
    let at = atomicAdd(&work.units, 1u) * 2u;
    work.list[at] = unit;
    work.list[at + 1u] = bitcast<u32>(seen.pixels);
    atomicAdd(&work.bins[bin_of(seen.pixels)], 1u);
}

// Lets the next step have at least so many workgroups. They are zero before.
fn ask_for(workgroups: u32) {
    atomicMax(&next[0], min(workgroups, WORKGROUPS_PER_ROW));
    atomicMax(&next[1], (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW);
    atomicMax(&next[2], 1u);
}

var<workgroup> wanted: array<f32, 64>;

// How many times as early the copies are thinned out for each thread of `cs_fit`.
fn factor_of(lane: u32) -> f32 {
    return exp2(f32(lane) * 0.125);
}

fn least_of(factor: f32) -> f32 {
    return max(THIN_LEAST / (factor * factor), LEAST_OF_ALL);
}

fn part_of(pixels: f32, factor: f32) -> f32 {
    return min(thin_part_of(pixels, args.thin_pixels * factor, least_of(factor)), 1.0);
}

@compute @workgroup_size(64)
fn cs_fit(@builtin(local_invocation_index) lane: u32) {
    var sum = 0.0;
    for (var bin = 0u; bin < BINS; bin++) {
        let units = atomicLoad(&work.bins[bin]);
        if (units > 0u) {
            let part = part_of(bin_pixels(bin), factor_of(lane));
            sum += f32(units) * part * f32(args.chunks.rows);
        }
    }
    wanted[lane] = sum;
    workgroupBarrier();
    if (lane != 0u) {
        return;
    }
    // Some room for what is rounded and in between two factors.
    let room = f32(args.room) * 0.95;
    var step = 0u;
    while (step < 63u && wanted[step] > room) {
        step++;
    }
    var factor = factor_of(step);
    if (step > 0u && wanted[step] < room) {
        // In between, so that nothing jumps while the camera moves.
        let more = wanted[step - 1u];
        let along = (more - room) / (more - wanted[step]);
        factor = exp2((f32(step - 1u) + along) * 0.125);
    }
    work.thin_pixels = args.thin_pixels * factor;
    work.thin_least = least_of(factor);
    let workgroups = (atomicLoad(&work.units) + 63u) / 64u;
    ask_for(workgroups);
}

@compute @workgroup_size(64)
fn cs_spread(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let entry = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (entry >= atomicLoad(&work.units)) {
        return;
    }
    let unit = work.list[entry * 2u];
    let pixels = bitcast<f32>(work.list[entry * 2u + 1u]);
    var part = 1.0;
    if (pixels < thin_pixels()) {
        part = min(thin_part(pixels), 1.0);
    }
    let staying = ceil(part * f32(args.chunks.rows) - offset_of(unit));
    let copies = min(u32(max(staying, 0.0)), args.chunks.rows);
    if (copies == 0u) {
        return;
    }
    // What does not fit even so is left out: never more than the lists have room for.
    if (atomicAdd(&work.copies, copies) + copies > args.room) {
        return;
    }
    let clusters_each = args.chunks.rows / CLUSTER_COPIES;
    let count = min((copies + CLUSTER_COPIES - 1u) / CLUSTER_COPIES, clusters_each);
    let far = count < clusters_each;
    let turn = turn_of(unit);
    let first = atomicAdd(&work.groups, count);
    for (var group = 0u; group < count; group++) {
        let start = group * CLUSTER_COPIES;
        // The rank of the first row of a near group, the row of the first rank of a far
        // one: from there on, each of the others is a step further.
        var base = in_chunk(in_chunk(start * args.chunks.step) + turn);
        if (far) {
            base = in_chunk((start + args.chunks.rows - turn) % args.chunks.rows * args.chunks.step_back);
        }
        let at = args.units * 2u + (first + group) * 3u;
        work.list[at] = unit;
        work.list[at + 1u] = group | select(0u, FAR, far);
        work.list[at + 2u] = base;
    }
    let all = first + count;
    ask_for(all);
}

// Which copies of a unit stay follows from their rank, `(row * step + turn) % chunk`: that
// goes over every rank once and leaves out evenly, and each unit starts somewhere else.
// The other way around it is `(rank - turn) * step_back % chunk`.
fn turn_of(unit: u32) -> u32 {
    return pcg(unit) % args.chunks.rows;
}

// How far rank 0 of a unit is from staying always, against the next rank: so where less
// than one copy of each unit stays on average, as many units have one as it takes.
fn offset_of(unit: u32) -> f32 {
    return (f32(pcg(unit) >> 16u) + 0.5) / 65536.0;
}

@compute @workgroup_size(64)
fn cs_copies(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let group = id.x + id.y * WORKGROUPS_PER_ROW;
    if (group >= atomicLoad(&work.groups)) {
        return;
    }
    let at = args.units * 2u + group * 3u;
    let unit = work.list[at];
    let which = work.list[at + 1u] & ~FAR;
    let far = (work.list[at + 1u] & FAR) != 0u;
    let base = work.list[at + 2u];
    let at_place = unit / args.chunks.count;
    let chunk = unit - at_place * args.chunks.count;
    let place = row_at(args.places_offset + at_place * ROW_WORDS).transform;
    var most = 3e38;
    if (!far) {
        let cluster = clusters[chunk * (args.chunks.rows / CLUSTER_COPIES) + which];
        let seen = cluster_seen(cluster_at(cluster, place));
        if (!seen.any) {
            return;
        }
        most = seen.pixels;
    }
    let here = which * CLUSTER_COPIES + lane;
    let other = in_chunk(base + lane * select(args.chunks.step, args.chunks.step_back, far));
    let rank = (f32(select(other, here, far)) + offset_of(unit)) * args.chunks.share;
    let row = chunk * args.chunks.rows + select(here, other, far);
    var found = Visible(NOT_VISIBLE, 0.0);
    if (row < args.rows && !thinned_out(rank, most)) {
        found = copy_seen(place, row, rank);
    }
    let taken = visible_take(lane, found.list, 1u);
    if (found.list != NOT_VISIBLE) {
        visible_put(at_place * args.rows + row, found, taken, args.room);
    }
}

fn copy_seen(place: Similarity, index: u32, rank: f32) -> Visible {
    let row = row_at(args.rows_offset + index * ROW_WORDS);
    let sphere = spheres[row.group];
    if (sphere.w < 0.0) {
        // An empty group: there is nothing to draw.
        return Visible(NOT_VISIBLE, 0.0);
    }
    let around = copy_sphere(place, sphere_within(row.transform, sphere));
    return visible_of(around.xyz, around.w, abs(place.scale * row.transform.scale), rank);
}

@compute @workgroup_size(1)
fn cs_finish() {
    indirect[0] = args.vertices;
    indirect[1] = visible_looked_at() * args.slots;
    indirect[2] = 0u;
    indirect[3] = 0u;
}
