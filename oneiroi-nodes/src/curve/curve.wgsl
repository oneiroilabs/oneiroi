// Evaluates the segments of a curve. This is the same computation as the
// methods of `CurveSegment` and has to stay that way.

struct CurvePoint {
    position: vec3<f32>,
    velocity: vec3<f32>,
}

struct CurvePose {
    position: vec3<f32>,
    tangent: vec3<f32>,
    normal: vec3<f32>,
    binormal: vec3<f32>,
}

fn curve_normalize_or_zero(v: vec3<f32>) -> vec3<f32> {
    let len = length(v);
    if (len > 1e-30) {
        return v / len;
    }
    return vec3<f32>(0.0);
}

fn curve_point(segment: CurveSegment, u: f32) -> CurvePoint {
    let m = segment.coefficients;
    let us = vec4<f32>(u);

    let hom = fma(fma(fma(m[0], us, m[1]), us, m[2]), us, m[3]);
    let position = hom.xyz / hom.w;

    let derivative = fma(fma(m[0], vec4<f32>(u * 3.0), m[1] * 2.0), us, m[2]);
    let velocity = (derivative.xyz - derivative.w * position) / hom.w;
    return CurvePoint(position, velocity);
}

fn curve_tangent(segment: CurveSegment, u: f32) -> vec3<f32> {
    let point = curve_point(segment, u);
    return curve_heading(segment, u, point);
}

// The unit tangent at `u`, where `point` is. Where the curve stands still, e.g. at a
// clamped end, it is where it starts to move to, or came from: the first
// derivative which is not 0.
fn curve_heading(segment: CurveSegment, u: f32, point: CurvePoint) -> vec3<f32> {
    let speed = length(point.velocity);
    if (speed > 1e-30) {
        return point.velocity / speed;
    }
    let m = segment.coefficients;
    let second = m[0] * (3.0 * u) + m[1];
    let bend = (second.xyz - second.w * point.position) * select(-1.0, 1.0, u < 1.0);
    let third = m[0].xyz - m[0].w * point.position;
    return curve_normalize_or_zero(select(third, bend, dot(bend, bend) > 1e-30));
}

// The first of the two vectors a normal is stored relative to.
fn curve_reference_normal(tangent: vec3<f32>) -> vec3<f32> {
    let a = abs(tangent);
    var axis = vec3<f32>(0.0, 0.0, 1.0);
    if (a.x < a.y && a.x < a.z) {
        axis = vec3<f32>(1.0, 0.0, 0.0);
    } else if (a.y < a.z) {
        axis = vec3<f32>(0.0, 1.0, 0.0);
    }
    return curve_normalize_or_zero(cross(axis, tangent));
}

// The unit tangents at the start and at the end, as `end_tangents`: the
// point and the derivative at 0 are the last two columns, and at 1 the sums
// of all of them.
fn curve_end_tangent(point: vec4<f32>, derivative: vec4<f32>) -> vec3<f32> {
    return derivative.xyz * point.w - point.xyz * derivative.w;
}

fn curve_end_tangents(segment: CurveSegment) -> array<vec3<f32>, 2> {
    let m = segment.coefficients;
    var start = curve_end_tangent(m[3], m[2]);
    var end = curve_end_tangent(m[0] + m[1] + m[2] + m[3], m[0] * 3.0 + m[1] * 2.0 + m[2]);
    if (length(start) > 1e-30) {
        start = normalize(start);
    } else {
        start = curve_tangent(segment, 0.0);
    }
    if (length(end) > 1e-30) {
        end = normalize(end);
    } else {
        end = curve_tangent(segment, 1.0);
    }
    return array<vec3<f32>, 2>(start, end);
}

// Turns `v` by the shortest rotation which takes `from` to `to`.
fn curve_rotate_arc(from_: vec3<f32>, to: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let limit = 1.0 - 2.0 * 1.1920929e-7;
    let d = dot(from_, to);
    if (d > limit) {
        return v;
    }

    var q: vec4<f32>;
    if (d < -limit) {
        // Half a turn around anything which is orthogonal.
        let s = select(-1.0, 1.0, from_.z >= 0.0);
        let a = -1.0 / (s + from_.z);
        let b = from_.x * from_.y * a;
        q = vec4<f32>(b, s + from_.y * from_.y * a, -from_.y, 0.0);
    } else {
        q = normalize(vec4<f32>(cross(from_, to), 1.0 + d));
    }

    let axis = q.xyz;
    return v * (q.w * q.w - dot(axis, axis))
        + axis * (dot(v, axis) * 2.0)
        + cross(axis, v) * (q.w * 2.0);
}

