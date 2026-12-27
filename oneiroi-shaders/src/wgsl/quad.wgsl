// The quad of the reference at `index` of the lists, see `quad_of` of `quads.wgsl`.
fn quad_at(index: u32) -> vec4<u32> {
    let at = quads_start() + index * 4u;
    return vec4<u32>(
        visible_references[at], visible_references[at + 1u],
        visible_references[at + 2u], visible_references[at + 3u],
    );
}

// Not if only the back of the shape is seen, which is not drawn.
fn quad_there(quad: vec4<u32>) -> bool {
    return (quad.y & 0xfffffffu) != 0u;
}

// Which patch of the shape the point it takes everything from is on.
fn quad_patch(quad: vec4<u32>) -> u32 {
    return shape_quad.points[quad.y >> 28u].w >> 16u;
}

// Where on that patch.
fn quad_uv(quad: vec4<u32>) -> vec2<f32> {
    let at = shape_quad.points[quad.y >> 28u].w;
    return vec2<f32>(vec2<u32>(at >> 8u, at) & vec2<u32>(0xffu)) / 256.0;
}

// That point, where the reference is.
fn quad_point(quad: vec4<u32>, placed: Placed) -> SurfacePoint {
    let picked = quad.y >> 28u;
    return SurfacePoint(
        placed_position(placed, shape_quad.positions[picked].xyz),
        placed_normal(placed, bitcast<vec3<f32>>(shape_quad.points[picked].xyz)),
    );
}

// Where a corner of it is.
fn quad_corner(quad: vec4<u32>, placed: Placed, corner: vec2<u32>) -> vec3<f32> {
    let center = placed_position(placed, shape_quad.center.xyz);
    let looking = normalize(center * reference_args.eye.w - reference_args.eye.xyz);
    let full = QUAD_REACH * shape_quad.center.w * abs(placed.transform.scale);

    let flat_down = unpack2x16snorm(quad.x);
    let below = saturate(abs(flat_down.x) + abs(flat_down.y) - 1.0);
    let way = normalize(vec3<f32>(
        flat_down - below * select(vec2<f32>(-1.0), vec2<f32>(1.0), flat_down >= vec2<f32>(0.0)),
        1.0 - abs(flat_down.x) - abs(flat_down.y),
    ));
    let half_size = vec2<f32>(vec2<u32>(quad.y, quad.y >> 14u) & vec2<u32>(0x3fffu)) / QUAD_MOST;
    let behind = unpack2x16snorm(select(quad.z, quad.w, corner.y != 0u));

    let across = (vec2<f32>(corner) * 2.0 - 1.0) * half_size;
    // A mirrored view turns it around, and its corners with it.
    let around = select(1.0, -1.0, args.mirrored != 0u);
    let beside = way * across.x + cross(looking, way) * (across.y * around)
        + looking * select(behind.x, behind.y, corner.x != 0u);
    return center + beside * full;
}
