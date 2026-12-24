// Reads a matrix of `around_of`.

// Whether things stay as large however far away they are.
fn around_is_flat(m: mat4x4<f32>) -> bool {
    return m[3].w > 0.0;
}

// How far away `position` is, or 1 where that makes no difference.
fn around_away(m: mat4x4<f32>, position: vec3<f32>) -> f32 {
    let away = length(position + m[3].xyz);
    return select(away, 1.0, around_is_flat(m));
}
