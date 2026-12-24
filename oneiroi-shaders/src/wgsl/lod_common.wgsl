struct LodArgs {
    view_projection: mat4x4<f32>,
    light: vec4<f32>,
    color: vec4<f32>,
    // Where the camera is, w = 1, or the way back towards it, w = 0.
    eye: vec4<f32>,
    // From where what is drawn is itself into the world, as rows.
    world: mat3x4<f32>,
    viewport: vec2<f32>,
    // How far what is drawn may be off on screen, in pixels.
    error: f32,
    offset: u32,
    max_level: u32,
    debug: u32,
    patches: u32,
    capacity: u32,
    split_capacity: u32,
    max_split: u32,
    slices: u32,
    batches: u32,
    mirrored: u32,
}

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var<uniform> args: LodArgs;

// How many steps each edge of a patch gets. They are not whole numbers:
// what is behind the point is how far the next finer steps have slid in.
struct Lod {
    // The edges which run along the patch, at v = 0 and at v = 1.
    along: vec2<f32>,
    // The edges which run across it, at u = 0 and at u = 1.
    across: vec2<f32>,
    // The inside, along and across: at least as fine as its finest edge
    // each way, finer where its middle is larger than its edges.
    inside: vec2<f32>,
}

// The way the camera looks at `position`, not of any length in particular.
fn lod_looking(position: vec3<f32>) -> vec3<f32> {
    return position * args.eye.w - args.eye.xyz;
}

// How much a point with `normal` faces the camera, from -1 for straight
// away to 1 for straight at it, 0 where it can not tell.
fn lod_facing(position: vec3<f32>, normal: vec3<f32>) -> f32 {
    let looking = lod_looking(position);
    if (dot(normal, normal) < 1e-12 || dot(looking, looking) < 1e-12) {
        return 0.0;
    }
    return -dot(normalize(normal), normalize(looking));
}

// What a vertex hands on as its `detail`: how fine its patch is drawn, or
// coloured by facing, how much it faces the camera.
fn lod_vertex_detail(lod: Lod, point: SurfacePoint) -> f32 {
    if (args.debug == LodColors_Facing) {
        return lod_facing(point.position, point.normal);
    }
    return lod_detail(lod);
}

// The most steps a line gets which is `pixels` long, unless it takes more
// to be anything at all: as many as a circle with a radius of 16 pixels
// gets of the same length. What is tighter than that looks round without,
// and there are a lot of such small things: each with a few triangles more
// they would take longer than all which is large. A step of a circle is off
// by `step^2 / (8 radius)`, and a step as long as it may be for that
// radius is `sqrt(128 error)`.
fn lod_most_steps(pixels: f32) -> f32 {
    return pixels / sqrt(128.0 * args.error);
}

// The smallest power of two which is at least `factor`, as its exponent: out of the bits,
// as `log2` is not exact. What goes around something gets 4 steps, and where `log2` says a
// little more than 2 for that, the grid has 8 for nothing. What is above a power of two by
// less than a 4096th, like by rounding, is taken for it.
fn lod_level(factor: f32) -> u32 {
    return ((bitcast<u32>(max(factor, 1.0)) + 0x7ff7ffu) >> 23u) - 127u;
}

// Where vertex `index` of a grid with 2^grid_level steps lies on an edge
// which gets `factor` steps. The edge only has the vertices of the level
// above `factor`, so the others of the grid fall onto those. Every second
// one of them is on its way from its neighbour to its own place, which it
// reaches when `factor` reaches the level.
fn lod_morph(index: u32, grid_level: u32, factor: f32) -> f32 {
    let level = min(lod_level(factor), grid_level);
    let shift = grid_level - level;
    let k = (index + ((1u << shift) >> 1u)) >> shift;
    let steps = f32(1u << level);
    var place = f32(k) / steps;
    if (level > 0u && (k & 1u) == 1u) {
        let coarser = f32(1u << (level - 1u));
        let slid = clamp((factor - coarser) / coarser, 0.0, 1.0);
        place = mix(f32(k - 1u) / steps, place, slid);
    }
    return place;
}

fn lod_inside(lod: Lod) -> vec2<f32> {
    return lod.inside;
}

// The uv of vertex `index` of a grid with 2^levels steps. The patch may
// need fewer steps than the grid has, then several vertices of the grid
// share a place. The vertices which end up on the rim of the patch follow
// the steps of the edge they are on, which is what the patch next to it
// does as well.
fn lod_uv(lod: Lod, levels: vec2<u32>, index: vec2<u32>) -> vec2<f32> {
    let inside = lod_inside(lod);
    let needed = min(vec2<u32>(lod_level(inside.x), lod_level(inside.y)), levels);
    let shift = levels - needed;
    let k = (index + ((vec2<u32>(1u) << shift) >> vec2<u32>(1u))) >> shift;
    let last = vec2<u32>(1u) << needed;

    var factor = inside;
    if (k.y == 0u) {
        factor.x = lod.along.x;
    } else if (k.y == last.y) {
        factor.x = lod.along.y;
    }
    if (k.x == 0u) {
        factor.y = lod.across.x;
    } else if (k.x == last.x) {
        factor.y = lod.across.y;
    }
    return vec2<f32>(
        lod_morph(k.x, needed.x, factor.x),
        lod_morph(k.y, needed.y, factor.y),
    );
}

fn lod_detail(lod: Lod) -> f32 {
    let inside = lod_inside(lod);
    return log2(max(inside.x, inside.y)) / f32(max(args.max_level, 1u));
}
