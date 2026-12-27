// References which are places of a block, whatever they are of: whole sections of a block are
// looked at first, and then only as many references as there is room for. A section has up to
// a few thousand rows, and a section in one of the places is a unit.
//
// 1. `cs_units` finds the units which can be seen and counts them by how large their
//    references are. Of places which are in places themselves `cs_outer` and `cs_open` do.
// 2. `cs_fit` finds from which size on references are thinned out so that the rest fits.
// 3. `cs_spread` cuts each unit into packets of 64 references. Of near ones those are
//    clusters. Of far ones they are the first references in the order they are thinned out
//    in, so the others are never read. Where only a few are left, they are listed one by
//    one, or most threads of a workgroup would have none.
// 4. `cs_references` culls the references to each packet, and 64 at a time those which are listed.

// What the culling keeps between its steps.
struct Work {
    // From how many pixels on references are thinned out, and to which part at least.
    thin_pixels: f32,
    thin_least: f32,
    // How many units are seen, how many packets and references they are.
    units: atomic<u32>,
    packets: atomic<u32>,
    references: atomic<u32>,
    loose: atomic<u32>,
    // How many workgroups `cs_references` needs for both.
    workgroups: atomic<u32>,
    // Of places in places: how many times up to 64 units are looked at, how many units
    // those are, and how many got a row for the view.
    outer_seen: atomic<u32>,
    outer_units: atomic<u32>,
    opened: atomic<u32>,
    // How many units have references to each size, see `bin_of`.
    bins: array<atomic<u32>, BINS>,
    // Two words for each reference without a packet, `args.room` of them, then two for each unit,
    // `args.units` of them, then three for each packet, and last what `cs_outer` found.
    list: array<u32>,
}

// What stands for a unit which there is no room for.
const NO_ENTRY: u32 = 0xffffffffu;

// Of a packet which is made of the first references in the order of `ranks`.
const FAR: u32 = 0x80000000u;

// Up to so many references which would be a packet of their own are listed instead.
const MOST_LOOSE: u32 = 16u;

// References may be thinned out to this part of them where there is no room for more. Less than
// one of a unit is one of some units, see `offset_of`.
const LEAST_OF_ALL: f32 = 1.0 / 1048576.0;

// So many pixels across are at least those which stay of far references. With `THIN_LEAST` of
// them alone they would get smaller again, and all of a city be gone from one step to the
// next while it still covers much of the picture.
const LEAST_DRAWN: f32 = 1.5;

@group(0) @binding(5) var<storage, read_write> work: Work;
@group(0) @binding(6) var<storage, read> clusters: array<Cluster>;
// The arguments of the step after this one.
@group(1) @binding(0) var<storage, read_write> next: array<atomic<u32>, 3>;

// A section of the block in one place.
struct Unit {
    // Which one of all, the same in every frame.
    unit: u32,
    section: u32,
    // Which place it is in, as the draw counts them.
    at_place: u32,
    place: Similarity,
}

fn thin_pixels() -> f32 {
    return work.thin_pixels;
}

fn thin_least(pixels: f32) -> f32 {
    return least_for(pixels, work.thin_least);
}

fn least_for(pixels: f32, least: f32) -> f32 {
    let side = pixels / LEAST_DRAWN;
    return max(min(least, (1.0 + THIN_GROWING) * side * side), LEAST_OF_ALL);
}

// Four bins for each time the size doubles. The last ones are for all which are larger.
fn bin_of(pixels: f32) -> u32 {
    return u32(clamp(floor(log2(max(pixels, 1e-9)) * 4.0) + 44.0, 0.0, f32(BINS - 1u)));
}

// How large the largest references to a bin are.
fn bin_pixels(bin: u32) -> f32 {
    return exp2((f32(bin) - 43.0) * 0.25);
}

// `value % args.sections.rows`, for less than 2^22.
fn in_section(value: u32) -> u32 {
    return value - u32((f32(value) + 0.5) * args.sections.share) * args.sections.rows;
}

