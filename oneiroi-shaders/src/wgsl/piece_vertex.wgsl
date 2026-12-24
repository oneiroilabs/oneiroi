// A vertex of piece `piece` of those with `1 << size` cells: `corner` of its cell
// `cell`, 0 to 3, whose first bit is across and the second along.
fn piece_vertex(size: u32, piece: u32, cell: u32, corner: u32) -> VertexOutput {
    let start = piece_texel(size);
    let texel = PIECE_WIDTH + (start.x + piece) * PIECE_TEXELS;
    let source = piece_texel(texel);
    let copy = piece_texel(texel + 1u);
    let detail = piece_texel(texel + 2u);
    let more = piece_texel(texel + 3u);
    let lod = Lod(piece_unpack(detail.y), piece_unpack(more.x), piece_unpack(more.y));
    let across = detail.x >> PIECE_ACROSS_SHIFT;
    let levels = vec2<u32>(size - across, across);
    // What faces the camera goes around the same way for all: a mirrored piece
    // swaps the corners of each cell which are not on its diagonal.
    var at = vec2<u32>(corner >> 1u, corner & 1u);
    if ((detail.x & LOD_MIRRORED) != 0u) {
        at = at.yx;
    }
    let index = vec2<u32>(cell >> across, cell & ((1u << across) - 1u)) + at;
    let element = piece_element(PieceSource(source.x, source.y, bitcast<f32>(copy.x), copy.y), start.y);
    let sub = sub_of(element, detail.x);
    let uv = lod_uv(lod, levels, index);
    let point = sub_point(sub, uv);
    var out: VertexOutput;
    out.normal = point.normal;
    material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
    return out;
}
