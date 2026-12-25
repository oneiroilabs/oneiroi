// A vertex of instance `piece` of draw `draw`: `corner` of its cell `cell`, 0 to 3. Of a
// piece the first bit says across and the second along. The cells of a whole copy go on
// from patch to patch, first along the longer side of each, where they share corners: the
// second bit says along that side.
fn piece_vertex(draw: u32, piece: u32, cell: u32, corner: u32) -> VertexOutput {
    let start = piece_texel(draw);
    let texel = PIECE_WIDTH + (start.x + piece) * PIECE_TEXELS;
    let source = piece_texel(texel);
    let copy = piece_texel(texel + 1u);
    let detail = piece_texel(texel + 2u);
    let more = piece_texel(texel + 3u);
    let lod = Lod(piece_unpack(detail.y), piece_unpack(more.x), piece_unpack(more.y));
    let levels = vec2<u32>(detail.x >> PIECE_ALONG_SHIFT, detail.x >> PIECE_ACROSS_SHIFT) & vec2<u32>(7u);
    let steps = vec2<u32>(1u) << levels;
    let bits = vec2<u32>(corner >> 1u, corner & 1u);
    let within = cell & (steps.x * steps.y - 1u);
    // First across.
    var index = vec2<u32>(within >> levels.y, within & (steps.y - 1u));
    var at = bits;
    var patch_index = 0u;
    var sub_bits = detail.x;
    if (draw >= PIECE_SIZES) {
        patch_index = cell >> (levels.x + levels.y);
        if (patch_index >= (detail.x & PIECE_PATCHES)) {
            // All corners of its triangles in the same place.
            var none: VertexOutput;
            return none;
        }
        sub_bits = 0u;
        if (levels.x >= levels.y) {
            index = vec2<u32>(within & (steps.x - 1u), within >> levels.x);
        } else {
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
    let element = piece_element(PieceSource(source.x, source.y, bitcast<f32>(copy.x), copy.y), patch_index, start.y);
    let sub = sub_of(element, sub_bits);
    let uv = lod_uv(lod, levels, index);
    let point = sub_point(sub, uv);
    var out: VertexOutput;
    out.normal = point.normal;
    material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
    return out;
}