// Lets the next step have at least so many workgroups. They are zero before.
fn ask_for(workgroups: u32) {
    atomicMax(&next[0], min(workgroups, WORKGROUPS_PER_ROW));
    atomicMax(&next[1], (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW);
    atomicMax(&next[2], 1u);
}

fn list_unit(at: u32, unit: u32, pixels: f32) {
    let base = (args.room + at) * 2u;
    work.list[base] = unit;
    work.list[base + 1u] = bitcast<u32>(pixels);
}

fn packet_at(packet: u32) -> u32 {
    return (args.room + args.units) * 2u + packet * 3u;
}

var<workgroup> wanted: array<f32, 64>;
// How many steps are left behind the first one that fits.
var<workgroup> left: atomic<u32>;

// What the threads of `cs_fit` try, from the most references to the fewest. First far references
// are thinned out further than to `THIN_LEAST`: those are far smaller than `thin_pixels`,
// and only drawn as large as that then. Only after that near ones are thinned out as well,
// where each one says more.
const STEPS_FAR: f32 = 24.0;

fn least_of(step: f32) -> f32 {
    return THIN_LEAST * exp2(-0.5 * min(step, STEPS_FAR));
}

fn pixels_of(step: f32) -> f32 {
    return args.thin_pixels * exp2(max(step - STEPS_FAR, 0.0) / 6.0);
}

fn part_of(pixels: f32, step: f32) -> f32 {
    return min(thin_part_of(pixels, pixels_of(step), least_for(pixels, least_of(step))), 1.0);
}

// How many references are drawn at most with `step`. As long as only small ones are thinned
// out, half of the room is enough: more of those can't be told apart, but each takes time.
// More is for views in which larger references would be missing, and all of it from where those
// of twice `thin_pixels` would be, `STEPS_NEAR` steps on.
const STEPS_NEAR: f32 = 6.0;

fn room_of(step: f32) -> f32 {
    let near = clamp((step - STEPS_FAR) / STEPS_NEAR, 0.0, 1.0);
    // Some room for what is rounded and in between two steps.
    return min(f32(args.room), f32(MOST_SEEN) * mix(0.5, 1.0, near)) * 0.95;
}

@compute @workgroup_size(64)
fn cs_fit(@builtin(local_invocation_index) lane: u32) {
    var sum = 0.0;
    for (var bin = 0u; bin < BINS; bin++) {
        let units = atomicLoad(&work.bins[bin]);
        if (units > 0u) {
            let part = part_of(bin_pixels(bin), f32(lane));
            sum += f32(units) / part_listed(bin) * part * f32(args.sections.rows);
        }
    }
    // How many too many they are.
    let over = sum - room_of(f32(lane));
    wanted[lane] = over;
    // Not a loop over `wanted`, which DXC makes a shader of that its own validation
    // turns down.
    if (over <= 0.0) {
        atomicMax(&left, 63u - lane);
    }
    workgroupBarrier();
    if (lane != 0u) {
        return;
    }
    let step = 63u - atomicLoad(&left);
    var at = f32(step);
    if (step > 0u && wanted[step] < 0.0) {
        // In between, so that nothing jumps while the camera moves.
        let more = wanted[step - 1u];
        at = f32(step - 1u) + more / (more - wanted[step]);
    }
    // Zero before, but for the second culling of a frame. That draws what is beside what the first
    // one drew, so it thins out no less.
    let thin_least = work.thin_least;
    work.thin_pixels = max(work.thin_pixels, pixels_of(at));
    work.thin_least = min(least_of(at), select(1.0, thin_least, thin_least > 0.0));
    let workgroups = (min(atomicLoad(&work.units), args.units) + 63u) / 64u;
    ask_for(workgroups);
}

@compute @workgroup_size(64)
fn cs_spread(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let entry = (id.x + id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    if (entry >= min(atomicLoad(&work.units), args.units)) {
        return;
    }
    let listed = (args.room + entry) * 2u;
    let unit = work.list[listed];
    let pixels = bitcast<f32>(work.list[listed + 1u]);
    var part = 1.0;
    if (pixels < thin_pixels()) {
        part = min(thin_part(pixels), 1.0);
    }
    let staying = ceil(part * f32(args.sections.rows) - offset_of(unit));
    let references = min(u32(max(staying, 0.0)), args.sections.rows);
    if (references == 0u) {
        return;
    }
    // What does not fit even so is left out: never more than the lists have room for.
    if (atomicAdd(&work.references, references) + references > args.room) {
        return;
    }
    let clusters_each = args.sections.rows / CLUSTER_REFERENCES;
    var count = min((references + CLUSTER_REFERENCES - 1u) / CLUSTER_REFERENCES, clusters_each);
    let turn = turn_of(unit);
    let known_by = unit_entry(unit);
    if (known_by == NO_ENTRY) {
        return;
    }
    var loose = references % CLUSTER_REFERENCES;
    if (loose > MOST_LOOSE || (count == clusters_each && count > 1u)) {
        loose = 0u;
    }
    let far = count < clusters_each || loose > 0u;
    var workgroups = 0u;
    if (loose > 0u) {
        count--;
        let first = atomicAdd(&work.loose, loose);
        for (var i = 0u; i < loose; i++) {
            work.list[(first + i) * 2u] = known_by;
            work.list[(first + i) * 2u + 1u] = count * CLUSTER_REFERENCES + i;
        }
        // Those which this unit is the first to need: all units together ask for as many
        // as all of theirs take.
        workgroups = (first + loose + 63u) / 64u - (first + 63u) / 64u;
    }
    workgroups += count;
    if (workgroups > 0u) {
        ask_for(atomicAdd(&work.workgroups, workgroups) + workgroups);
    }
    if (count == 0u) {
        return;
    }
    let first = atomicAdd(&work.packets, count);
    for (var packet = 0u; packet < count; packet++) {
        let start = packet * CLUSTER_REFERENCES;
        // The rank of the first row of a near packet, the row of the first rank of a far
        // one: from there on, each of the others is a step further.
        var base = in_section(in_section(start * args.sections.step) + turn);
        if (far) {
            base = row_of(start, turn);
        }
        let at = packet_at(first + packet);
        work.list[at] = known_by;
        work.list[at + 1u] = packet | select(0u, FAR, far);
        work.list[at + 2u] = base;
    }
}

// Which references to a unit stay follows from their rank, `(row * step + turn) % section`: that
// goes over every rank once and leaves out evenly, and each unit starts somewhere else.
// The other way around it is `(rank - turn) * step_back % section`.
//
// Rows which are laid in rows themselves, like bricks, would be left out in stripes that
// way. So the 64 rows of each cluster are mixed before, see `mixed`.
fn turn_of(unit: u32) -> u32 {
    return pcg(unit) % args.sections.rows;
}

// The row with `rank` before it is mixed.
fn row_of(rank: u32, turn: u32) -> u32 {
    return in_section((rank + args.sections.rows - turn) % args.sections.rows * args.sections.step_back);
}

// How the rows of the cluster which `row` is in are mixed.
fn mixing(unit: u32, row: u32) -> u32 {
    return pcg(unit ^ (row / CLUSTER_REFERENCES * 0x9e3779b9u));
}

// Where `row` ends up in its cluster: every one somewhere else.
fn mixed(row: u32, mixing: u32) -> u32 {
    var x = (row + mixing) & 63u;
    x ^= x >> 3u;
    x = (x * 27u) & 63u;
    x ^= x >> 3u;
    x = (x + (mixing >> 8u)) & 63u;
    return (row & ~63u) | x;
}

// The other way around.
fn unmixed(row: u32, mixing: u32) -> u32 {
    var x = (row - (mixing >> 8u)) & 63u;
    x ^= x >> 3u;
    x = (x * 19u) & 63u;
    x ^= x >> 3u;
    x = (x - mixing) & 63u;
    return (row & ~63u) | x;
}

// How far rank 0 of a unit is from staying always, against the next rank: so where less
// than one reference to each unit stays on average, as many units have one as it takes.
fn offset_of(unit: u32) -> f32 {
    return (f32(pcg(unit) >> 8u) + 0.5) / 16777216.0;
}

@compute @workgroup_size(64)
fn cs_references(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let workgroup = id.x + id.y * WORKGROUPS_PER_ROW;
    let packets = atomicLoad(&work.packets);
    if (workgroup >= packets) {
        // In the same dispatch as the packets: a second one would wait for the first, as
        // both write to the same lists.
        let reference = loose_reference((workgroup - packets) * 64u + lane);
        remember_hidden(reference.unit);
        put_reference(lane, reference.unit, reference.ranked, 3e38);
        return;
    }
    let at = packet_at(workgroup);
    let unit = unit_of(work.list[at]);
    let which = work.list[at + 1u] & ~FAR;
    let far = (work.list[at + 1u] & FAR) != 0u;
    let base = work.list[at + 2u];
    remember_hidden(unit);
    var most = 3e38;
    if (!far) {
        let cluster = clusters[unit.section * (args.sections.rows / CLUSTER_REFERENCES) + which];
        let seen = cluster_seen(cluster_at(cluster, unit.place));
        if (!seen.any) {
            count_hidden_references(lane);
            return;
        }
        most = seen.pixels;
    }
    let here = which * CLUSTER_REFERENCES + lane;
    var reference = Ranked(here, 0u);
    if (far) {
        let row = in_section(base + lane * args.sections.step_back);
        reference = Ranked(mixed(row, mixing(unit.unit, row)), here);
    } else {
        let row = unmixed(lane, mixing(unit.unit, here));
        reference.rank = in_section(base + row * args.sections.step);
    }
    put_reference(lane, unit, reference, most);
}

struct LooseReference {
    unit: Unit,
    ranked: Ranked,
}

// The one which is listed at `at`, beyond every block if there is none.
fn loose_reference(at: u32) -> LooseReference {
    if (at >= atomicLoad(&work.loose)) {
        let none = Unit(0u, 0u, 0u, Similarity(vec4<f32>(0.0), vec3<f32>(0.0), 0.0));
        return LooseReference(none, Ranked(NO_ROW, 0u));
    }
    let unit = unit_of(work.list[at * 2u]);
    let rank = work.list[at * 2u + 1u];
    let row = row_of(rank, turn_of(unit.unit));
    return LooseReference(unit, Ranked(mixed(row, mixing(unit.unit, row)), rank));
}

// A row of a section, and when it is left out.
struct Ranked {
    row: u32,
    rank: u32,
}

const NO_ROW: u32 = 0x40000000u;

// Every thread of a workgroup has to call it, once.
fn put_reference(lane: u32, unit: Unit, reference: Ranked, most: f32) {
    let rank = (f32(reference.rank) + offset_of(unit.unit)) * args.sections.share;
    let row = unit.section * args.sections.rows + reference.row;
    var found = Visible(NOT_VISIBLE, 0.0);
    if (row < args.rows && !thinned_out(rank, most)) {
        found = reference_seen(unit.place, row, rank);
    }
    count_hidden_references(lane);
    let taken = visible_take(lane, found.list, 1u);
    if (found.list != NOT_VISIBLE) {
        visible_put(unit.at_place * args.rows + row, found, taken, args.room);
    }
}

fn reference_seen(place: Similarity, index: u32, rank: f32) -> Visible {
    let row = row_at(args.rows_offset + index * ROW_WORDS);
    let sphere = spheres[row.group];
    if (sphere.w < 0.0) {
        // An empty group: there is nothing to draw.
        return Visible(NOT_VISIBLE, 0.0);
    }
    let around = reference_sphere(place, sphere_within(row.transform, sphere));
    return visible_of(around.xyz, around.w, abs(place.scale * row.transform.scale), rank);
}

@compute @workgroup_size(1)
fn cs_finish() {
    indirect[0] = args.vertices;
    indirect[1] = visible_looked_at() * args.slots;
    indirect[2] = 0u;
    indirect[3] = 0u;
}
