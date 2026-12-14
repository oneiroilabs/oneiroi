// Revolve and Loft on the GPU, the same as `revolved` and `lofted_patch`
// on the CPU.

fn nurbs_bezier(segment: CubicNurbsSegmentCache) -> array<vec4<f32>, 4> {
    let m = segment.monomial_basis;
    let a = m[0];
    let b = m[1];
    let c = m[2];
    let d = m[3];
    return array<vec4<f32>, 4>(d, d + c / 3.0, d + (c * 2.0 + b) / 3.0, a + b + c + d);
}
