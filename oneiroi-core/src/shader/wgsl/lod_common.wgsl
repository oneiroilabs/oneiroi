struct LodArgs {
    view_projection: mat4x4<f32>,
    light: vec4<f32>,
    color: vec4<f32>,
    // Where the camera is, w = 1, or the way back towards it, w = 0.
    eye: vec4<f32>,
    viewport: vec2<f32>,
    pixels: f32,
    offset: u32,
    max_level: u32,
    debug: u32,
    patches: u32,
    capacity: u32,
    extra: u32,
    max_split: u32,
    runs: u32,
    groups: u32,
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

// The sides of what the camera sees `position` is beyond, a bit each, with
// half again as much room as it sees.
fn lod_beyond(position: vec3<f32>) -> u32 {
    let clip = args.view_projection * vec4<f32>(position, 1.0);
    let reach = clip.w * 1.5;
    var sides = 0u;
    sides |= u32(clip.x < -reach);
    sides |= u32(clip.x > reach) << 1u;
    sides |= u32(clip.y < -reach) << 2u;
    sides |= u32(clip.y > reach) << 3u;
    sides |= u32(clip.w < 0.0) << 4u;
    return sides;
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

fn lod_pixels(position: vec3<f32>) -> vec2<f32> {
    let clip = args.view_projection * vec4<f32>(position, 1.0);
    return (clip.xy / max(clip.w, 1e-4) * 0.5 + 0.5) * args.viewport;
}

// Whether nothing within `reach` of `center` can take more than one step:
// no line there which is `longest` in space is longer than a step on
// screen. Only where that is all there is to find out: where nothing can
// be turned away, and nothing is as far beside what the camera sees as
// `lod_beyond` asks for.
fn lod_is_small(center: vec3<f32>, reach: f32, longest: f32) -> bool {
    let rows = transpose(args.view_projection);
    let clip = args.view_projection * vec4<f32>(center, 1.0);
    let depth_reach = reach * length(rows[3].xyz);
    let nearest = clip.w - depth_reach;
    if (any(args.eye != vec4<f32>(0.0)) || nearest <= 1e-4) {
        return false;
    }
    // How far from the middle of the screen anything can be.
    let beside = (abs(clip.xy) + reach * vec2<f32>(length(rows[0].xyz), length(rows[1].xyz))) / nearest;
    if (any(beside > vec2<f32>(1.5))) {
        return false;
    }
    // The most pixels a step in space can take, as far as it goes across
    // what the camera sees and as far as it goes away from it.
    let x = rows[0].xyz * args.viewport.x * 0.5;
    let y = rows[1].xyz * args.viewport.y * 0.5;
    let sum = dot(x, x) + dot(y, y);
    let difference = dot(x, x) - dot(y, y);
    let across = sqrt(0.5 * (sum + sqrt(difference * difference + 4.0 * dot(x, y) * dot(x, y))));
    let away = length(rows[3].xyz) * length(beside * args.viewport * 0.5);
    return longest * (across + away) * 1.001 <= max(args.pixels, 1.0) * nearest;
}

fn lod_level(factor: f32) -> u32 {
    return u32(ceil(log2(max(factor, 1.0))));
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

