// As `pcg`, but another number than the one it is thinned out by.
fn quad_hash(index: u32) -> u32 {
    let state = (index ^ 0x51ab1eu) * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// Which points of the shape are seen from `looking`, a bit for each: those from one
// of the four directions around it which are known, more often a closer one.
fn quad_seen_from(looking: vec3<f32>, chance: vec2<f32>) -> u32 {
    let e = looking.xy / (abs(looking.x) + abs(looking.y) + abs(looking.z));
    let folded = (1.0 - abs(e.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), e >= vec2<f32>(0.0));
    let at = select(e, folded, looking.z < 0.0) * 4.0 + 4.0;
    let node = min(vec2<u32>(at + chance), vec2<u32>(8u));
    let index = node.y * 9u + node.x;
    let mask = copy_args.quad_visible[index / 8u][index / 2u % 4u] >> (16u * (index % 2u)) & 0xffffu;
    return select(mask, 0xffffu, mask == 0u);
}

// Copies of a few pixels, drawn as a single quad which faces the camera: as long
// as the shape seen from there, and as wide as it takes to cover as much. Its
// colour and normal are those of one point of the shape, picked by the number of
// the copy among a few spread evenly over it, more often one which faces the
// camera: together many copies look like the shape does, and nothing has to be
// averaged before.
fn quad_vertex(copy: u32, corner: vec2<u32>) -> VertexOutput {
    let first = copy * copy_args.slots;
    var shape = element(first);
    let center = placed_position(shape, copy_args.quad_center.xyz);
    let half_length = copy_args.quad_center.w;
    let along = placed_position(shape, copy_args.quad_center.xyz + copy_args.quad_axis.xyz * half_length) - center;
    let whole = dot(along, along);
    let looking = normalize(center * copy_args.quad_eye.w - copy_args.quad_eye.xyz);

    // How much of the shape faces the camera, looked at from where it is itself:
    // what it covers from there goes with it.
    let turned_back = vec4<f32>(-shape.transform.rotation.xyz, shape.transform.rotation.w);
    let local = quat_rotate(turned_back, looking) * sign(shape.transform.scale);
    var total = 0.0;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        total += abs(dot(bitcast<vec3<f32>>(copy_args.quad_points[i].xyz), local));
    }
    let area = total * copy_args.quad_axis.w * whole / (half_length * half_length);

    // What of its axis is seen, and at its ends what of its width behind that:
    // `area = 4 w sqrt(seen^2 + w^2 hidden)`.
    let deep = dot(along, looking);
    let seen = along - looking * deep;
    let hidden = deep * deep / whole;
    let short = dot(seen, seen);
    let wide = area * area * 0.125 / (short + sqrt(short * short + hidden * area * area * 0.25));
    let half_width = sqrt(wide);
    let long = sqrt(short + wide * hidden);
    let any_way = cross(looking, select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(looking.y) < 0.9));
    let way = normalize(select(any_way, seen, short > 1e-6 * whole));
    let side = cross(looking, way) * half_width;
    let place = vec2<f32>(corner) * 2.0 - 1.0;
    let around = select(1.0, -1.0, args.mirrored != 0u);
    var position = center + way * long * place.x + side * place.y * around;
    // The quads the sun sees face another way than those of the camera, and would
    // cast shadows on half of them: they are behind the shape instead.
    if (copy_args.quad_eye.w == 0.0) {
        position += looking * sqrt(whole);
    }

    let hash = quad_hash(shape.number);
    let mask = quad_seen_from(local, vec2<f32>(unpack4x8unorm(hash).xy));
    var visible = 0.0;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        let facing = abs(dot(bitcast<vec3<f32>>(copy_args.quad_points[i].xyz), local));
        visible += select(0.0, facing, (mask >> i & 1u) != 0u);
    }
    var left = visible * (f32(quad_hash(hash) >> 8u) + 0.5) / 16777216.0;
    var picked = QUAD_POINTS - 1u;
    for (var i = 0u; i < QUAD_POINTS; i++) {
        if ((mask >> i & 1u) == 0u) {
            continue;
        }
        left -= abs(dot(bitcast<vec3<f32>>(copy_args.quad_points[i].xyz), local));
        if (left <= 0.0) {
            picked = i;
            break;
        }
    }
    let at = copy_args.quad_points[picked].w;
    shape = element(first + (at >> 16u));
    let uv = vec2<f32>(vec2<u32>(at >> 8u, at) & vec2<u32>(0xffu)) / 256.0;
    var point = surface_point(shape, uv);
    // One on the side which is not seen stands for the one opposite.
    if (dot(point.normal, looking) > 0.0) {
        point.normal = -point.normal;
    }

    var out: VertexOutput;
    out.position = args.view_projection * vec4<f32>(position, 1.0);
    out.normal = point.normal;
    out.detail = 0.0;
    out.meshlet = first;
    material_vertex(&out, shape, uv, point);
    material_world(&out, position);
    return out;
}
