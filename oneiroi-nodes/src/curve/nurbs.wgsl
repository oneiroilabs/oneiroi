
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

// The basis of a span relative to `origin`, out of its Bézier points, as `bezier_points`.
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

// The shape of a span relative to `origin`, with nothing measured yet.
fn nurbs_local(curve: u32, span: u32, origin: vec3<f32>) -> CurveSegment {
    return CurveSegment(nurbs_basis(curve, span, origin), 0.0, 0.0, vec3<f32>(0.0), vec3<f32>(0.0));
}

// The tangent a normal is carried along with, as `heads`: x where the curve is
// just a point.
fn nurbs_heads(tangent: vec3<f32>) -> vec3<f32> {
    return select(tangent, vec3<f32>(1.0, 0.0, 0.0), all(tangent == vec3<f32>(0.0)));
}

// A segment on its own, as `UnjoinedSegment::new`: measured relative to its
// origin, where small numbers keep their precision. And how its normal turns to the
// one at the start of the next segment, so that joining only reads that.
fn unjoined_segment(index: u32) -> UnjoinedSegment {
    let curve = nurbs_curve_of(index);
    let span = stage_spans(index);
    let origin = nurbs_origin(curve, span);
    let local = nurbs_local(curve, span, origin);

    var point = curve_point(local, 0.0);
    var tangent = nurbs_heads(curve_tangent_of(local, 0.0, point));
    let start_tangent = tangent;
    var normal = curve_reference_normal(tangent);
    for (var step = 1u; step <= NURBS_STEPS; step++) {
        let u = f32(step) / f32(NURBS_STEPS);
        let next = curve_point(local, u);
        let next_tangent = nurbs_heads(curve_tangent_of(local, u, next));
        // Two mirrors, see `Transport::along`.
        let v1 = next.position - point.position;
        let c1 = dot(v1, v1);
        if (c1 > 1e-30) {
            let k1 = 2.0 / c1;
            let mirrored = normal - v1 * (k1 * dot(v1, normal));
            let v2 = next_tangent - (tangent - v1 * (k1 * dot(v1, tangent)));
            let c2 = dot(v2, v2);
            normal = mirrored - v2 * select(0.0, 2.0 / c2 * dot(v2, mirrored), c2 > 1e-8);
        }
        point = next;
        tangent = next_tangent;
    }
    let end_normal = curve_across(tangent, normal);

    var turn = vec2<f32>(1.0, 0.0);
    if (index + 1u < stage_starts(curve + 1u)) {
        let next_span = stage_spans(index + 1u);
        let next = nurbs_local(curve, next_span, nurbs_origin(curve, next_span));
        turn = nurbs_turn(tangent, end_normal, nurbs_heads(curve_tangent(next, 0.0)));
    }

    // The shape back where it is, as `translated`.
    let m = local.coefficients;
    let basis = mat4x4<f32>(
        m[0] + vec4<f32>(origin * m[0].w, 0.0),
        m[1] + vec4<f32>(origin * m[1].w, 0.0),
        m[2] + vec4<f32>(origin * m[2].w, 0.0),
        m[3] + vec4<f32>(origin * m[3].w, 0.0),
    );
    return UnjoinedSegment(basis, start_tangent, tangent, end_normal, turn, curve_length_until(local, 1.0));
}

// How far `normal` is turned from the reference normal at `next`, once it is carried
// there from the tangent `from_`: the cosine and the sine, as `turn_to`.
fn nurbs_turn(from_: vec3<f32>, normal: vec3<f32>, next: vec3<f32>) -> vec2<f32> {
    let reference = curve_reference_normal(next);
    let carried = curve_carried(from_, next, normal);
    let turn = vec2<f32>(dot(carried, reference), dot(carried, cross(next, reference)));
    let len = length(turn);
    return select(vec2<f32>(1.0, 0.0), turn / len, len > 1e-30);
}

// `normal` turned around `tangent`, with which it makes a right angle.
fn nurbs_turned(tangent: vec3<f32>, normal: vec3<f32>, turn: vec2<f32>) -> vec3<f32> {
    return normal * turn.x + cross(tangent, normal) * turn.y;
}

