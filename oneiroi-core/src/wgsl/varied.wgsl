// How a reference differs from the others, out of `hash`, which only it has: the
// same as `Variation` of oneiroi-nodes. Needs `pcg.wgsl`, `similarity.wgsl`
// and the words of `Align`.
fn varied_unit(hash: u32, salt: u32) -> f32 {
    return f32(pcg(hash ^ salt) >> 8u) * (1.0 / 16777216.0);
}

// Never larger than `scale`, so what bounds the shape at `scale` still does.
fn varied_scale(scale: f32, random_scale: f32, hash: u32) -> f32 {
    return scale * (1.0 - clamp(random_scale, 0.0, 1.0) * varied_unit(hash, 1u));
}

// Turned by up to `random_turn` degrees either way about what points up of
// the reference.
fn varied_rotation(rotation: vec4<f32>, align: u32, random_turn: f32, hash: u32) -> vec4<f32> {
    if (random_turn == 0.0) {
        return rotation;
    }
    let half = radians(random_turn) * (varied_unit(hash, 2u) - 0.5);
    let s = sin(half);
    var turn = vec4<f32>(0.0, s, 0.0, cos(half));
    if (align == Align_Pose) {
        // The x of the shape goes along the normal.
        turn = vec4<f32>(s, 0.0, 0.0, cos(half));
    }
    return normalize(quat_mul(rotation, turn));
}
