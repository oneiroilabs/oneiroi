// The curve of circles which were put somewhere, the same as `placed_circles`.
// Needs `place.wgsl` and `similarity.wgsl`.

// `v` turned by `quarter` quarters around z.
fn quarter_turned(v: vec3<f32>, quarter: u32) -> vec3<f32> {
    switch quarter {
        case 0u: { return v; }
        case 1u: { return vec3<f32>(-v.y, v.x, v.z); }
        case 2u: { return vec3<f32>(-v.x, -v.y, v.z); }
        default: { return vec3<f32>(v.y, -v.x, v.z); }
    }
}

// The exact quarter of the unit circle from the x axis on: a quadratic of
// weights 1, sqrt(1/2), 1.
fn unit_quarter(quarter: u32) -> CurveSegment {
    let k = 0.41421356;
    let l = 0.58578644;
    var segment: CurveSegment;
    segment.coefficients = mat4x4<f32>(
        vec4<f32>(0.0),
        vec4<f32>(quarter_turned(vec3<f32>(-k, -k, 0.0), quarter), l),
        vec4<f32>(quarter_turned(vec3<f32>(-l, 1.41421356, 0.0), quarter), -l),
        vec4<f32>(quarter_turned(vec3<f32>(1.0, 0.0, 0.0), quarter), 1.0),
    );
    segment.length = 1.57079633;
    segment.cumulative_length = 1.57079633 * f32(quarter + 1u);
    segment.rmf_start_normal = quarter_turned(vec3<f32>(-1.0, 0.0, 0.0), quarter);
    segment.rmf_end_normal = quarter_turned(vec3<f32>(0.0, -1.0, 0.0), quarter);
    return segment;
}

fn circle_reference(index: u32) -> ReferenceRow {
    let places = in_shape_places();
    if (places == 0u) {
        return in_shape(index);
    }
    let block = in_shape_len() - places;
    let place = in_shape(index / block);
    let row = in_shape(places + index % block);
    return ReferenceRow(similarity_then(place.transform, row.transform), row.group, place.first + row.first);
}

fn placed_circle(index: u32) -> CurveSegment {
    let element = index / 4u;
    let row = circle_reference(in_shape_row_of(element));
    let circle = in_shape_prototype(in_shape_prototype_start(row.group) + element - row.first);
    let t = row.transform;
    let rotation = mat3x3<f32>(
        quat_rotate(t.rotation, vec3<f32>(1.0, 0.0, 0.0)),
        quat_rotate(t.rotation, vec3<f32>(0.0, 1.0, 0.0)),
        quat_rotate(t.rotation, vec3<f32>(0.0, 0.0, 1.0)),
    );
    let scale = t.scale * abs(circle.radius);
    return curve_placed(unit_quarter(index % 4u), Placement(rotation, scale, t.offset));
}
