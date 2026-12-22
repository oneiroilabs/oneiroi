// A bright colour of a hue picked by `hash`.
fn lod_hue(hash: u32) -> vec3<f32> {
    let hue = f32(hash & 0xffffu) / 65535.0;
    let rgb = clamp(abs(fract(vec3<f32>(hue) + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, vec3<f32>(0.0), vec3<f32>(1.0));
    return mix(rgb, vec3<f32>(1.0), 0.2);
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    // Both sides are lit the same, a preview should never hide a surface
    // just because it faces the wrong way.
    let diffuse = abs(dot(normalize(input.normal), normalize(args.light.xyz)));
    var color = args.color.rgb;
    if (args.debug == LodColors_Detail) {
        color = mix(vec3<f32>(0.0, 0.2, 1.0), vec3<f32>(1.0, 0.2, 0.0), input.detail);
    } else if (args.debug == LodColors_Meshlets) {
        color = lod_hue(pcg(input.group));
    } else if (args.debug == LodColors_Facing) {
        // Blue where it faces the camera, red where it faces away. A
        // surface which shows red faces the wrong way: in the other
        // colours its pieces are not drawn wherever all of them face away.
        color = select(vec3<f32>(0.9, 0.1, 0.1), vec3<f32>(0.2, 0.4, 1.0), input.detail >= 0.0);
    }
    return vec4<f32>(color * (0.2 + 0.8 * diffuse), 1.0);
}
