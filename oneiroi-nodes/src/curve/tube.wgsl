alias SurfaceRow = SweepRow;

fn surface_row(shape: TubePatch, u: f32) -> SweepRow {
    return sweep_row(shape.segment, shape.kind, shape.span, shape.scale, u);
}

fn surface_at(shape: TubePatch, row: SweepRow, uv: vec2<f32>) -> SurfacePoint {
    let angle = uv.y * 6.2831855;
    let pose = row.pose;
    let outwards = pose.normal * cos(angle) + pose.binormal * sin(angle);
    if (shape.kind != PatchKind_Side) {
        return SurfacePoint(pose.position + outwards * shape.radius * row.scale * shape.scale.x, row.facing);
    }
    let offset = outwards * shape.radius * row.scale;
    let along = mix(
        sweep_cut(offset, pose.tangent, shape.miter_start),
        sweep_cut(offset, pose.tangent, shape.miter_end),
        uv.x,
    );
    let normal = sweep_leaning(outwards, outwards * shape.radius, pose.tangent, row.speed, row.growth);
    return SurfacePoint(pose.position + offset + pose.tangent * along, normal);
}

// The same as `TubePatch::meters`.
fn surface_meters(shape: TubePatch, uv: vec2<f32>) -> vec2<f32> {
    let scale = sweep_row_scale(shape.kind, shape.scale, uv.x);
    if (shape.kind != PatchKind_Side) {
        let angle = uv.y * 6.2831855;
        return vec2<f32>(cos(angle), sin(angle)) * abs(shape.radius) * scale * shape.scale.x;
    }
    return vec2<f32>(
        6.2831855 * uv.y * abs(shape.radius * scale),
        sweep_spine_meters(shape.segment, shape.span, uv.x),
    );
}
