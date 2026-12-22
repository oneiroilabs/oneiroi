fn line_point(piece: CurveSegment, u: f32) -> vec3<f32> {
    return curve_point(piece, u).position;
}
