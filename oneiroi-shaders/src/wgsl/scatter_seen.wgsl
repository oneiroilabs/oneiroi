// What the camera of `args.view_projection` sees.

// Where a point is, for `visible_list`.
fn scatter_at(p: vec3<f32>) -> vec3<f32> {
    return sight_of(p);
}

// How far in front of the camera a point is, along what it looks at.
fn depth_of(p: vec3<f32>) -> f32 {
    return sight_of(p).z;
}

// How many pixels `size` is across at `depth`.
fn pixels(size: f32, depth: f32) -> f32 {
    return size * args.sight.lengths.y / max(depth, 1e-6) * args.viewport.y * 0.5;
}

// Whether nothing within `radius` of `center` can be seen.
fn scatter_unseen(center: vec3<f32>, radius: f32) -> bool {
    return outside(sight_of(center), radius);
}
