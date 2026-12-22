// How a lit material is lit: one sun, and the light from all around, an
// environment whose diffuse part is 9 spherical harmonics and whose glossy
// part a cube map, prefiltered for a roughness per mip. Values come in
// already exposed, ready for the tonemapper. See `LightingArgs`.

struct LightingArgs {
    // Where the camera is, w = 1, or the way back towards it for a camera
    // without perspective, w = 0.
    eye: vec4<f32>,
    // Towards the sun.
    sun_direction: vec4<f32>,
    // The illuminance of the sun times its colour, exposed.
    sun: vec4<f32>,
    // How much brighter the environment is drawn than it is stored, exposed.
    environment: f32,
    // How many mips the glossy cube map has.
    mips: f32,
    // 1 where the sun casts shadows into `lighting_shadow`, 0 where not.
    shadowed: f32,
    // The size of a texel of the shadow map, in world units.
    shadow_texel: f32,
    // From the world to the clip space of the sun's shadow map, with
    // reversed depth.
    shadow: mat4x4<f32>,
}

@group(2) @binding(0) var<uniform> lighting: LightingArgs;
// The radiance of the environment as 9 spherical harmonics, band by band.
@group(2) @binding(1) var<storage, read> lighting_sh: array<vec4<f32>, 9>;
@group(2) @binding(2) var lighting_glossy: texture_cube<f32>;
@group(2) @binding(3) var lighting_sampler: sampler;
@group(2) @binding(4) var lighting_shadow: texture_depth_2d;
@group(2) @binding(5) var lighting_shadow_sampler: sampler_comparison;

const LIGHTING_PI: f32 = 3.14159265;

// The irradiance from the environment onto a surface with `normal`: the
// radiance convolved with the cosine, Ramamoorthi and Hanrahan.
fn lighting_irradiance(normal: vec3<f32>) -> vec3<f32> {
    let n = normal;
    let a0 = LIGHTING_PI;
    let a1 = 2.0 * LIGHTING_PI / 3.0;
    let a2 = LIGHTING_PI / 4.0;
    var e = lighting_sh[0].rgb * 0.282095 * a0;
    e += lighting_sh[1].rgb * 0.488603 * n.y * a1;
    e += lighting_sh[2].rgb * 0.488603 * n.z * a1;
    e += lighting_sh[3].rgb * 0.488603 * n.x * a1;
    e += lighting_sh[4].rgb * 1.092548 * n.x * n.y * a2;
    e += lighting_sh[5].rgb * 1.092548 * n.y * n.z * a2;
    e += lighting_sh[6].rgb * 0.315392 * (3.0 * n.z * n.z - 1.0) * a2;
    e += lighting_sh[7].rgb * 1.092548 * n.x * n.z * a2;
    e += lighting_sh[8].rgb * 0.546274 * (n.x * n.x - n.y * n.y) * a2;
    return max(e, vec3<f32>(0.0));
}

// How much of the sun reaches `position`, from 0 in shadow to 1: 3×3
// filtered taps of the shadow map, from a point moved off the surface
// along `normal` so that it never shadows itself. By a texel or two of
// the shadow map, more where the sun is low, and by two pixels of the
// screen: what is drawn coarser on screen than in the shadow map lies
// inside what the shadow map holds, by about a pixel at
// most.
// `pixel` is the footprint of a pixel there, see `host_light`.
fn lighting_sunlit(position: vec3<f32>, normal: vec3<f32>, n_dot_l: f32, pixel: f32) -> f32 {
    if (lighting.shadowed == 0.0) {
        return 1.0;
    }
    let texels = lighting.shadow_texel * (1.0 + 2.0 * (1.0 - n_dot_l));
    let offset = normal * (texels + 2.0 * pixel);
    let clip = lighting.shadow * vec4<f32>(position + offset, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x, -ndc.y) * 0.5 + 0.5;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z <= 0.0) {
        return 1.0;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(lighting_shadow));
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let at = uv + vec2<f32>(f32(x), f32(y)) * texel;
            lit += textureSampleCompareLevel(lighting_shadow, lighting_shadow_sampler, at, ndc.z);
        }
    }
    return lit / 9.0;
}

fn lighting_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a2 = roughness * roughness;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (LIGHTING_PI * d * d);
}

// The visibility term of height correlated Smith GGX, Heitz.
fn lighting_visibility(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    let a2 = roughness * roughness;
    let v = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let l = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / max(v + l, 1e-6);
}

fn lighting_fresnel(f0: vec3<f32>, v_dot_h: f32) -> vec3<f32> {
    let f = pow(1.0 - v_dot_h, 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * f;
}

// The split sum of the glossy environment without its lookup table,
// Karis' fit for mobile.
fn lighting_environment_brdf(f0: vec3<f32>, perceptual_roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = perceptual_roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// What a material gives for a pixel, without its emissive colour.
struct LightingSurface {
    base_color: vec3<f32>,
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    occlusion: f32,
}

// The colour of a lit pixel at `position` with `surface`, before the
// tonemapper. `normal` is on the side the camera sees and `footprint` how far
// apart pixels are there, see `host_light`.
fn lighting_shade(surface: LightingSurface, position: vec3<f32>, normal: vec3<f32>, footprint: f32) -> vec3<f32> {
    let view = normalize(lighting.eye.xyz - position * lighting.eye.w);
    let n = normalize(normal);
    let n_dot_v = max(dot(n, view), 1e-4);
    let perceptual = clamp(surface.perceptual_roughness, 0.089, 1.0);
    let roughness = perceptual * perceptual;
    let metallic = saturate(surface.metallic);
    let reflectance = saturate(surface.reflectance);
    let f0 = 0.16 * reflectance * reflectance * (1.0 - metallic) + surface.base_color * metallic;
    let diffuse_color = surface.base_color * (1.0 - metallic);

    // The sun.
    let l = normalize(lighting.sun_direction.xyz);
    let h = normalize(l + view);
    let n_dot_l = saturate(dot(n, l));
    let specular = lighting_ggx(saturate(dot(n, h)), roughness)
        * lighting_visibility(n_dot_v, n_dot_l, roughness)
        * lighting_fresnel(f0, saturate(dot(view, h)));
    var sun = vec3<f32>(0.0);
    if (n_dot_l > 0.0) {
        let sunlit = lighting_sunlit(position, n, n_dot_l, footprint);
        sun = (diffuse_color / LIGHTING_PI + specular) * lighting.sun.rgb * n_dot_l * sunlit;
    }

    // The environment.
    let diffuse = diffuse_color * lighting_irradiance(n) / LIGHTING_PI;
    let lod = perceptual * (lighting.mips - 1.0);
    let glossy = textureSampleLevel(lighting_glossy, lighting_sampler, reflect(-view, n), lod).rgb;
    let around = (diffuse + glossy * lighting_environment_brdf(f0, perceptual, n_dot_v))
        * lighting.environment * surface.occlusion;
    return sun + around;
}

// What draw shaders ask a light for, see `HOST_LIGHT_GROUPS`.
fn host_eye() -> vec4<f32> {
    return lighting.eye;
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
    if (!lit) {
        return vec4<f32>(emissive, 1.0);
    }
    let surface = LightingSurface(base_color, metallic, perceptual_roughness, reflectance, occlusion);
    return vec4<f32>(lighting_shade(surface, position, normal, footprint) + emissive, 1.0);
}
