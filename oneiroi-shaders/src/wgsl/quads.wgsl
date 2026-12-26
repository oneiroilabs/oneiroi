// Works out the quads of the smallest references once for each, for what draws their four
// corners: everything which is the same for all of those and takes more than reading it.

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

// The quad of the reference at `index` of the lists. It leans like the axis of the shape and
// otherwise faces the camera, is as long as the shape seen from there and as wide as it takes to
// cover as much. Its colour and normal are the
// ones of one point of the shape, picked by the number of the reference among those which
// are seen, more often one which faces the camera: together many references look like
// the shape does, and nothing has to be averaged before.
//
// In the first word is the way it is long, in the world. In the second how long and how wide
// half of it is, 14 bits each, and which point was picked: 0 for a quad which is not there. In
// the last two how far behind the middle each corner is. All lengths are in `QUAD_REACH`.
fn quad_of(index: u32) -> vec4<u32> {
    let at = visible_references[VISIBLE_HEADER + index * 2u];
    let size = bitcast<f32>(visible_references[VISIBLE_HEADER + index * 2u + 1u]);
    let row = reference_row(at);
    let number = select(at, row.first, reference_args.numbered != 0u);
    var t = row.transform;
    t.scale *= size;
    let center = reference_place(t, shape_quad.center.xyz + reference_shift(size));
    let looking = normalize(center * reference_args.eye.w - reference_args.eye.xyz);

    // How much of the shape faces the camera, and how much of what is seen, looked at
    // from where the shape is itself. So is everything else, as that is where the shape is
    // known: only what is kept is turned back into the world.
    let turned_back = vec4<f32>(-t.rotation.xyz, t.rotation.w);
    let mirror = sign(t.scale);
    let local = quat_rotate(turned_back, looking) * mirror;
    let random = quad_random(number);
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
    if (reference_args.one_sided != 0u) {
        seen = select(seen & front, front, (seen & front) == 0u);
    }
    var facing_seen = 0.0;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        facing_seen += select(0.0, abs(quad_facing(i, local)), (seen >> i & 1u) != 0u);
    }
    if (facing_seen == 0.0) {
        return vec4<u32>(0u);
    }

    let scale = abs(t.scale);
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
    let ends = sqrt(short + wide * hidden);
    let width = sqrt(wide);

    var left = facing_seen * (f32(quad_random(random) >> 8u) + 0.5) / 16777216.0;
    var picked = 0u;
    for (var i = 0u; i < QUAD_POINTS && left > 0.0; i++) {
        if ((seen >> i & 1u) != 0u) {
            picked = i;
            left -= abs(quad_facing(i, local));
        }
    }
    // How far each corner is behind the middle, along and across: the first two are of one side,
    // and the last two of the other.
    // The quads the sun sees are turned another way than the ones the camera sees,
    // and would put half of each into its own shadow: they are behind the shape.
    var behind = vec4<f32>(half_length);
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
        let plane = shape_quad.positions[picked].w * sign(faces) + shape_quad.across.w * saturate(2.0 - size);
        let along = vec4<f32>(-1.0, 1.0, -1.0, 1.0);
        let over = vec4<f32>(-1.0, -1.0, 1.0, 1.0);
        let before = along * (dot(way, toward) * ends)
            + over * (dot(cross(local, way), toward) * mirror * width) - plane * scale / size;
        // And not behind all of the shape, where the plane is seen from its edge.
        let settled = min(before / max(abs(faces), 1e-3), vec4<f32>(half_length));
        behind = max(along * deep - reach * scale, settled);
    }

    let over_full = 1.0 / (QUAD_REACH * half_length);
    let half_size = vec2<u32>(saturate(vec2<f32>(ends, width) * over_full) * QUAD_MOST + 0.5);
    return vec4<u32>(
        pack2x16snorm(quad_flat(quat_rotate(t.rotation, way) * mirror)),
        half_size.x | half_size.y << 14u | picked << 28u,
        pack2x16snorm(behind.xy * over_full),
        pack2x16snorm(behind.zw * over_full),
    );
}

// Where a direction is on an octahedron which is folded flat.
fn quad_flat(way: vec3<f32>) -> vec2<f32> {
    let flat_down = way.xy / dot(abs(way), vec3<f32>(1.0));
    let sides = select(vec2<f32>(-1.0), vec2<f32>(1.0), flat_down >= vec2<f32>(0.0));
    return select(flat_down, (1.0 - abs(flat_down.yx)) * sides, way.z < 0.0);
}

// One invocation for each reference which is a quad.
@compute @workgroup_size(64)
fn cs_quads(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let nth = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + lane;
    let references = visible_references[1];
    if (nth >= references) {
        return;
    }
    // Where the list of the first grid is, see `grid_patches`.
    let index = reference_args.rows - references + nth;
    let quad = quad_of(index);
    let at = quads_start() + index * 4u;
    visible_references[at] = quad.x;
    visible_references[at + 1u] = quad.y;
    visible_references[at + 2u] = quad.z;
    visible_references[at + 3u] = quad.w;
}
