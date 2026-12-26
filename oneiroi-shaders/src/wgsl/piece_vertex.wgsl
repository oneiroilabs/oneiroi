// `cell / by`, for less than 2^16: whole divisions are slow on a GPU, and half a cell more
// is farther from the next whole number than the rounding is off.
fn piece_quotient(cell: u32, by: u32) -> u32 {
    return u32((f32(cell) + 0.5) / f32(by));
}

// A vertex of instance `piece` of draw `draw`: `corner` of its cell `cell`, 0 to 3. Of a
// piece the first bit says across and the second along. The cells of a whole reference go on
// from patch to patch, first along the longer side of each, where they share corners: the
// second bit says along that side.
//
// The host projects it: `position` is where `model` puts it, and its normals `normals`, once it
// is `settled` as seen from `eye`.
fn piece_vertex(
    draw: u32,
    piece: u32,
    cell: u32,
    corner: u32,
    model: mat4x4<f32>,
    normals: mat3x3<f32>,
    eye: vec4<f32>,
) -> VertexOutput {
    let start = piece_texel(draw);
    let texel = PIECE_WIDTH + (start.x + piece) * PIECE_TEXELS;
    let source = piece_texel(texel);
    let reference = piece_texel(texel + 1u);
    let detail = piece_texel(texel + 2u);
    let more = piece_texel(texel + 3u);
    let lod = Lod(piece_unpack(detail.y), piece_unpack(more.x), piece_unpack(more.y));
    let detail_levels = vec2<u32>(detail.x >> PIECE_ALONG_SHIFT, detail.x >> PIECE_ACROSS_SHIFT) & vec2<u32>(7u);
    var steps = vec2<u32>(1u) << detail_levels;
    let bits = vec2<u32>(corner >> 1u, corner & 1u);
    let within = cell & (steps.x * steps.y - 1u);
    // First across.
    var index = vec2<u32>(within >> detail_levels.y, within & (steps.y - 1u));
    var at = bits;
    var patch_index = 0u;
    var sub_bits = detail.x;
    if (draw >= PIECE_SIZES) {
        // Any number of steps, but few enough cells for `piece_quotient`.
        steps = vec2<u32>(vec2<f32>(lod.along.x, lod.across.x));
        patch_index = piece_quotient(cell, steps.x * steps.y);
        if (patch_index >= (detail.x & PIECE_PATCHES)) {
            // All corners of its triangles in the same place.
            var none: VertexOutput;
            return none;
        }
        sub_bits = 0u;
        let inside = cell - patch_index * steps.x * steps.y;
        let long = max(steps.x, steps.y);
        let strip = piece_quotient(inside, long);
        index = vec2<u32>(inside - strip * long, strip);
        if (steps.x < steps.y) {
            index = index.yx;
            // Turned, so that it goes around the same way.
            at = vec2<u32>(1u - bits.y, bits.x);
        }
    }
    index += at;
    // What faces the camera goes around the same way for all: a mirrored one counts its
    // corners across from the other side.
    if ((detail.x & LOD_MIRRORED) != 0u) {
        index.y = steps.y - index.y;
    }
    let element = piece_element(PieceSource(source.x, source.y, bitcast<f32>(reference.x), reference.y), patch_index, start.y);
    let sub = sub_of(element, sub_bits);
    var uv: vec2<f32>;
    if (draw >= PIECE_SIZES) {
        // All of a reference have the same steps, so no edge has other ones. One ends exactly
        // where the next one starts.
        uv = select(vec2<f32>(index) / vec2<f32>(steps), vec2<f32>(1.0), index == steps);
    } else {
        uv = lod_uv(lod, detail_levels, index);
    }
    // One evaluation or the other, never both: a pass which only writes depth needs no normal
    // for the other references, and it is most of what a vertex costs there.
    var point: SurfacePoint;
    var out: VertexOutput;
    if ((detail.x & PIECE_SETTLES) != 0u) {
        point = sub_point(sub, uv);
        let at = (model * vec4<f32>(point.position, 1.0)).xyz;
        let origin = (model * vec4<f32>(place_point(element.world, element.transform.offset), 1.0)).xyz;
        out.position = vec4<f32>(settled(at, normals * point.normal, origin, bitcast<f32>(reference.x), eye), 1.0);
    } else {
        point = sub_point(sub, uv);
        out.position = model * vec4<f32>(point.position, 1.0);
    }
    out.normal = point.normal;
    material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
    return out;
}
