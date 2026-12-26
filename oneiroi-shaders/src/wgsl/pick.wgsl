// Finds what of the pieces which are drawn is under one point of the screen: the same
// triangles as the draw has, without drawing them.

struct PickArgs {
    // As the camera sees what is picked, moved so that the point is at the middle.
    clip_from_group: mat4x4<f32>,
    // Where the hits of the places start.
    first: u32,
    // 1 if only the front of a surface is seen, 2 if that turns the other way.
    front: u32,
    // 0 if all places are one hit.
    apart: u32,
    _a: u32,
}

@group(0) @binding(18) var<uniform> pick_args: PickArgs;
// The depth of what is closest at each place, as bits: they are in the same order as the
// numbers. 0 where nothing is.
@group(0) @binding(19) var<storage, read_write> pick_hits: array<atomic<u32>>;
// The workgroups for each draw.
@group(0) @binding(20) var<storage, read_write> pick_work: array<u32>;
// What `cs_piece_draws` left, see `pieces.wgsl`.
@group(0) @binding(21) var<storage, read_write> pick_draws: array<u32>;

struct Pick {
    // Which draw a dispatch is for.
    draw: u32,
    _a: u32,
    _b: u32,
    _c: u32,
}
var<immediate> pick: Pick;

// How many cells each instance of a draw has, of two triangles.
fn pick_cells(draw: u32) -> u32 {
    return pick_draws[draw * 5u] / 6u;
}

@compute @workgroup_size(1)
fn cs_pick_args() {
    // The surface may have fewer draws, see `cs_piece_draws`.
    let draws = arrayLength(&pick_draws) / 5u;
    for (var draw = 0u; draw < PIECE_DRAWS; draw++) {
        if (draw >= draws) {
            pick_work[draw * 3u] = 0u;
            pick_work[draw * 3u + 1u] = 0u;
            pick_work[draw * 3u + 2u] = 0u;
            continue;
        }
        let cells = pick_draws[draw * 5u + 1u] * pick_cells(draw);
        let workgroups = (cells + 63u) / 64u;
        pick_work[draw * 3u] = min(workgroups, WORKGROUPS_PER_ROW);
        pick_work[draw * 3u + 1u] = (workgroups + WORKGROUPS_PER_ROW - 1u) / WORKGROUPS_PER_ROW;
        pick_work[draw * 3u + 2u] = 1u;
    }
}

fn pick_cross(a: vec4<f32>, b: vec4<f32>) -> f32 {
    return a.x * b.y - a.y * b.x;
}

// The depth of a triangle in the middle of the screen, 0 if it is not there. The weights
// of its corners are found before dividing by `w`, so it can go behind the camera.
fn pick_triangle(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>) -> f32 {
    let weights = vec3<f32>(pick_cross(b, c), pick_cross(c, a), pick_cross(a, b));
    let against = all(weights >= vec3<f32>(0.0));
    let along = all(weights <= vec3<f32>(0.0));
    let sum = weights.x + weights.y + weights.z;
    // Where a patch ends in a point, some have equal corners. Their weights are only what
    // rounding leaves, which can have one sign, so the area has to be more than that.
    let far = max(max(dot(a.xy, a.xy), dot(b.xy, b.xy)), dot(c.xy, c.xy));
    if ((!against && !along) || abs(sum) <= 1e-6 * far) {
        return 0.0;
    }
    let seen = select(against, !against, pick_args.front == 1u);
    if (pick_args.front != 0u && !seen) {
        return 0.0;
    }
    let share = weights / sum;
    let w = dot(share, vec3<f32>(a.w, b.w, c.w));
    let depth = dot(share, vec3<f32>(a.z, b.z, c.z)) / w;
    return select(0.0, depth, w > 0.0 && depth <= 1.0);
}

@compute @workgroup_size(64)
fn cs_pick(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let at = (workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    let cells = pick_cells(pick.draw);
    let piece = at / max(cells, 1u);
    if (piece >= pick_draws[pick.draw * 5u + 1u]) {
        return;
    }
    let cell = at - piece * cells;
    // Read before the corners: behind them, the place was wrong with D3D12 on an RX 7800 XT,
    // though both numbers were right.
    let start = piece_texel(pick.draw);
    let reference = piece_texel(PIECE_WIDTH + (start.x + piece) * PIECE_TEXELS + 1u).y;
    let place = pick_args.first + reference / start.y * pick_args.apart;
    var corners: array<vec4<f32>, 4>;
    for (var corner = 0u; corner < 4u; corner++) {
        // Settled or not, it is at the same point of the picture, so nothing is known of the eye.
        let model = pick_args.clip_from_group;
        let vertex = piece_vertex(pick.draw, piece, cell, corner, model, mat3x3<f32>(), vec4<f32>());
        corners[corner] = pick_args.clip_from_group * vec4<f32>(vertex.world, 1.0);
    }
    let depth = max(
        pick_triangle(corners[0], corners[2], corners[1]),
        pick_triangle(corners[1], corners[2], corners[3]),
    );
    if (depth <= 0.0) {
        return;
    }
    atomicMax(&pick_hits[place], bitcast<u32>(depth));
}
