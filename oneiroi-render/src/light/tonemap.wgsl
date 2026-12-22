// The tonemapper which brings what was drawn, exposed light, to what the
// screen shows: Tony McMapface, Bevy's default, through its 48³ table.

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var lut: texture_3d<f32>;
@group(0) @binding(2) var lut_sampler: sampler;

const LUT_DIMS: f32 = 48.0;

fn tony_mc_mapface(stimulus: vec3<f32>) -> vec3<f32> {
    let encoded = stimulus / (stimulus + 1.0);
    let uv = encoded * ((LUT_DIMS - 1.0) / LUT_DIMS) + 0.5 / LUT_DIMS;
    return textureSampleLevel(lut, lut_sampler, saturate(uv), 0.0).rgb;
}

@fragment
fn fs_tonemap(input: FullScreen) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(hdr));
    let uv = vec2<f32>(input.clip.x, -input.clip.y) * 0.5 + 0.5;
    let texel = vec2<i32>(clamp(uv * size, vec2<f32>(0.0), size - 1.0));
    let light = max(textureLoad(hdr, texel, 0).rgb, vec3<f32>(0.0));
    return vec4<f32>(tony_mc_mapface(light), 1.0);
}
