
// The straight segment from the start to the end, as
// `CubicNurbsSegmentCache::straight`.
fn line(index: u32) -> CubicNurbsSegmentCache {
    let start = in_start(0u);
    let along = in_end(0u) - start;
    let normal = curve_reference_normal(curve_normalize_or_zero(along));
    let len = length(along);
    return CubicNurbsSegmentCache(
        mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(along, 0.0), vec4<f32>(start, 1.0)),
        len,
        len,
        normal,
        normal,
    );
}
