alias SurfaceRow = SweepRow;

fn surface_row(piece: SweptPatch, u: f32) -> SweepRow {
    return sweep_row(piece.spine, piece.kind, piece.span, piece.scale, u);
}

fn surface_at(piece: SweptPatch, row: SweepRow, uv: vec2<f32>) -> SurfacePoint {
    let outline = curve_point(piece.profile, uv.y).position;
    let frame = row.frame;
    let across = frame.normal * outline.x + frame.binormal * outline.y;
    if (piece.kind != PatchKind_Side) {
        return SurfacePoint(frame.position + across * row.scale * piece.scale.x, row.facing);
    }
    let tangent = curve_tangent(piece.profile, uv.y).xy;

    // To the right of the direction the profile runs in.
    var flat_out = vec2<f32>(0.0);
    let len = length(tangent);
    if (len > 1e-30) {
        flat_out = vec2<f32>(tangent.y, -tangent.x) / len;
    }
    let outwards = frame.normal * flat_out.x + frame.binormal * flat_out.y;
    let offset = across * row.scale;
    let along = mix(
        sweep_cut(offset, frame.tangent, piece.miter_start),
        sweep_cut(offset, frame.tangent, piece.miter_end),
        uv.x,
    );
    return SurfacePoint(
        frame.position + offset + frame.tangent * along,
        sweep_leaning(outwards, across, frame.tangent, row.speed, row.growth),
    );
}

// The same as `SweptPatch::meters`.
fn surface_meters(piece: SweptPatch, uv: vec2<f32>) -> vec2<f32> {
    let scale = sweep_row_scale(piece.kind, piece.scale, uv.x);
    if (piece.kind != PatchKind_Side) {
        return curve_point(piece.profile, uv.y).position.xy * scale * piece.scale.x;
    }
    let around = piece.profile.cumulative_length - piece.profile.length + curve_length_until(piece.profile, uv.y);
    return vec2<f32>(
        around * abs(scale),
        sweep_spine_meters(piece.spine, piece.span, uv.x),
    );
}
