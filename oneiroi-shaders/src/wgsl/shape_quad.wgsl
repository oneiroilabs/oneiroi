// What stands for a reference to a few pixels, see `ShapeQuad`.
struct ShapeQuad {
    // The middle of the shape, and half its length.
    center: vec4<f32>,
    // The way it is longest, and how much of its area each point stands for.
    axis: vec4<f32>,
    // The way it is widest across that, as long as it reaches there, and how far it may be
    // in front of the plane of the point it is seen by. Then the way across both.
    across: vec4<f32>,
    through: vec4<f32>,
    // Points spread over it: normals, and which patch and where on it.
    points: array<vec4<u32>, QUAD_POINTS>,
    // Where each of those is, and how far its plane is from the middle, the way its normal points.
    positions: array<vec4<f32>, QUAD_POINTS>,
    // For every direction which of those are not behind another part, a bit for each,
    // and in the upper half how much of the area which faces there.
    seen: array<vec4<u32>, (QUAD_VIEWS * QUAD_VIEWS + 3u) / 4u>,
}

// How many times half the length of the shape 1 stands for in what is kept of a quad: nothing
// of it reaches further.
const QUAD_REACH: f32 = 4.0;
// The most a half width or half length is kept as.
const QUAD_MOST: f32 = 16383.0;

// The first word of the quads, behind the lists: four for each entry of the first two lists,
// so that the quad of a reference is found by where the reference is.
fn quads_start() -> u32 {
    return VISIBLE_HEADER + reference_args.rows * 4u;
}
