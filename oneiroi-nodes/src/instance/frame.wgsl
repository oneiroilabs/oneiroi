// Where a shape put onto point `point` goes, turned as `align` says. The
// same as `aligned` on the CPU. Needs `aligned_rotation`.
fn instance_frame(point: u32) -> Similarity {
    let frame = in_points(point);
    var scale = 1.0;
    if (in_scale_len() > 0u) {
        scale = in_scale(0u);
    }
    var align = Align_Frame;
    if (in_align_len() > 0u) {
        align = min(in_align(0u), Align_Position);
    }
    let rotation = aligned_rotation(frame.normal, frame.binormal, frame.tangent, align);
    return Similarity(rotation, frame.position, scale);
}
