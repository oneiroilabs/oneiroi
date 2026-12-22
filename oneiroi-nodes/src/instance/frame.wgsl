// Where a shape put onto point `point` goes, turned as `align` says and
// varied. The same as `Placing::onto` on the CPU. Needs `aligned_rotation`
// and `varied_rotation`.
fn copy_frame(point: u32) -> Similarity {
    let frame = in_points(point);
    var scale = 1.0;
    if (in_scale_len() > 0u) {
        scale = in_scale(0u);
    }
    var align = Align_Frame;
    if (in_align_len() > 0u) {
        align = min(in_align(0u), Align_Position);
    }
    var random_scale = 0.0;
    if (in_random_scale_len() > 0u) {
        random_scale = in_random_scale(0u);
    }
    var random_turn = 0.0;
    if (in_random_turn_len() > 0u) {
        random_turn = in_random_turn(0u);
    }
    var seed = 0u;
    if (in_seed_len() > 0u) {
        seed = in_seed(0u);
    }
    let hash = pcg(point ^ pcg(seed));
    scale = varied_scale(scale, random_scale, hash);
    let turned = aligned_rotation(frame.normal, frame.binormal, frame.tangent, align);
    let rotation = varied_rotation(turned, align, random_turn, hash);
    return Similarity(rotation, frame.position, scale);
}
