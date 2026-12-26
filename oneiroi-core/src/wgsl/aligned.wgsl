// How a reference on a frame is turned, as an `Align` says: the same as
// `aligned` of oneiroi-nodes. Needs `similarity.wgsl` and the words of
// `Align`.
fn aligned_rotation(normal: vec3<f32>, binormal: vec3<f32>, tangent: vec3<f32>, align: u32) -> vec4<f32> {
    if (align == Align_Pose) {
        return quat_from_basis(normal, binormal, tangent);
    }
    if (align == Align_Upright) {
        // Where it heads, flat; straight up or down it heads nowhere.
        var heading = vec3<f32>(tangent.x, 0.0, tangent.z);
        let len = length(heading);
        if (len > 1e-30) {
            heading = heading / len;
        } else {
            heading = vec3<f32>(1.0, 0.0, 0.0);
        }
        let up = vec3<f32>(0.0, 1.0, 0.0);
        return quat_from_basis(heading, up, cross(heading, up));
    }
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}
