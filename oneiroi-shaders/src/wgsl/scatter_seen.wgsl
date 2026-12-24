// What the camera of `args.view_projection` sees.

// How far in front of the camera a point is, along what it looks at.
fn depth_of(p: vec3<f32>) -> f32 {
    let w = matrix_row(args.view_projection, 3u);
    return dot(w.xyz, p) + w.w;
}

// How many pixels `size` is across at `depth`.
fn pixels(size: f32, depth: f32) -> f32 {
    let y = matrix_row(args.view_projection, 1u);
    return size * length(y.xyz) / max(depth, 1e-6) * args.viewport.y * 0.5;
}

// Whether nothing within `radius` of `center` can be seen.
fn scatter_unseen(center: vec3<f32>, radius: f32) -> bool {
    return outside(args.view_projection, center, radius);
}
