
// The polyline node: a straight segment for every edge between two points,
// as `polyline_segments`. Every segment walks the edges before it, to
// carry the frame and to add up the length.

fn polyline_edge(index: u32) -> vec3<f32> {
    let n = in_points_len();
    return in_points((index + 1u) % n) - in_points(index);
}

// The direction of every edge and its length, in a pass of its own, so that
// walking the edges before a segment only reads them.
fn polyline_direction(index: u32) -> vec4<f32> {
    let edge = polyline_edge(index);
    return vec4<f32>(curve_normalize_or_zero(edge), length(edge));
}

fn polyline_segment(index: u32) -> CubicNurbsSegmentCache {
    // The frame starts at the first edge which heads somewhere.
    var tangent = vec3<f32>(0.0);
    let count = stage_directions_len();
    for (var at = 0u; at < count; at++) {
        let direction = stage_directions(at).xyz;
        if (any(direction != vec3<f32>(0.0))) {
            tangent = direction;
            break;
        }
    }
    var normal = curve_reference_normal(tangent);
    var total = 0.0;
    for (var at = 0u; at <= index; at++) {
        let edge = stage_directions(at);
        if (any(edge.xyz != vec3<f32>(0.0))) {
            normal = curve_turn(tangent, edge.xyz, normal);
            tangent = edge.xyz;
        }
        total += edge.w;
    }
    let start = in_points(index);
    let edge = polyline_edge(index);
    let len = stage_directions(index).w;
    return CubicNurbsSegmentCache(
        mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(edge, 0.0), vec4<f32>(start, 1.0)),
        len,
        total,
        normal,
        normal,
    );
}
