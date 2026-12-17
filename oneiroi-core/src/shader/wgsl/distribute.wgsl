// Points spread over shapes: the tree of cells every element is cut into,
// and the one candidate each cell holds. The same as `distribute` of
// oneiroi-nodes, which is the reference: every number here is computed in
// the same order there.
//
// Before this: `DISTRIBUTE_DIMS`, and of the element at `index`
// `fn distribute_position(index: u32, p: vec3<f32>) -> vec3<f32>` and
// `fn distribute_frame(index: u32, p: vec3<f32>) -> DistributeFrame`.

struct DistributeFrame {
    position: vec3<f32>,
    tangent: vec3<f32>,
    normal: vec3<f32>,
}

// Where a candidate is in the tree of its element, all its hash is made of.
struct DistributeId {
    group: u32,
    element: u32,
    base: vec3<u32>,
    level: u32,
    cell: vec3<u32>,
}

// What is measured of an element before points are spread over it.
struct DistributeMeasure {
    // Its length, area or volume.
    size: f32,
    // The most a unit of its parameters stretches, with room to spare.
    stretch: f32,
    // Its length along each parameter.
    extent: vec3<f32>,
    // How many cells its base grid has along each parameter.
    base: vec3<u32>,
    // How deep its tree goes, and how much of the deepest level is kept.
    deepest: u32,
    fraction: f32,
}

const DISTRIBUTE_STEP: f32 = 1e-3;
const DISTRIBUTE_MAX_LEVEL: u32 = 16u;
const DISTRIBUTE_MAX_BASE: u32 = 256u;
const DISTRIBUTE_PIECES: u32 = 4u;

// What `Strategy` and `Spacing` are as words.
const DISTRIBUTE_RANDOM: u32 = 0u;
const DISTRIBUTE_GRID: u32 = 1u;
const DISTRIBUTE_GRID_RANDOM: u32 = 2u;
const DISTRIBUTE_FOLLOW_SURFACE: u32 = 1u;

fn distribute_pcg(value: u32) -> u32 {
    let state = value * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn distribute_mix(hash: u32, word: u32) -> u32 {
    return distribute_pcg(hash ^ word);
}

fn distribute_hash(id: DistributeId, seed: u32) -> u32 {
    var hash = 0x9e3779b9u;
    hash = distribute_mix(hash, seed);
    hash = distribute_mix(hash, id.group);
    hash = distribute_mix(hash, id.element);
    hash = distribute_mix(hash, id.base.x);
    hash = distribute_mix(hash, id.base.y);
    hash = distribute_mix(hash, id.base.z);
    hash = distribute_mix(hash, id.level);
    hash = distribute_mix(hash, id.cell.x);
    hash = distribute_mix(hash, id.cell.y);
    hash = distribute_mix(hash, id.cell.z);
    return hash;
}

fn distribute_unit(hash: u32) -> f32 {
    return f32(hash >> 8u) * (1.0 / 16777216.0);
}

fn distribute_normalized(v: vec3<f32>) -> vec3<f32> {
    let length = length(v);
    if (!(length > 0.0)) {
        return vec3<f32>(0.0);
    }
    return v / length;
}

// How much length, area or volume the parameters become at `p`.
fn distribute_stretch(index: u32, p: vec3<f32>) -> f32 {
    var derivative: array<vec3<f32>, 3>;
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        var low = p;
        var high = p;
        low[axis] = max(p[axis] - DISTRIBUTE_STEP, 0.0);
        high[axis] = min(p[axis] + DISTRIBUTE_STEP, 1.0);
        let span = high[axis] - low[axis];
        derivative[axis] = (distribute_position(index, high) - distribute_position(index, low)) / span;
    }
    if (DISTRIBUTE_DIMS == 1u) {
        return length(derivative[0]);
    }
    if (DISTRIBUTE_DIMS == 2u) {
        return length(cross(derivative[0], derivative[1]));
    }
    return abs(dot(cross(derivative[0], derivative[1]), derivative[2]));
}

fn distribute_gauss(index: u32) -> vec2<f32> {
    let piece = index / 3u;
    var at = 0.5;
    var weight = 8.0 / 18.0;
    if (index % 3u == 0u) {
        at = 0.11270167;
        weight = 5.0 / 18.0;
    } else if (index % 3u == 2u) {
        at = 0.88729833;
        weight = 5.0 / 18.0;
    }
    return vec2<f32>((f32(piece) + at) / f32(DISTRIBUTE_PIECES), weight / f32(DISTRIBUTE_PIECES));
}

