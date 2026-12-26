// What stands for a reference to a few pixels, see `ShapeQuad`.
struct ShapeQuad {
    // The middle of the shape, and half its length.
    center: vec4<f32>,
    // The way it is longest, and how much of its area each point stands for.
    axis: vec4<f32>,
    // The way it is widest across that, as long as it reaches there, and how far it may be
    // in front of the plane of the point it is seen by. Then the way across both.
    across: vec4<f32>,
    through: vec4<f32>,
    // Points spread over it: normals, and which patch and where on it.
    points: array<vec4<u32>, QUAD_POINTS>,
    // How far the plane of each of those is from the middle, the way its normal points.
    planes: array<vec4<f32>, (QUAD_POINTS + 3u) / 4u>,
    // For every direction which of those are not behind another part, a bit for each,
    // and in the upper half how much of the area which faces there.
    seen: array<vec4<u32>, (QUAD_VIEWS * QUAD_VIEWS + 3u) / 4u>,
}

// Another number for each reference than the one it is thinned out by.
fn quad_random(number: u32) -> u32 {
    let state = (number ^ 0x51ab1eu) * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn quad_seen_from(node: vec2<u32>) -> u32 {
    let index = node.y * QUAD_VIEWS + node.x;
    return shape_quad.seen[index / 4u][index % 4u];
}

struct QuadSeen {
    points: u32,
    // How much of the area which faces the camera is not behind another part.
    part: f32,
}

// What is seen of the shape from `looking`, out of the four directions around it. The
// points are those of one of them, more often of a closer one, so that not all references
// which are turned alike change at once.
fn quad_seen(looking: vec3<f32>, chance: vec2<f32>) -> QuadSeen {
    let flat_down = looking.xy / dot(abs(looking), vec3<f32>(1.0));
    let sides = select(vec2<f32>(-1.0), vec2<f32>(1.0), flat_down >= vec2<f32>(0.0));
    let folded = select(flat_down, (1.0 - abs(flat_down.yx)) * sides, looking.z < 0.0);
    let at = clamp((folded + 1.0) * 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) * f32(QUAD_VIEWS - 1u);
    let low = min(vec2<u32>(at), vec2<u32>(QUAD_VIEWS - 2u));
    let past = at - vec2<f32>(low);
    let around = vec4<u32>(
        quad_seen_from(low),
        quad_seen_from(low + vec2<u32>(1u, 0u)),
        quad_seen_from(low + vec2<u32>(0u, 1u)),
        quad_seen_from(low + vec2<u32>(1u)),
    );
    let parts = vec4<f32>(around >> vec4<u32>(16u)) / 65535.0;
    let sum = mix(mix(parts.x, parts.y, past.x), mix(parts.z, parts.w, past.x), past.y);
    let closer = vec2<u32>(chance < past);
    return QuadSeen(around[closer.y * 2u + closer.x] & 0xffffu, sum);
}

// How much point `index` faces the camera, less than 0 if away from it.
fn quad_facing(index: u32, looking: vec3<f32>) -> f32 {
    return -dot(bitcast<vec3<f32>>(shape_quad.points[index].xyz), looking);
}

// A corner of the quad of a reference. It leans like the axis of the shape and otherwise faces
// the camera, is as long as the shape seen from there and as wide as it takes to cover as
// much. Its colour and normal are the
// ones of one point of the shape, picked by the number of the reference among those which
// are seen, more often one which faces the camera: together many references look like
// the shape does, and nothing has to be averaged before.
fn quad_corner(reference: u32, corner: vec2<u32>) -> QuadCorner {
    let first = reference * reference_args.slots;
    let shape = element(first);
    let center = placed_position(shape, shape_quad.center.xyz);
    let looking = normalize(center * reference_args.eye.w - reference_args.eye.xyz);

    // How much of the shape faces the camera, and how much of what is seen, looked at
    // from where the shape is itself. So is everything else, as that is where the shape is
    // known: only the corner is turned back into the world.
    let turned_back = vec4<f32>(-shape.transform.rotation.xyz, shape.transform.rotation.w);
    let mirror = sign(shape.transform.scale);
    let local = quat_rotate(turned_back, looking) * mirror;
    let random = quad_random(shape.number);
    var facing = 0.0;
    var front = 0u;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        let point_facing = quad_facing(i, local);
        facing += abs(point_facing);
        front |= u32(point_facing > 0.0) << i;
    }
    // What has a single side is not there from behind.
    let there = quad_seen(local, unpack4x8unorm(random).xy);
    var seen = select(there.points, 0xffffu, there.points == 0u);
    if (any(args.eye != vec4<f32>(0.0))) {
        seen = select(seen & front, front, (seen & front) == 0u);
    }
    var facing_seen = 0.0;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        facing_seen += select(0.0, abs(quad_facing(i, local)), (seen >> i & 1u) != 0u);
    }
    if (facing_seen == 0.0) {
        return QuadCorner(vec3<f32>(0.0), vec2<f32>(0.0), first, false);
    }

    let scale = abs(shape.transform.scale);
    let area = facing * shape_quad.axis.w * there.part * scale * scale;

    // The shape is taken for a round rod: what is seen of its axis, and at the ends
    // what is seen of its width. So `area = 4 w sqrt(short + w^2 hidden)`, with half
    // the width `w`.
    let half_length = shape_quad.center.w * scale;
    let whole = half_length * half_length;
    let deep = dot(shape_quad.axis.xyz, local) * half_length;
    let flat_along = shape_quad.axis.xyz * half_length - local * deep;
    let hidden = deep * deep / whole;
    let short = dot(flat_along, flat_along);
    let wide = area * area * 0.125 / (short + sqrt(short * short + hidden * area * area * 0.25));
    let any_side = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(local.y) < 0.9);
    let way = normalize(select(cross(local, any_side), flat_along, short > 1e-6 * whole));
    let place = vec2<f32>(corner) * 2.0 - 1.0;
    let around = select(mirror, -mirror, args.mirrored != 0u);
    let ends = sqrt(short + wide * hidden);
    var beside = way * (place.x * ends) + cross(local, way) * (place.y * around * sqrt(wide));

    var left = facing_seen * (f32(quad_random(random) >> 8u) + 0.5) / 16777216.0;
    var picked = 0u;
    for (var i = 0u; i < QUAD_POINTS && left > 0.0; i++) {
        if ((seen >> i & 1u) != 0u) {
            picked = i;
            left -= abs(quad_facing(i, local));
        }
    }
    // The quads the sun sees are turned another way than the ones the camera sees,
    // and would put half of each into its own shadow: they are behind the shape.
    var behind = half_length;
    if (reference_args.eye.w != 0.0) {
        // In front of the shape, as close as it gets: through its middle, half of a brick
        // would be behind the mortar it is set into.
        let normal = local - way * (deep / ends);
        let reach = abs(dot(normal, shape_quad.across.xyz)) + abs(dot(normal, shape_quad.through.xyz));
        // But hardly in front of the plane of the picked point. What is flat lies in it,
        // however large it is: a floor inside of a house is hidden by the walls. What is
        // about as thick as it is wide stays in front, or a brick of which the top was
        // picked would be gone. One which stands for many is as wide as several, and would
        // come out of a wall over its windows, so it is in the plane as well.
        let faces = quad_facing(picked, local);
        let toward = bitcast<vec3<f32>>(shape_quad.points[picked].xyz) * sign(faces);
        let size = reference_size(first);
        let plane = shape_quad.planes[picked / 4u][picked % 4u] * sign(faces)
            + shape_quad.across.w * saturate(2.0 - size);
        let before = dot(beside, toward) - plane * scale / size;
        // And not behind all of the shape, where the plane is seen from its edge.
        let settled = min(before / max(abs(faces), 1e-3), half_length);
        behind = max(place.x * deep - reach * scale, settled);
    }
    beside += local * behind;
    let position = center + quat_rotate(shape.transform.rotation, beside) * mirror;

    let at = shape_quad.points[picked].w;
    let uv = vec2<f32>(vec2<u32>(at >> 8u, at) & vec2<u32>(0xffu)) / 256.0;
    return QuadCorner(position, uv, first + (at >> 16u), true);
}
