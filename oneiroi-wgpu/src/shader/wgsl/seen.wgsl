// How far apart neighbouring pixels are at `position` on the surface. Call
// it where all of the quad still runs, before any branch or discard: in
// control flow that differs within a quad, derivatives are undefined, and
// some GPUs then give garbage.
fn surface_footprint(position: vec3<f32>) -> f32 {
    return max(length(dpdx(position)), length(dpdy(position)));
}

// `normal` on the side of the surface the camera sees, so that both sides are
// lit alike. The triangle decides which side that is: along an outline, normals
// of triangles which face the camera point a little away from it, and turned
// around they would be lit from behind. It takes derivatives, so call it where
// `surface_footprint` is called.
fn surface_seen_side(position: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let eye = host_eye();
    let view = eye.xyz - position * eye.w;
    let flat_normal = cross(dpdx(position), dpdy(position));
    let behind = dot(flat_normal, normal) * dot(flat_normal, view) < 0.0;
    return select(normal, -normal, behind);
}
