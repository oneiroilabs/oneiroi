// Primitives as NURBS surfaces on the GPU, the same as `ToNurbs` on the
// CPU. Needs `frame.wgsl` and `nurbs_arc.wgsl`.

const TO_NURBS_QUARTER: f32 = 1.5707964;

// Where the patches of group `group` start: every primitive becomes
// `TO_NURBS_PATCHES` of them, which the kernel of its type says.
fn to_nurbs_offset(group: u32) -> u32 {
    return in_surface_offset(group) * TO_NURBS_PATCHES;
}

// A piece of the profile which is turned around `y`: the control points
// of a rational cubic in the plane of `x` and `y`, and where along the
// whole profile it is.
struct ToNurbsProfile {
    points: array<vec4<f32>, 4>,
    along: vec2<f32>,
}

// Straight from `a` to `b`, starting `from` along the profile.
fn to_nurbs_line(a: vec2<f32>, b: vec2<f32>, from_: f32) -> ToNurbsProfile {
    var points: array<vec4<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        let t = f32(i) / 3.0;
        points[i] = vec4<f32>(a * (1.0 - t) + b * t, 0.0, 1.0);
    }
    return ToNurbsProfile(points, vec2<f32>(from_, from_ + distance(a, b)));
}

// Quarter `index` of a circle of `radius` around `x = shift`, starting at
// the angle `start`.
fn to_nurbs_quarter(radius: f32, start: f32, shift: f32, index: u32) -> ToNurbsProfile {
    var points = nurbs_arc(vec3<f32>(radius, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), start, start + TO_NURBS_QUARTER, 1.0);
    for (var i = 0u; i < 4u; i++) {
        points[i].x += shift * points[i].w;
    }
    let length = radius * TO_NURBS_QUARTER;
    return ToNurbsProfile(points, vec2<f32>(f32(index), f32(index + 1u)) * length);
}

// `profile` turned around `y` by quarter `turn`, scaled by `scale` and put
// where `rotation` and `origin` say.
fn to_nurbs_revolved(profile: ToNurbsProfile, turn: u32, scale: vec3<f32>, rotation: vec4<f32>, origin: vec3<f32>) -> NurbsPatch {
    let from_ = TO_NURBS_QUARTER * f32(turn);
    let to = TO_NURBS_QUARTER * f32(turn + 1u);
    var rows: array<mat4x4<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        let point = profile.points[i];
        var turned = nurbs_arc(point.xyz / point.w, vec3<f32>(0.0, 1.0, 0.0), from_, to, point.w);
        for (var j = 0u; j < 4u; j++) {
            let q = turned[j];
            turned[j] = vec4<f32>(quat_rotate(rotation, q.xyz * scale) + origin * q.w, q.w);
        }
        rows[i] = nurbs_mat(turned);
    }
    let around = vec2<f32>(f32(turn), f32(turn + 1u)) / 4.0;
    return NurbsPatch(rows[0], rows[1], rows[2], rows[3], profile.along, around);
}

// The profile of face `face` of something round, see `round_profile`.
fn to_nurbs_round(bottom: f32, top: f32, height: f32, face: u32) -> ToNurbsProfile {
    if (face == Face_Side) {
        return to_nurbs_line(vec2<f32>(bottom, 0.0), vec2<f32>(top, height), 0.0);
    }
    if (face == Face_Bottom) {
        return to_nurbs_line(vec2<f32>(0.0), vec2<f32>(bottom, 0.0), 0.0);
    }
    return to_nurbs_line(vec2<f32>(top, height), vec2<f32>(0.0, height), 0.0);
}
