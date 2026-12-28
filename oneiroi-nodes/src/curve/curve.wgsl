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
    return curve_tangent_of(segment, u, curve_point(segment, u));
}

// Below which square of a derivative, times the weight there, the curve stands still. The
// derivative is a sum which cancels out then, and what is left of it is rounding, so it is
// measured by what is summed up. The same as `standstill`.
fn curve_standstill(segment: CurveSegment) -> f32 {
    let a = segment.coefficients[0].xyz * 3.0;
    let b = segment.coefficients[1].xyz * 2.0;
    let c = segment.coefficients[2].xyz;
    return 1e-12 * (dot(a, a) + dot(b, b) + dot(c, c));
}

// The unit tangent at `u`, where the curve is at `point`. Where it stands still, e.g. at
// a clamped end, it is the way it sets off, or the way it came in the second half, as
// rounding can leave `u` just short of the end: the first derivative which is not 0.
fn curve_tangent_of(segment: CurveSegment, u: f32, point: CurvePoint) -> vec3<f32> {
    let m = segment.coefficients;
    let weight = ((m[0].w * u + m[1].w) * u + m[2].w) * u + m[3].w;
    let derivative = point.velocity * weight;
    let still = curve_standstill(segment);
    if (dot(derivative, derivative) > still) {
        return normalize(point.velocity);
    }
    let second = m[0] * (3.0 * u) + m[1];
    let bend = (second.xyz - second.w * point.position) * select(-1.0, 1.0, u < 0.5);
    let third = m[0].xyz - m[0].w * point.position;
    return curve_normalize_or_zero(select(third, bend, dot(bend, bend) > still));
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

// The direction at an end, of any length, from the point and the derivative there. At 0
// those are the last two columns, and at 1 the sums of all of them.
fn curve_end_tangent(point: vec4<f32>, derivative: vec4<f32>) -> vec3<f32> {
    return derivative.xyz * point.w - point.xyz * derivative.w;
}

// Where the shortest rotation from the direction `from_`, of any length, to
// the unit `tangent` takes `normal`, up to a multiple of `tangent`, as `carried`. `normal` is
// orthogonal to `from_`, so all but one fraction of the rotation falls away.
fn curve_carried(from_: vec3<f32>, tangent: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let whole = length(from_) + dot(from_, tangent);
    // Half a turn: the normal is orthogonal to both, and stays.
    if (whole <= 1e-6 * length(from_)) {
        return normal;
    }
    return normal - from_ * (dot(tangent, normal) / whole);
}

// What of `normal` is across `tangent`, as a unit vector, as `across`.
fn curve_across(tangent: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let across = normal - tangent * dot(normal, tangent);
    let len = length(across);
    if (len > 1e-30) {
        return across / len;
    }
    return curve_reference_normal(tangent);
}

// `normal` turned with the tangent, as `turn`.
fn curve_turn(from_: vec3<f32>, to: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    return curve_across(to, curve_carried(from_, to, normal));
}

struct CurvePoseAndSpeed {
    pose: CurvePose,
    speed: f32,
}

// The pose at `u` and how fast the curve runs there, out of one evaluation.
fn curve_pose_and_speed(segment: CurveSegment, u: f32) -> CurvePoseAndSpeed {
    let m = segment.coefficients;
    let point = curve_point(segment, u);
    let speed = length(point.velocity);
    let tangent = curve_tangent_of(segment, u, point);
    var first = curve_end_tangent(m[3], m[2]);
    let end = m[0] + m[1] + m[2] + m[3];
    var last = curve_end_tangent(end, m[0] * 3.0 + m[1] * 2.0 + m[2]);
    let still = curve_standstill(segment);
    if (dot(first, first) <= still * m[3].w * m[3].w) {
        first = curve_tangent(segment, 0.0);
    }
    if (dot(last, last) <= still * end.w * end.w) {
        last = curve_tangent(segment, 1.0);
    }
    let blended = mix(
        curve_carried(first, tangent, segment.rmf_start_normal),
        curve_carried(last, tangent, segment.rmf_end_normal),
        u,
    );
    let normal = curve_across(tangent, blended);
    return CurvePoseAndSpeed(CurvePose(point.position, tangent, normal, cross(tangent, normal)), speed);
}

fn curve_pose(segment: CurveSegment, u: f32) -> CurvePose {
    return curve_pose_and_speed(segment, u).pose;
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
    var u = clamp(distance / segment.length, 0.0, 1.0);
    for (var step = 0u; step < 8u; step++) {
        let speed = curve_speed(segment, u);
        if (speed < 1e-5) {
            break;
        }
        let delta = (curve_length_until(segment, u) - distance) / speed;
        u = clamp(u - delta, 0.0, 1.0);
        if (abs(delta) < 1e-5) {
            break;
        }
    }
    return u;
}
