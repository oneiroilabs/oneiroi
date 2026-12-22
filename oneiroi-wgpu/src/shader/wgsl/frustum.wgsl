fn matrix_row(m: mat4x4<f32>, i: u32) -> vec4<f32> {
    return vec4<f32>(m[0][i], m[1][i], m[2][i], m[3][i]);
}

// Whether a sphere is entirely beyond a plane of what the camera sees.
fn beyond(plane: vec4<f32>, center: vec3<f32>, radius: f32) -> bool {
    return dot(plane.xyz, center) + plane.w < -radius * length(plane.xyz);
}

// Whether a sphere is entirely beside what is seen through `m`.
fn outside(m: mat4x4<f32>, center: vec3<f32>, radius: f32) -> bool {
    let x = matrix_row(m, 0u);
    let y = matrix_row(m, 1u);
    let w = matrix_row(m, 3u);
    return beyond(w + x, center, radius) || beyond(w - x, center, radius)
        || beyond(w + y, center, radius) || beyond(w - y, center, radius)
        || beyond(w, center, radius);
}
