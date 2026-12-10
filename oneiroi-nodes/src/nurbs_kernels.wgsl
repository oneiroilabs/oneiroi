// Revolve and Loft on the GPU, the same as `revolved` and `lofted_patch`
// on the CPU.

fn nurbs_bezier(segment: CubicNurbsSegmentCache) -> array<vec4<f32>, 4> {
    let m = segment.monomial_basis;
    let a = m[0];
    let b = m[1];
    let c = m[2];
    let d = m[3];
    return array<vec4<f32>, 4>(d, d + c / 3.0, d + (c * 2.0 + b) / 3.0, a + b + c + d);
}

fn nurbs_turn_point(height: vec3<f32>, e1: vec3<f32>, e2: vec3<f32>, radius: f32, angle: f32, reach: f32) -> vec3<f32> {
    return height + (e1 * cos(angle) + e2 * sin(angle)) * radius * reach;
}

// The same as `arc_around` on the CPU.
fn nurbs_arc(point: vec3<f32>, axis: vec3<f32>, from_: f32, to: f32, weight: f32) -> array<vec4<f32>, 4> {
    let height = axis * dot(point, axis);
    let radial = point - height;
    let radius = length(radial);
    let half = (to - from_) * 0.5;
    let middle = cos(half);
    var e1 = vec3<f32>(0.0);
    var e2 = vec3<f32>(0.0);
    if (radius > 0.0) {
        e1 = radial * (1.0 / radius);
        e2 = cross(axis, e1);
    }
    let q0 = vec4<f32>(nurbs_turn_point(height, e1, e2, radius, from_, 1.0), 1.0) * weight;
    let q1 = vec4<f32>(nurbs_turn_point(height, e1, e2, radius, from_ + half, 1.0 / middle) * middle, middle) * weight;
    let q2 = vec4<f32>(nurbs_turn_point(height, e1, e2, radius, to, 1.0), 1.0) * weight;
    return array<vec4<f32>, 4>(q0, (q0 + q1 * 2.0) / 3.0, (q1 * 2.0 + q2) / 3.0, q2);
}

fn nurbs_quarter_turns(degrees: f32) -> u32 {
    return max(u32(ceil(abs(degrees) / 90.0)), 1u);
}

fn nurbs_mat(points: array<vec4<f32>, 4>) -> mat4x4<f32> {
    return mat4x4<f32>(points[0], points[1], points[2], points[3]);
}
