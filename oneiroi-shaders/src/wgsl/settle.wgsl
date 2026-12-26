// Where to draw a point of a reference which is `size` times as large as it is, as it stands for
// others which are left out: what is seen of its surface stays in the planes it is in at its own
// size. Without this, a brick four times as large would stick out of its wall, cover the windows
// next to it and shade the wall. What is thin sticks out of nothing, however large it is, and
// is left as it is, see `ReferenceArgs::settles`.
//
// The point only moves away from `eye`, so the picture of the reference is the same, and only what
// it hides changes. `origin` is where the reference grows from. `eye.w` is 1, or 0 without
// perspective, and then the rest is the way against which all is looked at. `normal` may have
// any length: it and the one of the line of sight cancel out, which saves two square roots.
fn settled(position: vec3<f32>, normal: vec3<f32>, origin: vec3<f32>, size: f32, eye: vec4<f32>) -> vec3<f32> {
    let sight = position * eye.w - eye.xyz;
    let out = position - origin;
    // As far for what faces away: towards `eye`, to its own plane, it would come out in front.
    let lifted = abs(dot(out, normal)) * (1.0 - 1.0 / size);
    let away = lifted / max(abs(dot(sight, normal)), 1e-30);
    // Where the plane is seen from its edge it may be anywhere, so no farther than the reference is large.
    let most = sqrt(dot(out, out) / dot(sight, sight));
    return position + sight * min(away, most);
}
