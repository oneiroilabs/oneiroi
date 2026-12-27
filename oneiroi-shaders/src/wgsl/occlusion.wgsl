// Whether something is hidden behind what is drawn already: behind the farthest of all
// that is drawn where it would be, which the depth mips say for squares of 4 pixels and more.
//
// Each frame culls twice. First what the depth mips of the last frame hide is left out, from
// where the camera was then. Once the rest is drawn, there are depth mips of this frame, and
// of what was left out all is drawn which those do not hide. So whatever the last frame
// said, nothing is missing.

// A camera: its matrix, and how long the rows for x, y, z and w of it are.
struct OcclusionSight {
    view_projection: mat4x4<f32>,
    lengths: vec4<f32>,
}

struct OcclusionArgs {
    last: OcclusionSight,
    now: OcclusionSight,
    // How many triangles a reference has at least which is a quad, and one which is not, and how
    // many pixels across those are which are.
    triangles: vec2<u32>,
    quad_pixels: f32,
}

@group(2) @binding(0) var<uniform> occlusion: OcclusionArgs;
@group(2) @binding(1) var<uniform> occlusion_frame: OcclusionFrame;
@group(2) @binding(2) var depth_mips: texture_2d_array<f32>;
// About how many times 64 triangles were hidden.
@group(2) @binding(3) var<storage, read_write> hidden_triangles: atomic<u32>;

// Whether the first culling of this frame left out what this thread looks at now, or
// what that is in.
var<private> hidden_before: bool = false;
// How many triangles each reference has which this thread found hidden, 0 if none is.
var<private> hides: u32 = 0u;

// Nothing drawn is so much nearer or farther by rounding alone.
const BARELY: f32 = 0.999;

// Whatever is in something hidden is hidden as well, for the test of the whole to stand for
// that of each part. So all of it is only made of what never grows with a smaller sphere.
fn hidden_in(sight: OcclusionSight, frame: u32, center: vec3<f32>, radius: f32) -> bool {
    let at = sight.view_projection * vec4<f32>(center, 1.0);
    let reach = radius * sight.lengths;
    let near = at.w - reach.w;
    if (near <= 1e-3) {
        return false;
    }
    let far = at.w + reach.w;
    let low = at.xy - reach.xy;
    let high = at.xy + reach.xy;
    let first = low / select(vec2<f32>(far), vec2<f32>(near), low < vec2<f32>(0.0));
    let last = high / select(vec2<f32>(near), vec2<f32>(far), high < vec2<f32>(0.0));
    let size = vec2<f32>(occlusion_frame.size);
    let most = occlusion_frame.size - 1u;
    let left_top = saturate(vec2<f32>(first.x, -last.y) * 0.5 + 0.5);
    let right_bottom = saturate(vec2<f32>(last.x, -first.y) * 0.5 + 0.5);
    let low_pixel = min(vec2<u32>(left_top * size), most);
    let high_pixel = min(vec2<u32>(right_bottom * size), most);
    // The finest mip of which two squares each way are enough.
    let across = high_pixel - low_pixel;
    var shift = max(firstLeadingBit(max(across.x, across.y) | 1u) + 1u, 2u);
    if (shift > 2u && all((high_pixel >> vec2<u32>(shift - 1u)) - (low_pixel >> vec2<u32>(shift - 1u)) <= vec2<u32>(1u))) {
        shift--;
    }
    if (shift - 2u >= DEPTH_MIPS) {
        return false;
    }
    let mip = occlusion_frame.mips[shift - 2u].xy;
    let a = low_pixel >> vec2<u32>(shift);
    let b = high_pixel >> vec2<u32>(shift);
    let farthest = min(
        min(
            textureLoad(depth_mips, mip + a, frame, 0).x,
            textureLoad(depth_mips, mip + vec2<u32>(b.x, a.y), frame, 0).x,
        ),
        min(
            textureLoad(depth_mips, mip + vec2<u32>(a.x, b.y), frame, 0).x,
            textureLoad(depth_mips, mip + b, frame, 0).x,
        ),
    );
    // Depth is reversed: more is nearer.
    return (at.z + reach.z) / near < farthest;
}

fn hidden_last(center: vec3<f32>, radius: f32) -> bool {
    return hidden_in(occlusion.last, occlusion_frame.last, center, radius);
}

// Whether what is in the sphere is left out, or all of it if it is many things. Each of them
// is `pixels` across.
fn left_out(center: vec3<f32>, radius: f32, pixels: f32) -> bool {
    switch (occlusion_frame.test) {
        case TEST_LAST: {
            let hidden = hidden_last(center, radius);
            let triangles = select(occlusion.triangles.y, occlusion.triangles.x, pixels <= occlusion.quad_pixels);
            hides = select(0u, triangles, hidden);
            return hidden;
        }
        case TEST_NOW: {
            // What is hidden by a hair is taken for hidden: drawn twice it looks the same, but
            // not drawn at all it would be missing.
            hidden_before = hidden_before || hidden_last(center, radius * BARELY);
            return hidden_in(occlusion.now, occlusion_frame.now, center, radius);
        }
        default: {
            return false;
        }
    }
}

// Whether only what was hidden before is left to draw, and this was not.
fn drawn_before() -> bool {
    return occlusion_frame.test == TEST_NOW && !hidden_before;
}

// Counts the triangles of `references` if they are hidden. Not every thread does, only some
// for all: how many there are about is enough.
fn count_hidden(references: u32) {
    if (hides > 0u) {
        atomicAdd(&hidden_triangles, references * hides / 64u);
    }
}

// Around all references to a cluster, also those which are drawn larger for others.
fn left_out_cluster(cluster: Cluster, pixels: f32) -> bool {
    return left_out(cluster.center, cluster.radius + 3.0 * cluster.largest, pixels);
}
