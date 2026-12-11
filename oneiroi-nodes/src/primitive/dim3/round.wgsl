// Cylinders and cones, the same as `round_row` and `round_at` on the CPU.

struct RoundRow {
    radius: f32,
    height: f32,
}

alias SurfaceRow = RoundRow;

// The ring at `u` of face `face` (0 the side, 1 the bottom cap, 2 the top
// cap). Where faces meet, both make exactly the same ring.
fn round_row(bottom: f32, top: f32, height: f32, face: u32, u: f32) -> RoundRow {
    if (face == 0u) {
        return RoundRow(bottom * (1.0 - u) + top * u, height * u);
    }
    if (face == 1u) {
        return RoundRow(bottom * u, 0.0);
    }
    return RoundRow(top * (1.0 - u), height);
}

// The point at `v` around a ring, and the normal of the unscaled shape,
// around the origin.
fn round_at(bottom: f32, top: f32, height: f32, face: u32, row: RoundRow, v: f32) -> SurfacePoint {
    let around = primitive_turn(v);
    let outwards = vec3<f32>(around.x, 0.0, around.y);
    let local = outwards * row.radius + vec3<f32>(0.0, 1.0, 0.0) * row.height;
    var normal = vec3<f32>(0.0, 1.0, 0.0);
    if (face == 0u) {
        let slanted = outwards * abs(height) + vec3<f32>(0.0, 1.0, 0.0) * (abs(bottom) - abs(top));
        normal = vec3<f32>(0.0);
        if (dot(slanted, slanted) > 0.0) {
            normal = normalize(slanted);
        }
    } else if (face == 1u) {
        normal = vec3<f32>(0.0, -1.0, 0.0);
    }
    return SurfacePoint(local, normal);
}
