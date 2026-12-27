
// The NURBS node: the segments of every curve, made from its control
// points and knots the same way `extract_segments` makes them on the CPU.
// The CPU hands over where the segments of each curve start (`starts`)
// and the knot span of every segment (`spans`). A pass makes every segment
// on its own, then each is joined with those of its curve before it.

fn nurbs_points(curve: u32) -> u32 {
    return in_points_end(curve) - in_points_start(curve);
}

// Knot `k` of a curve: of the group of knots with the same index, or the
// last group, or clamped and uniform without any knots.
fn nurbs_knot(curve: u32, k: u32) -> f32 {
    if (in_knots_len() == 0u) {
        let segments = max(nurbs_points(curve), 4u) - 3u;
        return f32(min(max(k, 3u) - 3u, segments)) / f32(segments);
    }
    let group = min(curve, in_knots_groups() - 1u);
    return in_knots(in_knots_start(group) + k);
}

// The first control point of a span, which it is computed relative to,
// as `span_origin`.
fn nurbs_origin(curve: u32, span: u32) -> vec3<f32> {
    let first = nurbs_point(in_points_start(curve) + span - 3u);
    if (first.w != 0.0) {
        return first.xyz / first.w;
    }
    return vec3<f32>(0.0);
}

// A control point in homogeneous coordinates.
fn nurbs_point(index: u32) -> vec4<f32> {
    let point = in_points(index);
    return vec4<f32>(point.position * point.weight, point.weight);
}

fn nurbs_moved(point: vec4<f32>, origin: vec3<f32>) -> vec4<f32> {
    return point - vec4<f32>(origin * point.w, 0.0);
}

// The basis of a span relative to `origin`, out of its Bézier points: the blossom at
// both of its ends, by inserting them as knots until each is there three times.
fn nurbs_basis(curve: u32, span: u32, origin: vec3<f32>) -> mat4x4<f32> {
    let first = in_points_start(curve) + span - 3u;
    let p0 = nurbs_moved(nurbs_point(first), origin);
    let p1 = nurbs_moved(nurbs_point(first + 1u), origin);
    let p2 = nurbs_moved(nurbs_point(first + 2u), origin);
    let p3 = nurbs_moved(nurbs_point(first + 3u), origin);
    let k0 = nurbs_knot(curve, span - 2u);
    let k1 = nurbs_knot(curve, span - 1u);
    let a = nurbs_knot(curve, span);
    let b = nurbs_knot(curve, span + 1u);
    let k4 = nurbs_knot(curve, span + 2u);
    let k5 = nurbs_knot(curve, span + 3u);
    // `a` is less than `b`, so no width is 0.
    let aab = p1 + (p2 - p1) * ((a - k1) / (k4 - k1));
    let abb = p1 + (p2 - p1) * ((b - k1) / (k4 - k1));
    let before = p0 + (p1 - p0) * ((a - k0) / (b - k0));
    let after = p2 + (p3 - p2) * ((b - a) / (k5 - a));
    let aaa = before + (aab - before) * ((a - k1) / (b - k1));
    let bbb = abb + (after - abb) * ((b - a) / (k4 - a));
    return mat4x4<f32>(bbb - aaa + (aab - abb) * 3.0, (aaa - aab * 2.0 + abb) * 3.0, (aab - aaa) * 3.0, aaa);
}

// The curve a segment belongs to, by a binary search through where the
// segments of each curve start.
fn nurbs_curve_of(index: u32) -> u32 {
    var low = 0u;
    var high = stage_starts_len() - 1u;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (stage_starts(middle) <= index) {
            low = middle;
        } else {
            high = middle;
        }
    }
    return low;
}

const NURBS_STEPS: u32 = 15u;