// `normal` turned with the tangent, as `turn`.
fn curve_turn(from_: vec3<f32>, to: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let turned = curve_rotate_arc(from_, to, normal);
    let along = turned - to * dot(turned, to);
    let len = length(along);
    if (len > 1e-30) {
        return along / len;
    }
    return curve_reference_normal(to);
}

// Where the shortest rotation from the direction `from_`, of any length, to
// the unit `tangent` takes `normal`, up to a multiple of `tangent`. As `normal` is
// orthogonal to `from_`, all but one fraction of the rotation falls away.
fn curve_carried(from_: vec3<f32>, tangent: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let whole = length(from_) + dot(from_, tangent);
    // Half a turn: the normal is orthogonal to both, and stays.
    if (whole <= 1e-6 * length(from_)) {
        return normal;
    }
    return normal - from_ * (dot(tangent, normal) / whole);
}

struct CurveRun {
    pose: CurvePose,
    speed: f32,
}

// The pose at `u` and how fast the curve runs there, out of one evaluation.
fn curve_run(segment: CurveSegment, u: f32) -> CurveRun {
    let m = segment.coefficients;
    let point = curve_point(segment, u);
    let speed = length(point.velocity);
    let tangent = curve_heading(segment, u, point);
    var first = curve_end_tangent(m[3], m[2]);
    var last = curve_end_tangent(m[0] + m[1] + m[2] + m[3], m[0] * 3.0 + m[1] * 2.0 + m[2]);
    if (dot(first, first) <= 1e-30) {
        first = curve_tangent(segment, 0.0);
    }
    if (dot(last, last) <= 1e-30) {
        last = curve_tangent(segment, 1.0);
    }
    let blended = mix(
        curve_carried(first, tangent, segment.rmf_start_normal),
        curve_carried(last, tangent, segment.rmf_end_normal),
        u,
    );
    var normal = blended - tangent * dot(blended, tangent);
    let len = length(normal);
    if (len > 1e-30) {
        normal = normal / len;
    } else {
        normal = curve_reference_normal(tangent);
    }
    return CurveRun(CurvePose(point.position, tangent, normal, cross(tangent, normal)), speed);
}

fn curve_pose(segment: CurveSegment, u: f32) -> CurvePose {
    return curve_run(segment, u).pose;
}

fn curve_speed(segment: CurveSegment, u: f32) -> f32 {
    return length(curve_point(segment, u).velocity);
}

// The length of the segment between 0 and `u`, by a Gauss-Legendre rule of
// five points. In the same order as on the CPU, to get the same sum.
fn curve_length_until(segment: CurveSegment, u: f32) -> f32 {
    if (u <= 0.0) {
        return 0.0;
    }
    let half = 0.5 * u;
    var integral = 0.0;
    integral += 0.5688889 * curve_speed(segment, half * (0.0 + 1.0));
    integral += 0.47862867 * curve_speed(segment, half * (-0.5384693 + 1.0));
    integral += 0.47862867 * curve_speed(segment, half * (0.5384693 + 1.0));
    integral += 0.23692689 * curve_speed(segment, half * (-0.90617985 + 1.0));
    integral += 0.23692689 * curve_speed(segment, half * (0.90617985 + 1.0));
    return integral * 0.5 * u;
}

// The `u` at which the segment is `distance` long, by at most eight Newton
// steps, as many as `NEWTON_STEPS`.
fn curve_u_at_distance(segment: CurveSegment, distance: f32) -> f32 {
    if (segment.length <= 0.0) {
        return 0.0;
    }
    // The cubic from 0 to 1 which is as steep at both ends.
    let part = clamp(distance / segment.length, 0.0, 1.0);
    let a = min(segment.length / max(curve_speed(segment, 0.0), 1e-30), 3.0);
    let b = min(segment.length / max(curve_speed(segment, 1.0), 1e-30), 3.0);
    var u = clamp((((a + b - 2.0) * part + (3.0 - 2.0 * a - b)) * part + a) * part, 0.0, 1.0);
    for (var step = 0u; step < 8u; step++) {
        let speed = curve_speed(segment, u);
        if (speed < 1e-5) {
            break;
        }
        let delta = (curve_length_until(segment, u) - distance) / speed;
        u = clamp(u - delta, 0.0, 1.0);
        // What is left is about the square of it.
        if (abs(delta) < 1e-3) {
            break;
        }
    }
    return u;
}
