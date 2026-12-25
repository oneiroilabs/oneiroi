// What `scatter_seen.wgsl` has for what the camera sees, for what casts shadows into
// it, wherever it is. `args.view_projection` is a matrix of `around_of`.

fn scatter_at(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.0, 0.0, depth_of(p));
}

fn depth_of(p: vec3<f32>) -> f32 {
    return around_away(args.view_projection, p);
}

fn pixels(size: f32, depth: f32) -> f32 {
    return size * args.view_projection[1].y / max(depth, 1e-6) * args.viewport.y * 0.5;
}

fn scatter_unseen(center: vec3<f32>, radius: f32) -> bool {
    return false;
}