// A segment on its own, measured relative to its origin, where small numbers keep
// their precision.
fn unjoined_segment(index: u32) -> SpanSegment {
    let curve = nurbs_curve_of(index);
    let span = stage_spans(index);
    let origin = nurbs_origin(curve, span);
    let m = nurbs_basis(curve, span, origin);
    let local = CurveSegment(m, 0.0, 0.0, vec3<f32>(0.0), vec3<f32>(0.0));
    // The double reflection method, for the reference normal alone: how one normal
    // turns says it for all of them.
    var point = curve_point(local, 0.0);
    var tangent = curve_heading(local, 0.0, point);
    let start_tangent = tangent;
    var normal = curve_reference_normal(tangent);
    for (var step = 1u; step <= NURBS_STEPS; step++) {
        let u = f32(step) / f32(NURBS_STEPS);
        let next = curve_point(local, u);
        let next_tangent = curve_heading(local, u, next);
        let v1 = next.position - point.position;
        let c1 = dot(v1, v1);
        if (c1 > 1e-8) {
            let k1 = 2.0 / c1;
            let mirrored = normal - v1 * (k1 * dot(v1, normal));
            let v2 = next_tangent - (tangent - v1 * (k1 * dot(v1, tangent)));
            let c2 = dot(v2, v2);
            normal = mirrored - v2 * select(0.0, 2.0 / c2 * dot(v2, mirrored), c2 > 1e-8);
        }
        point = next;
        tangent = next_tangent;
    }
    let basis = mat4x4<f32>(
        m[0] + vec4<f32>(origin * m[0].w, 0.0),
        m[1] + vec4<f32>(origin * m[1].w, 0.0),
        m[2] + vec4<f32>(origin * m[2].w, 0.0),
        m[3] + vec4<f32>(origin * m[3].w, 0.0),
    );
    return SpanSegment(basis, start_tangent, curve_length_until(local, 1.0), tangent, normal);
}

// A turn in the plane across the tangent, as its cosine and sine, and a length.
const NURBS_STAYS: vec3<f32> = vec3<f32>(1.0, 0.0, 0.0);

// One after the other.
fn nurbs_then(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x, a.z + b.z);
}

// How a normal gets from the start of a segment to the start of the next one, both
// relative to the reference normal there, and how long the segment is.
fn nurbs_joint(index: u32) -> SegmentJoint {
    let made = stage_unjoined(index);
    let next = stage_unjoined(min(index + 1u, stage_unjoined_len() - 1u)).start_tangent;
    let reference = curve_reference_normal(next);
    let carried = curve_carried(made.end_tangent, next, made.end_normal);
    let turn = vec2<f32>(dot(carried, reference), dot(carried, cross(next, reference)));
    let len = length(turn);
    return SegmentJoint(vec3<f32>(select(vec2<f32>(1.0, 0.0), turn / len, len > 1e-30), made.length));
}

const NURBS_BLOCK: u32 = 16u;

// The joints from `start` to before `end`, of at most a block. All are read whether
// they are needed or not, so that they are all read at once.
fn nurbs_few(start: u32, end: u32) -> vec3<f32> {
    let last = stage_joints_len() - 1u;
    var joints: array<vec3<f32>, NURBS_BLOCK>;
    for (var k = 0u; k < NURBS_BLOCK; k++) {
        joints[k] = select(NURBS_STAYS, stage_joints(min(start + k, last)).turn, start + k < end);
    }
    for (var reach = 8u; reach > 0u; reach >>= 1u) {
        for (var k = 0u; k < reach; k++) {
            joints[k] = nurbs_then(joints[2u * k], joints[2u * k + 1u]);
        }
    }
    return joints[0];
}

// A block of joints, whichever curves they are of: only one within a single curve is
// asked for.
fn nurbs_block(index: u32) -> SegmentJoint {
    return SegmentJoint(nurbs_few(index * NURBS_BLOCK, min((index + 1u) * NURBS_BLOCK, stage_joints_len())));
}

// The joints from `first` to before `index`: to the next block, whole blocks, the rest.
fn nurbs_before(first: u32, index: u32) -> vec3<f32> {
    var sum = NURBS_STAYS;
    var at = first;
    while (at < index) {
        let block = at / NURBS_BLOCK;
        if (at % NURBS_BLOCK == 0u && at + NURBS_BLOCK <= index) {
            sum = nurbs_then(sum, stage_blocks(block).turn);
            at += NURBS_BLOCK;
        } else {
            let end = min((block + 1u) * NURBS_BLOCK, index);
            sum = nurbs_then(sum, nurbs_few(at, end));
            at = end;
        }
    }
    return sum;
}

// A segment joined with the pieces of its curve before it.
fn nurbs_segment(index: u32) -> CurveSegment {
    let made = stage_unjoined(index);
    let before = nurbs_before(stage_starts(nurbs_curve_of(index)), index);
    let turn = normalize(before.xy);
    let reference = curve_reference_normal(made.start_tangent);
    return CurveSegment(
        made.coefficients,
        made.length,
        before.z + made.length,
        reference * turn.x + cross(made.start_tangent, reference) * turn.y,
        made.end_normal * turn.x + cross(made.end_tangent, made.end_normal) * turn.y,
    );
}
