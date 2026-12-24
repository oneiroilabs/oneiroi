// What `lod_seen.wgsl` has for what the camera sees, for what casts shadows
// into it: nothing is beside or behind it, and everything is as fine as the
// camera would see it if it turned there. `args.view_projection` is a matrix
// of `around_of`.

// How far from the camera `position` is, as the last of a clip position.
fn lod_clip(position: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, around_away(args.view_projection, position));
}

fn lod_beyond(clip: vec4<f32>) -> u32 {
    return 0u;
}

fn lod_scale(clip: vec4<f32>) -> f32 {
    return args.view_projection[1].y * 0.5 * args.viewport.y / max(clip.w, 1e-4);
}

fn lod_is_small(center: vec3<f32>, reach: f32, off: f32, longest: f32) -> bool {
    let m = args.view_projection;
    let nearest = around_away(m, center) - select(reach, 0.0, around_is_flat(m));
    if (nearest <= 1e-4) {
        return false;
    }
    // `lod_scale` where it is most, with room for rounding.
    let scale = m[1].y * 0.5 * args.viewport.y / nearest;
    return off * scale * 1.001 <= args.error || lod_most_steps(longest * scale * 1.001) <= 1.0;
}
