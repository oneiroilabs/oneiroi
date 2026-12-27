// The depth mips, see `occlusion.wgsl`: how far away what is drawn is at most, in squares of
// 4 pixels, 8 pixels and so on. Two dispatches make all of them, as each workgroup goes on
// with what its own threads found: one for each mip would wait for the one before every time.

@group(0) @binding(0) var depth: texture_depth_2d;
@group(0) @binding(1) var depth_sampler: sampler;
@group(0) @binding(2) var<uniform> occlusion_frame: OcclusionFrame;
@group(0) @binding(3) var depth_mips: texture_storage_2d_array<r32float, read_write>;
@group(1) @binding(0) var<storage, read_write> occlusion_state: OcclusionState;
// The arguments of the two dispatches.
@group(1) @binding(1) var<storage, read_write> dispatches: array<u32, 6>;

// Threads of a workgroup each way.
const ACROSS: u32 = 16u;
// How many mips a dispatch makes.
const AT_ONCE: u32 = 5u;

var<workgroup> farthest: array<f32, 256>;

fn mip_size(mip: u32) -> vec2<u32> {
    let square = 4u << mip;
    return (occlusion_frame.size + square - 1u) / square;
}

fn put(mip: u32, at: vec2<u32>, value: f32) {
    let texel = occlusion_frame.mips[mip].xy + at;
    textureStore(depth_mips, texel, occlusion_frame.now, vec4<f32>(value));
}

// Writes `value` into mip `first`, and what the workgroup finds from there on into the next.
fn reduce(first: u32, id: vec2<u32>, lane: vec2<u32>, value: f32) {
    let index = lane.y * ACROSS + lane.x;
    if (all(id < mip_size(first))) {
        put(first, id, value);
    }
    farthest[index] = value;
    for (var i = 1u; i < AT_ONCE; i++) {
        workgroupBarrier();
        let mip = first + i;
        if (mip >= DEPTH_MIPS || any((lane & vec2<u32>((1u << i) - 1u)) != vec2<u32>(0u))) {
            continue;
        }
        // Each stands where its first one stood, so no thread writes what another one reads.
        let half = 1u << (i - 1u);
        let all_four = min(
            min(farthest[index], farthest[index + half]),
            min(farthest[index + half * ACROSS], farthest[index + half * ACROSS + half]),
        );
        farthest[index] = all_four;
        if (all((id >> vec2<u32>(i)) < mip_size(mip))) {
            put(mip, id >> vec2<u32>(i), all_four);
        }
    }
}

@compute @workgroup_size(16, 16)
fn cs_first(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_id) lane: vec3<u32>,
) {
    // Beside the picture there is nothing which could be far away.
    var value = 1.0;
    if (all(id.xy < mip_size(0u))) {
        let texel = 1.0 / vec2<f32>(occlusion_frame.size);
        let corner = vec2<f32>(id.xy * 4u);
        let a = textureGather(depth, depth_sampler, (corner + vec2<f32>(1.0, 1.0)) * texel);
        let b = textureGather(depth, depth_sampler, (corner + vec2<f32>(3.0, 1.0)) * texel);
        let c = textureGather(depth, depth_sampler, (corner + vec2<f32>(1.0, 3.0)) * texel);
        let d = textureGather(depth, depth_sampler, (corner + vec2<f32>(3.0, 3.0)) * texel);
        let least = min(min(a, b), min(c, d));
        value = min(min(least.x, least.y), min(least.z, least.w));
    }
    reduce(0u, id.xy, lane.xy, value);
}

@compute @workgroup_size(16, 16)
fn cs_rest(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_id) lane: vec3<u32>,
) {
    var value = 1.0;
    let below = mip_size(AT_ONCE - 1u);
    let mip = occlusion_frame.mips[AT_ONCE - 1u].xy;
    for (var i = 0u; i < 4u; i++) {
        let at = id.xy * 2u + vec2<u32>(i & 1u, i >> 1u);
        if (all(at < below)) {
            value = min(value, textureLoad(depth_mips, mip + at, occlusion_frame.now).x);
        }
    }
    reduce(AT_ONCE, id.xy, lane.xy, value);
}

// Whether the depth mips are made in this frame, and whether the next one tests against them.
// That takes time in any scene and only saves some where much is hidden. So where little was,
// both rest for a while, and then the scene is tried again. Nothing but the GPU knows: the CPU
// would have to wait for it.
@compute @workgroup_size(1)
fn cs_decide() {
    let tested = occlusion_state.there[occlusion_frame.last] != 0u;
    let pays = atomicExchange(&occlusion_state.hidden, 0u) >= OCCLUSION_PAYS;
    var there = false;
    if (tested) {
        there = pays;
        occlusion_state.rests = select(OCCLUSION_RESTS, 0u, pays);
    } else if (occlusion_state.rests > 0u) {
        occlusion_state.rests--;
    } else {
        there = true;
    }
    occlusion_state.there[occlusion_frame.now] = u32(there);
    // What was left out is tested against them in any case.
    let made = u32(tested || there);
    let first = (occlusion_frame.size + 63u) / 64u;
    let rest = (first + 31u) / 32u;
    dispatches[0] = first.x * made;
    dispatches[1] = first.y;
    dispatches[2] = 1u;
    dispatches[3] = rest.x * made;
    dispatches[4] = rest.y;
    dispatches[5] = 1u;
}
