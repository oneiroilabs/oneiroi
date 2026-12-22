// Turning, scaling and moving curves, the same as
// `CurveSegment::placed`. Needs `curve.wgsl` and
// `placement.wgsl`.

fn curve_placed(segment: CurveSegment, place: Placement) -> CurveSegment {
    var placed = segment;
    let m = segment.coefficients;
    for (var i = 0u; i < 4u; i++) {
        let column = m[i];
        placed.coefficients[i] = vec4<f32>(
            place.rotation * column.xyz * place.scale + place.offset * column.w,
            column.w,
        );
    }
    placed.length = segment.length * place.scale;
    placed.cumulative_length = segment.cumulative_length * place.scale;

    placed.rmf_start_normal = place.rotation * segment.rmf_start_normal;
    placed.rmf_end_normal = place.rotation * segment.rmf_end_normal;
    return placed;
}
