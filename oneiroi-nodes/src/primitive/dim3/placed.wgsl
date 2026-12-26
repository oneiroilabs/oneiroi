// The pose of a primitive put where `place` puts things, the same as
// `PrimitivePose::placed` on the CPU. Needs `quat_mul` and `quat_from_basis`.

fn pose_rotation_placed(rotation: vec4<f32>, place: Placement) -> vec4<f32> {
    let turn = quat_from_basis(place.rotation[0], place.rotation[1], place.rotation[2]);
    return normalize(quat_mul(turn, rotation));
}

fn pose_origin_placed(origin: vec3<f32>, place: Placement) -> vec3<f32> {
    return place.rotation * origin * place.scale + place.offset;
}