// How many candidates of the deepest level are kept, and how deep the
// tree goes, for `wanted` candidates in a cell of the base grid.
fn distribute_depth(measure: ptr<function, DistributeMeasure>, wanted: f32) {
    if (wanted <= 1.0) {
        (*measure).deepest = 0u;
        (*measure).fraction = max(wanted, 0.0);
        return;
    }
    let children = f32(1u << DISTRIBUTE_DIMS);
    var level = 1u;
    var above = 1.0;
    while (level < DISTRIBUTE_MAX_LEVEL && above * children < wanted) {
        level += 1u;
        above *= children;
    }
    (*measure).deepest = level;
    (*measure).fraction = clamp((wanted - above) / (above * (children - 1.0)), 0.0, 1.0);
}

fn distribute_measure(index: u32, density: f32, strategy: u32, spacing: u32) -> DistributeMeasure {
    let per_axis = DISTRIBUTE_PIECES * 3u;
    var count = 1u;
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        count *= per_axis;
    }
    var size = 0.0;
    var most = 0.0;
    for (var i = 0u; i < count; i++) {
        var p = vec3<f32>(0.0);
        var weight = 1.0;
        var rest = i;
        for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
            let place = distribute_gauss(rest % per_axis);
            rest /= per_axis;
            p[axis] = place.x;
            weight *= place.y;
        }
        let s = distribute_stretch(index, p);
        size += s * weight;
        most = max(most, s);
    }

    var extent = vec3<f32>(0.0);
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        var last = vec3<f32>(0.0);
        for (var step = 0u; step <= 8u; step++) {
            var p = vec3<f32>(0.5);
            p[axis] = f32(step) / 8.0;
            let position = distribute_position(index, p);
            if (step > 0u) {
                extent[axis] += distance(position, last);
            }
            last = position;
        }
    }

    var measure: DistributeMeasure;
    measure.size = size;
    measure.stretch = most * 1.1;
    measure.extent = extent;
    measure.base = vec3<u32>(1u);
    if (spacing != DISTRIBUTE_FOLLOW_SURFACE) {
        var shortest = 3.4028235e38;
        for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
            shortest = min(shortest, extent[axis]);
        }
        if (shortest > 0.0) {
            for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
                measure.base[axis] = clamp(u32(floor(extent[axis] / shortest + 0.5)), 1u, DISTRIBUTE_MAX_BASE);
            }
        }
    }
    var cells = 1u;
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        cells *= measure.base[axis];
    }
    var wanted = density * size;
    if (strategy == DISTRIBUTE_RANDOM) {
        wanted = density * measure.stretch;
    }
    wanted = wanted / f32(cells);
    measure.deepest = 0u;
    measure.fraction = 0.0;
    if (wanted > 0.0 && size > 0.0) {
        distribute_depth(&measure, wanted);
    }
    return measure;
}

// Where in its cell of the base grid the candidate of `cell` at `level` is.
fn distribute_place(cell: vec3<u32>, level: u32, hash: u32, strategy: u32, jitter: f32) -> vec3<f32> {
    let size = 1.0 / f32(1u << level);
    var local = vec3<f32>(0.0);
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        let corner = f32(cell[axis]) * size;
        let random = distribute_unit(distribute_pcg(hash ^ (2u + axis)));
        if (strategy == DISTRIBUTE_RANDOM) {
            if (level == 0u) {
                local[axis] = random;
            } else {
                local[axis] = f32(cell[axis] >> 1u) * size * 2.0 + random * size * 2.0;
            }
        } else if (strategy == DISTRIBUTE_GRID) {
            local[axis] = corner;
        } else {
            local[axis] = corner + (random - 0.5) * clamp(jitter, 0.0, 1.0) * size;
        }
    }
    return local;
}

// Whether the candidate `id` of the element at `index` is a point, and
// where it is in the parameters of the element.
struct DistributeCandidate {
    kept: bool,
    p: vec3<f32>,
}

fn distribute_candidate(
    index: u32,
    measure: DistributeMeasure,
    id: DistributeId,
    seed: u32,
    strategy: u32,
    jitter: f32,
) -> DistributeCandidate {
    var candidate = DistributeCandidate(false, vec3<f32>(0.0));
    if (id.level > 0u) {
        // The first child of a cell has the place of its parent.
        var first = true;
        for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
            first = first && (id.cell[axis] & 1u) == 0u;
        }
        if (first) {
            return candidate;
        }
    }
    let hash = distribute_hash(id, seed);
    if (id.level == measure.deepest && distribute_unit(distribute_pcg(hash ^ 1u)) >= measure.fraction) {
        return candidate;
    }
    let local = distribute_place(id.cell, id.level, hash, strategy, jitter);
    var p = vec3<f32>(0.0);
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {
        p[axis] = clamp((f32(id.base[axis]) + local[axis]) / f32(measure.base[axis]), 0.0, 1.0);
    }
    if (strategy == DISTRIBUTE_RANDOM) {
        let s = distribute_stretch(index, p);
        if (distribute_unit(distribute_pcg(hash ^ 5u)) * measure.stretch >= s) {
            return candidate;
        }
    }
    candidate.kept = true;
    candidate.p = p;
    return candidate;
}
