alias SurfaceRow = SweepRow;

fn surface_row(shape: SweptPatch, u: f32) -> SweepRow {
    return sweep_row(shape.spine, shape.kind, shape.span, shape.scale, u);
}

fn surface_at(shape: SweptPatch, row: SweepRow, uv: vec2<f32>) -> SurfacePoint {
    let outline = curve_point(shape.profile, uv.y).position;
    let frame = row.frame;
    let across = frame.normal * outline.x + frame.binormal * outline.y;
    if (shape.kind != PatchKind_Side) {
        return SurfacePoint(frame.position + across * row.scale * shape.scale.x, row.facing);
    }
    let tangent = curve_tangent(shape.profile, uv.y).xy;

    // To the right of the direction the profile runs in.
    var flat_out = vec2<f32>(0.0);
    let len = length(tangent);
    if (len > 1e-30) {
        flat_out = vec2<f32>(tangent.y, -tangent.x) / len;
    }
    let outwards = frame.normal * flat_out.x + frame.binormal * flat_out.y;
    let offset = across * row.scale;
    let along = mix(
        sweep_cut(offset, frame.tangent, shape.miter_start),
        sweep_cut(offset, frame.tangent, shape.miter_end),
        uv.x,
    );
    return SurfacePoint(
        frame.position + offset + frame.tangent * along,
        sweep_leaning(outwards, across, frame.tangent, row.speed, row.growth),
    );
}

// The same as `SweptPatch::meters`.
fn surface_meters(shape: SweptPatch, uv: vec2<f32>) -> vec2<f32> {
    let scale = sweep_row_scale(shape.kind, shape.scale, uv.x);
    if (shape.kind != PatchKind_Side) {
        return curve_point(shape.profile, uv.y).position.xy * scale * shape.scale.x;
    }
    let around = shape.profile.cumulative_length - shape.profile.length + curve_length_until(shape.profile, uv.y);
    return vec2<f32>(
        around * abs(scale),
        sweep_spine_meters(shape.spine, shape.span, uv.x),
    );
}
