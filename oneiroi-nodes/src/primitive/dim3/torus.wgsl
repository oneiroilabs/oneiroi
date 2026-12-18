// A torus, the same as `Torus` on the CPU.

// Where around the ring: the sine and the cosine.
alias SurfaceRow = vec2<f32>;

fn surface_row(piece: Torus, u: f32) -> vec2<f32> {
    return primitive_turn(u);
}

fn surface_at(piece: Torus, row: vec2<f32>, uv: vec2<f32>) -> SurfacePoint {
    let tube = primitive_turn(uv.y);
    let outwards = vec3<f32>(row.x, 0.0, row.y);
    let local = outwards * (piece.major + piece.minor * tube.y) - vec3<f32>(0.0, 1.0, 0.0) * (piece.minor * tube.x);
    let normal = outwards * tube.y - vec3<f32>(0.0, 1.0, 0.0) * tube.x;
    return SurfacePoint(
        primitive_rotate(piece.rotation, local) + piece.origin,
        primitive_rotate(piece.rotation, normal),
    );
}

// The whole of it decides into how many pieces it is cut.
fn surface_split_from(piece: Torus) -> Torus {
    return piece;
}

// Around the tube and around the ring, the same as `Torus::meters`.
fn surface_meters(piece: Torus, uv: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(6.2831855 * abs(piece.minor) * uv.y, 6.2831855 * abs(piece.major) * uv.x);
}
