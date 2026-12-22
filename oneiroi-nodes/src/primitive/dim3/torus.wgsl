// A torus, the same as `Torus` on the CPU.

// Where around the ring: the sine and the cosine.
alias SurfaceRow = vec2<f32>;

fn surface_row(shape: Torus, u: f32) -> vec2<f32> {
    return primitive_turn(u);
}

fn surface_at(shape: Torus, row: vec2<f32>, uv: vec2<f32>) -> SurfacePoint {
    let tube = primitive_turn(uv.y);
    let outwards = vec3<f32>(row.x, 0.0, row.y);
    let local = outwards * (shape.major + shape.minor * tube.y) - vec3<f32>(0.0, 1.0, 0.0) * (shape.minor * tube.x);
    let normal = outwards * tube.y - vec3<f32>(0.0, 1.0, 0.0) * tube.x;
    return SurfacePoint(
        quat_rotate(shape.rotation, local) + shape.origin,
        quat_rotate(shape.rotation, normal),
    );
}

// The whole of it decides into how many pieces it is cut.
fn surface_split_from(shape: Torus) -> Torus {
    return shape;
}

// Around the tube and around the ring, the same as `Torus::meters`.
fn surface_meters(shape: Torus, uv: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(6.2831855 * abs(shape.minor) * uv.y, 6.2831855 * abs(shape.major) * uv.x);
}
