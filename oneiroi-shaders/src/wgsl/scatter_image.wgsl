// The rows once more for draws which can only read images: two words in a texel, a half
// in each channel, as in `words_at` of `draw_pieces`.
@group(0) @binding(7) var rows_image: texture_storage_2d<rgba16uint, write>;

fn row_written(row: u32) {
    let first = row * ROW_WORDS;
    // A row has as many words as whole texels.
    for (var at = first; at < first + ROW_WORDS; at += 2u) {
        let pair = vec2<u32>(rows[at], rows[at + 1u]);
        let texel = at / 2u;
        textureStore(
            rows_image,
            vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH),
            vec4<u32>(pair.x & 0xffffu, pair.x >> 16u, pair.y & 0xffffu, pair.y >> 16u),
        );
    }
}
