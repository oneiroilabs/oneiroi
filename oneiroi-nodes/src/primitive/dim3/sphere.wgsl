// A sphere or an ellipsoid, the same as `Sphere` on the CPU.

// The cosine and the sine of how far a ring is from the equator.
alias SurfaceRow = vec2<f32>;

fn surface_row(piece: Sphere, u: f32) -> vec2<f32> {
    let angle = 3.1415927 * (u - 0.5);
    // Exactly 0 at the poles, so both are single points.
    return vec2<f32>(max(cos(angle), 0.0), sin(angle));
}

fn surface_at(piece: Sphere, row: vec2<f32>, uv: vec2<f32>) -> SurfacePoint {
    let around = primitive_turn(uv.y);
    let direction = vec3<f32>(row.x * around.x, row.y, row.x * around.y);
    let r = abs(piece.radii);
    // The gradient, `direction / radii`, times the product of all radii.
    let gradient = direction * vec3<f32>(r.y * r.z, r.x * r.z, r.x * r.y);
    var normal = vec3<f32>(0.0);
    if (dot(gradient, gradient) > 0.0) {
        normal = normalize(gradient);
    }
    return SurfacePoint(
        primitive_rotate(piece.rotation, piece.radii * direction) + piece.origin,
        primitive_rotate(piece.rotation, normal),
    );
}

// The whole of it decides into how many pieces it is cut.
fn surface_split_from(piece: Sphere) -> Sphere {
    return piece;
}

// Around the equator and from pole to pole, the same as `Sphere::meters`.
fn surface_meters(piece: Sphere, uv: vec2<f32>) -> vec2<f32> {
    let r = abs(piece.radii);
    let around = (r.x + r.z) * 0.5;
    return vec2<f32>(6.2831855 * around * uv.y, 3.1415927 * (r.y + around) * 0.5 * uv.x);
}
