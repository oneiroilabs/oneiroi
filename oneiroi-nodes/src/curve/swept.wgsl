alias SurfaceRow = SweepRow;

fn surface_row(shape: SweptPatch, u: f32) -> SweepRow {
    return sweep_row(shape.spine, shape.kind, shape.span, shape.scale, u);
}

fn surface_at(shape: SweptPatch, row: SweepRow, uv: vec2<f32>) -> SurfacePoint {
    let profile = curve_point(shape.profile, uv.y);
    let outline = profile.position;
    let pose = row.pose;
    let across = pose.normal * outline.x + pose.binormal * outline.y;
    if (shape.kind != PatchKind_Side) {
        return SurfacePoint(pose.position + across * row.scale * shape.scale.x, row.facing);
    }
    // To the right of the direction the profile runs in, of any length.
    var heading = profile.velocity.xy;
    if (dot(heading, heading) <= 1e-30) {
        heading = curve_tangent(shape.profile, uv.y).xy;
    }
    let flat_out = vec2<f32>(heading.y, -heading.x);
    let outwards = pose.normal * flat_out.x + pose.binormal * flat_out.y;
    let offset = across * row.scale;
    let along = mix(
        sweep_cut(offset, pose.tangent, shape.miter_start),
        sweep_cut(offset, pose.tangent, shape.miter_end),
        uv.x,
    );
    return SurfacePoint(
        pose.position + offset + pose.tangent * along,
        sweep_leaning(outwards, across, pose.tangent, row.speed, row.growth),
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
