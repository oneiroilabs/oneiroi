// A rational bicubic patch, the same as `NurbsPatch` on the CPU.

struct NurbsRow {
    // The homogeneous control points of the curve across the patch at one
    // `u`, one per column, and how they move along `u`.
    points: mat4x4<f32>,
    derivatives: mat4x4<f32>,
}

alias SurfaceRow = NurbsRow;

fn nurbs_bernstein(t: f32) -> vec4<f32> {
    let s = 1.0 - t;
    return vec4<f32>(s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t);
}

fn nurbs_bernstein_derivative(t: f32) -> vec4<f32> {
    let s = 1.0 - t;
    return vec4<f32>(-3.0 * s * s, 3.0 * s * (s - 2.0 * t), 3.0 * t * (2.0 * s - t), 3.0 * t * t);
}

// Not `surface_row` itself, which references wrap under the same name.
fn nurbs_row(shape: NurbsPatch, u: f32) -> NurbsRow {
    let b = nurbs_bernstein(u);
    let db = nurbs_bernstein_derivative(u);
    return NurbsRow(
        shape.u0 * b.x + shape.u1 * b.y + shape.u2 * b.z + shape.u3 * b.w,
        shape.u0 * db.x + shape.u1 * db.y + shape.u2 * db.z + shape.u3 * db.w,
    );
}

fn surface_row(shape: NurbsPatch, u: f32) -> NurbsRow {
    return nurbs_row(shape, u);
}

struct NurbsDerivatives {
    position: vec3<f32>,
    along: vec3<f32>,
    across: vec3<f32>,
}

fn nurbs_derivatives(row: NurbsRow, v: f32) -> NurbsDerivatives {
    let b = nurbs_bernstein(v);
    let db = nurbs_bernstein_derivative(v);
    let point = row.points * b;
    let along = row.derivatives * b;
    let across = row.points * db;
    let position = point.xyz / point.w;
    return NurbsDerivatives(
        position,
        (along.xyz - position * along.w) / point.w,
        (across.xyz - position * across.w) / point.w,
    );
}

fn nurbs_inwards(t: f32) -> f32 {
    return select(t - 1e-3, t + 1e-3, t < 0.5);
}

// The same as `degenerate` on the CPU.
fn nurbs_degenerate(along: vec3<f32>, across: vec3<f32>) -> bool {
    let a = length(along);
    let b = length(across);
    return min(a, b) <= 1e-5 * max(a, b) || length(cross(across, along)) <= 1e-6 * a * b;
}

fn surface_at(shape: NurbsPatch, row: NurbsRow, uv: vec2<f32>) -> SurfacePoint {
    let d = nurbs_derivatives(row, uv.y);
    var normal = cross(d.across, d.along);
    // At a pole, or where an edge shrinks to a point: the normal of a
    // point just inside, which tends to the same.
    if (nurbs_degenerate(d.along, d.across)) {
        let inside = nurbs_derivatives(nurbs_row(shape, nurbs_inwards(uv.x)), nurbs_inwards(uv.y));
        normal = cross(inside.across, inside.along);
    }
    let len = length(normal);
    if (len > 0.0) {
        normal = normal / len;
    }
    return SurfacePoint(d.position, normal);
}
