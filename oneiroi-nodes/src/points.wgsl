// Points on simple shapes, the same as `points.rs` computes.

// A pose which stands on the ground and heads for `heading`, which is flat.
fn points_on_ground(position: vec3<f32>, heading: vec3<f32>) -> Pose {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    return Pose(position, heading, up, cross(heading, up));
}

// Along `direction`, with a normal which points up as far as it can.
fn points_along(position: vec3<f32>, direction: vec3<f32>) -> Pose {
    let size = length(direction);
    var tangent = vec3<f32>(1.0, 0.0, 0.0);
    if (size > 0.0) {
        tangent = direction / size;
    }
    var up = vec3<f32>(0.0, 1.0, 0.0);
    if (abs(tangent.y) > 0.9999) {
        up = vec3<f32>(1.0, 0.0, 0.0);
    }
    let normal = normalize(up - tangent * dot(up, tangent));
    return Pose(position, tangent, normal, cross(tangent, normal));
}
