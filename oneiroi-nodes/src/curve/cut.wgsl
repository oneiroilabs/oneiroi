
// How far a point `offset` across the curve, where it heads `tangent`, is
// moved along it to lie on the plane through the curve with the normal
// `miter`: where it meets its neighbour at a corner. Nothing without one.
fn sweep_cut(offset: vec3<f32>, tangent: vec3<f32>, miter: vec4<f32>) -> f32 {
    let facing = dot(tangent, miter.xyz);
    if (abs(facing) < 1e-3) {
        return 0.0;
    }
    return -dot(offset, miter.xyz) / facing;
}

struct SweepCap {
    frame: CurveFrame,
    scale: f32,
    facing: vec3<f32>,
}

// Where a cap is and how far out its point at `u` is, the same as `cap` on
// the CPU.
fn sweep_cap(segment: CubicNurbsSegmentCache, kind: u32, u: f32) -> SweepCap {
    let at_end = kind == 2u;
    let frame = curve_frame(segment, select(0.0, 1.0, at_end));
    var scale = 0.0;
    if (kind == 1u) {
        scale = u;
    } else if (kind == 2u) {
        scale = 1.0 - u;
    }
    return SweepCap(frame, scale, select(-frame.tangent, frame.tangent, at_end));
}

// The scale `a + b u + c u² + d u³` at `u`, and how fast it changes.
fn sweep_scale(scale: vec4<f32>, u: f32) -> vec2<f32> {
    return vec2<f32>(
        scale.x + u * (scale.y + u * (scale.z + u * scale.w)),
        scale.y + u * (2.0 * scale.z + u * 3.0 * scale.w),
    );
}

// The normal of a swept surface which leans back where it widens, the same
// as `leaning` on the CPU.
fn sweep_leaning(outwards: vec3<f32>, offset: vec3<f32>, tangent: vec3<f32>, speed: f32, growth: f32) -> vec3<f32> {
    let normal = outwards * speed - tangent * dot(outwards, offset) * growth;
    let len = length(normal);
    if (len > 1e-30) {
        return normal / len;
    }
    return outwards;
}

// What every point of a ring of a sweep shares, the same as `SweepRow` on
// the CPU: the frame of the spine, how fast it runs, how large the profile
// is and how fast that changes. On a cap `scale` is how far out the ring
// is, and `facing` where the cap faces.
struct SweepRow {
    frame: CurveFrame,
    speed: f32,
    scale: f32,
    growth: f32,
    facing: vec3<f32>,
}

// The ring at `u` of a patch of `kind` which covers `span` of `spine`.
fn sweep_row(spine: CubicNurbsSegmentCache, kind: u32, span: vec2<f32>, scale: vec4<f32>, u: f32) -> SweepRow {
    if (kind != 0u) {
        let cap = sweep_cap(spine, kind, u);
        return SweepRow(cap.frame, 0.0, cap.scale, 0.0, cap.facing);
    }
    let t = mix(span.x, span.y, u);
    let sized = sweep_scale(scale, u);
    return SweepRow(
        curve_frame(spine, t),
        curve_speed(spine, t) * (span.y - span.x),
        sized.x,
        sized.y,
        vec3<f32>(0.0),
    );
}
