// Where to draw a point of a copy which is `size` times as large as it is, as it stands for
// others which are left out: what is seen of its surface stays in the planes it is in at its own
// size. Without this, a brick four times as large would stick out of its wall, cover the windows
// next to it and shade the wall.
//
// The point only moves away from `eye`, so the picture of the copy is the same, and only what
// it hides changes. `origin` is where the copy grows from. `eye.w` is 1, or 0 without
// perspective, and then the rest is the way against which all is looked at.
fn settled(position: vec3<f32>, normal: vec3<f32>, origin: vec3<f32>, size: f32, eye: vec4<f32>) -> vec3<f32> {
    if (size <= 1.0) {
        return position;
    }
    let looking = normalize(position * eye.w - eye.xyz);
    let out = position - origin;
    let upright = normalize(normal);
    let lifted = abs(dot(out, upright)) * (1.0 - 1.0 / size);
    // As far for what faces away: towards `eye`, to its own plane, it would come out in front.
    // Where the plane is seen from its edge it may be anywhere.
    let away = lifted / max(abs(dot(looking, upright)), 1e-3);
    return position + looking * min(away, length(out));
}
