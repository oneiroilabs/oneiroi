fn line_point(shape: Circle, u: f32) -> vec3<f32> {
    let angle = u * 6.2831855;
    return vec3<f32>(cos(angle), sin(angle), 0.0) * shape.radius;
}
