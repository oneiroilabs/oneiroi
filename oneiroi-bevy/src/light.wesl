// Lights a pixel of oneiroi the way Bevy lights one of a mesh with a
// `StandardMaterial`. See `HOST_LIGHT_GROUPS` in oneiroi-core for what
// `host_eye` and `host_light` are asked for.

import bevy_pbr::render::{
    mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT,
    mesh_view_bindings::view,
    pbr_functions::{apply_pbr_lighting, calculate_view, main_pass_post_lighting_processing},
    pbr_types::{STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT, pbr_input_new},
};

// Where the camera is, w = 1, or the way back towards it, w = 0.
fn host_eye() -> vec4<f32> {
    if (view.clip_from_view[3].w == 1.0) {
        return vec4<f32>(view.world_from_view[2].xyz, 0.0);
    }
    return vec4<f32>(view.world_position, 1.0);
}

fn host_light(
    base_color: vec3<f32>,
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    occlusion: f32,
    emissive: vec3<f32>,
    lit: bool,
    position: vec3<f32>,
    normal: vec3<f32>,
    pixel: vec4<f32>,
    footprint: f32,
) -> vec4<f32> {
    var in = pbr_input_new();
    in.material.base_color = vec4<f32>(base_color, 1.0);
    in.material.metallic = metallic;
    in.material.perceptual_roughness = perceptual_roughness;
    in.material.reflectance = vec3<f32>(reflectance);
    // How much of the exposure is put on top is the alpha: none.
    in.material.emissive = vec4<f32>(emissive, 0.0);
    in.material.flags |= STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT;
    in.flags = MESH_FLAGS_SHADOW_RECEIVER_BIT;
    in.frag_coord = pixel;
    in.world_position = vec4<f32>(position, 1.0);
    in.world_normal = normal;
    in.N = normal;
    in.clearcoat_N = normal;
    in.is_orthographic = view.clip_from_view[3].w == 1.0;
    in.V = calculate_view(in.world_position, in.is_orthographic);
    in.diffuse_occlusion = vec3<f32>(occlusion);
    // Not of the screen: surfaces are not in Bevy's prepass, so the occlusion
    // there is of what is behind them.
    in.specular_occlusion = occlusion;

    var color = vec4<f32>(emissive, 1.0);
    if (lit) {
        color = apply_pbr_lighting(in);
    }
    return main_pass_post_lighting_processing(in, color);
}

// What no entry point reaches is left out when Bevy's modules are joined.
@fragment
fn keep_host_light(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let one = pixel.xyz;
    return host_light(one, 0.0, 0.5, 0.5, 1.0, one, true, one, one, pixel, 1.0) + host_eye();
}
