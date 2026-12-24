// Where the camera sees `position`.
fn lod_clip(position: vec3<f32>) -> vec4<f32> {
    return args.view_projection * vec4<f32>(position, 1.0);
}

// The sides of what the camera sees a point is beyond, a bit each, with
// half again as much room as it sees, from its `lod_clip`.
fn lod_beyond(clip: vec4<f32>) -> u32 {
    let reach = clip.w * 1.5;
    var sides = 0u;
    sides |= u32(clip.x < -reach);
    sides |= u32(clip.x > reach) << 1u;
    sides |= u32(clip.y < -reach) << 2u;
    sides |= u32(clip.y > reach) << 3u;
    sides |= u32(clip.w < 0.0) << 4u;
    return sides;
}

// How many pixels something of length 1 has on screen at a point, from its
// `lod_clip`, seen from the side: whichever way it points, so that turning
// around a shape does not change how fine it is.
fn lod_scale(clip: vec4<f32>) -> f32 {
    let m = args.view_projection;
    return length(vec3<f32>(m[0].y, m[1].y, m[2].y)) * 0.5 * args.viewport.y / max(clip.w, 1e-4);
}

// Whether nothing within `reach` of `center` takes more than one step:
// drawn with a single one it is at most `off` away from what it should be
// in space, which is less than was asked for on screen, or no line of it is
// longer than `longest`, which is too short on screen for more. Only where
// nothing is as far beside what the camera sees as `lod_beyond` asks for.
fn lod_is_small(center: vec3<f32>, reach: f32, off: f32, longest: f32) -> bool {
    let rows = transpose(args.view_projection);
    let clip = args.view_projection * vec4<f32>(center, 1.0);
    let nearest = clip.w - reach * length(rows[3].xyz);
    if (nearest <= 1e-4) {
        return false;
    }
    // How far from the middle of the screen anything can be.
    let beside = (abs(clip.xy) + reach * vec2<f32>(length(rows[0].xyz), length(rows[1].xyz))) / nearest;
    if (any(beside > vec2<f32>(1.5))) {
        return false;
    }
    // `lod_scale` where it is most, with room for rounding.
    let scale = length(rows[1].xyz) * 0.5 * args.viewport.y / nearest;
    return off * scale * 1.001 <= args.error || lod_most_steps(longest * scale * 1.001) <= 1.0;
}
