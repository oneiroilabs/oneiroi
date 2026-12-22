// The background of the sky behind what is drawn.

struct Background {
    // From the clip space of the camera back to the world.
    inverse_view_projection: mat4x4<f32>,
    // How much brighter the sky is drawn than it is stored, exposed,
    // per channel.
    environment: vec3<f32>,
    // Which mip of the glossy cube map: a blurred sky keeps the eye on
    // what is drawn.
    lod: f32,
}

@group(0) @binding(0) var<uniform> background: Background;
@group(0) @binding(1) var glossy: texture_cube<f32>;
@group(0) @binding(2) var glossy_sampler: sampler;

@fragment
fn fs_sky(input: FullScreen) -> @location(0) vec4<f32> {
    // The way through the pixel: from the nearest point to the farthest,
    // with reversed depth.
    let near = background.inverse_view_projection * vec4<f32>(input.clip, 1.0, 1.0);
    let far = background.inverse_view_projection * vec4<f32>(input.clip, 0.5, 1.0);
    let direction = normalize(far.xyz / far.w - near.xyz / near.w);
    let sky = textureSampleLevel(glossy, glossy_sampler, direction, background.lod).rgb;
    return vec4<f32>(sky * background.environment, 1.0);
}

