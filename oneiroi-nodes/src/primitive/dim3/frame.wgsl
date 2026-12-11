// What every primitive shares, the same as `Frame` on the CPU.

// `v` turned by the unit quaternion `q`.
fn primitive_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// The sine and cosine of `turns` whole turns, where 1 is exactly 0: the
// points where a surface closes on itself are where it starts, to the bit.
fn primitive_turn(turns: f32) -> vec2<f32> {
    let angle = fract(turns) * 6.2831855;
    return vec2<f32>(sin(angle), cos(angle));
}

