fn line_point(shape: CurveSegment, u: f32) -> vec3<f32> {
    return curve_point(shape, u).position;
}
