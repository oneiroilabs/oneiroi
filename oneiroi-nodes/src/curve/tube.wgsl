alias SurfaceRow = SweepRow;

fn surface_row(piece: TubePatch, u: f32) -> SweepRow {
    return sweep_row(piece.segment, piece.kind, piece.span, piece.scale, u);
}

fn surface_at(piece: TubePatch, row: SweepRow, uv: vec2<f32>) -> SurfacePoint {
    let angle = uv.y * 6.2831855;
    let frame = row.frame;
    let outwards = frame.normal * cos(angle) + frame.binormal * sin(angle);
    if (piece.kind != PatchKind_Side) {
        return SurfacePoint(frame.position + outwards * piece.radius * row.scale * piece.scale.x, row.facing);
    }
    let offset = outwards * piece.radius * row.scale;
    let along = mix(
        sweep_cut(offset, frame.tangent, piece.miter_start),
        sweep_cut(offset, frame.tangent, piece.miter_end),
        uv.x,
    );
    let normal = sweep_leaning(outwards, outwards * piece.radius, frame.tangent, row.speed, row.growth);
    return SurfacePoint(frame.position + offset + frame.tangent * along, normal);
}

// The same as `TubePatch::meters`.
fn surface_meters(piece: TubePatch, uv: vec2<f32>) -> vec2<f32> {
    let scale = sweep_row_scale(piece.kind, piece.scale, uv.x);
    if (piece.kind != PatchKind_Side) {
        let angle = uv.y * 6.2831855;
        return vec2<f32>(cos(angle), sin(angle)) * abs(piece.radius) * scale * piece.scale.x;
    }
    return vec2<f32>(
        6.2831855 * uv.y * abs(piece.radius * scale),
        sweep_spine_meters(piece.segment, piece.span, uv.x),
    );
}
