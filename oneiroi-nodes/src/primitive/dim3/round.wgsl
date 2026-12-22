// Cylinders and cones, the same as `round_row` and `round_at` on the CPU.

struct RoundRow {
    radius: f32,
    height: f32,
}

alias SurfaceRow = RoundRow;

// The ring at `u` of face `face` (see `Face`). Where faces meet, both make exactly the same ring.
fn round_row(bottom: f32, top: f32, height: f32, face: u32, u: f32) -> RoundRow {
    if (face == Face_Side) {
        return RoundRow(bottom * (1.0 - u) + top * u, height * u);
    }
    if (face == Face_Bottom) {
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
    if (face == Face_Side) {
        let slanted = outwards * abs(height) + vec3<f32>(0.0, 1.0, 0.0) * (abs(bottom) - abs(top));
        normal = vec3<f32>(0.0);
        if (dot(slanted, slanted) > 0.0) {
            normal = normalize(slanted);
        }
    } else if (face == Face_Bottom) {
        normal = vec3<f32>(0.0, -1.0, 0.0);
    }
    return SurfacePoint(local, normal);
}

// Meters on a face, see `round_meters` in round.rs: the side rolled out
// flat around where its tip is, the caps as seen from above.
fn round_meters(bottom: f32, top: f32, height: f32, face: u32, uv: vec2<f32>) -> vec2<f32> {
    if (face == Face_Side) {
        let b = abs(bottom);
        let t = abs(top);
        let slant = length(vec2<f32>(height, b - t));
        let narrowing = select(0.0, (b - t) / slant, slant > 0.0);
        let angle = 6.2831855 * uv.y * narrowing;
        let around = 6.2831855 * uv.y;
        let radius = b * (1.0 - uv.x) + t * uv.x;
        return vec2<f32>(
            radius * around * round_sinc(angle),
            slant * uv.x * cos(angle) + b * around * sin(angle * 0.5) * round_sinc(angle * 0.5),
        );
    }
    let row = round_row(bottom, top, height, face, uv.x);
    return primitive_turn(uv.y) * row.radius;
}

fn round_sinc(x: f32) -> f32 {
    return select(sin(x) / x, 1.0, abs(x) < 1e-4);
}
