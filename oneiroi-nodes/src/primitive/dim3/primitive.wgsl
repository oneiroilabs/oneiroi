// What every primitive shares, the same as `PrimitivePose` on the CPU.

// The sine and cosine of `turns` whole turns, where 1 is exactly 0: the
// points where a surface closes on itself are where it starts, to the bit.
fn primitive_turn(turns: f32) -> vec2<f32> {
    let angle = fract(turns) * 6.2831855;
    return vec2<f32>(sin(angle), cos(angle));
}