// Two turns, one after the other, with the lengths they cover in z.
fn nurbs_then(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x, a.z + b.z);
}

// What the segment `k` turns a normal, and its length, or nothing from `end` on.
fn nurbs_one(k: u32, end: u32, last: u32) -> vec3<f32> {
    let made = stage_unjoined(min(k, last));
    return select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(made.turn, made.length), k < end);
}

// What the segments from `start` to before `end` turn a normal, and their length, for
// at most `NURBS_RUN` of them. As many are read whether they are needed or
// not, so that all are read at once and not one after the other. Written out, as an
// array indexed in a loop made joining 4 to 7 times slower.
fn nurbs_few(start: u32, end: u32) -> vec3<f32> {
    let last = stage_unjoined_len() - 1u;
    let a0 = nurbs_one(start + 0u, end, last);
    let a1 = nurbs_one(start + 1u, end, last);
    let a2 = nurbs_one(start + 2u, end, last);
    let a3 = nurbs_one(start + 3u, end, last);
    let a4 = nurbs_one(start + 4u, end, last);
    let a5 = nurbs_one(start + 5u, end, last);
    let a6 = nurbs_one(start + 6u, end, last);
    let a7 = nurbs_one(start + 7u, end, last);
    let a8 = nurbs_one(start + 8u, end, last);
    let a9 = nurbs_one(start + 9u, end, last);
    let a10 = nurbs_one(start + 10u, end, last);
    let a11 = nurbs_one(start + 11u, end, last);
    let a12 = nurbs_one(start + 12u, end, last);
    let a13 = nurbs_one(start + 13u, end, last);
    let a14 = nurbs_one(start + 14u, end, last);
    let a15 = nurbs_one(start + 15u, end, last);
    let b0 = nurbs_then(a0, a1);
    let b1 = nurbs_then(a2, a3);
    let b2 = nurbs_then(a4, a5);
    let b3 = nurbs_then(a6, a7);
    let b4 = nurbs_then(a8, a9);
    let b5 = nurbs_then(a10, a11);
    let b6 = nurbs_then(a12, a13);
    let b7 = nurbs_then(a14, a15);
    let c0 = nurbs_then(b0, b1);
    let c1 = nurbs_then(b2, b3);
    let c2 = nurbs_then(b4, b5);
    let c3 = nurbs_then(b6, b7);
    let d0 = nurbs_then(c0, c1);
    let d1 = nurbs_then(c2, c3);
    return nurbs_then(d0, d1);
}

// `nurbs_few` of every `NURBS_RUN` segments, for long curves, whichever curves they are
// of: only runs within one curve are asked for.
fn nurbs_run(index: u32) -> SegmentRun {
    let sum = nurbs_few(index * NURBS_RUN, min((index + 1u) * NURBS_RUN, stage_unjoined_len()));
    return SegmentRun(sum.xy, sum.z);
}

// `nurbs_few` of any number of segments.
fn nurbs_before(first: u32, index: u32) -> vec3<f32> {
    let runs = stage_runs_len();
    var sum = vec3<f32>(1.0, 0.0, 0.0);
    var at = first;
    while (at < index) {
        let run = at / NURBS_RUN;
        let end = (run + 1u) * NURBS_RUN;
        if (run < runs && at % NURBS_RUN == 0u && end <= index) {
            let whole = stage_runs(run);
            sum = nurbs_then(sum, vec3<f32>(whole.turn, whole.length));
            at = end;
        } else {
            let to = min(select(at + NURBS_RUN, end, runs > 0u), index);
            sum = nurbs_then(sum, nurbs_few(at, to));
            at = to;
        }
    }
    return sum;
}

// A segment joined with the pieces of its curve before it, as `join`.
fn nurbs_segment(index: u32) -> CurveSegment {
    let made = stage_unjoined(index);
    let before = nurbs_before(stage_starts(nurbs_curve_of(index)), index);
    let turn = normalize(before.xy);
    return CurveSegment(
        made.coefficients,
        made.length,
        before.z + made.length,
        nurbs_turned(made.start_tangent, curve_reference_normal(made.start_tangent), turn),
        nurbs_turned(made.end_tangent, made.end_normal, turn),
    );
}
