// Prefilters an environment for lighting: its glossy cube map, one mip per
// dispatch, and its 9 spherical harmonics. Prepended by
// `fn radiance(dir, lod)`, the light which comes from the direction `dir`,
// unexposed, blurred over `lod` mips of its source if it has any.

struct Prefilter {
    // The size of the mip in texels.
    size: u32,
    // How many samples each texel takes.
    samples: u32,
    // The perceptual roughness the mip is for.
    perceptual_roughness: f32,
    // The solid angle of a texel of the largest mip of the source, 0 for
    // a source without texels.
    texel_solid_angle: f32,
}

@group(0) @binding(0) var<uniform> prefilter: Prefilter;
@group(0) @binding(1) var glossy: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(2) var<storage, read_write> sh: array<vec4<f32>, 9>;
// The source, if it is an image: see `radiance`.
@group(0) @binding(3) var source: texture_2d<f32>;
@group(0) @binding(4) var source_sampler: sampler;

const PI: f32 = 3.14159265;

// The mip of the source whose texels cover `solid_angle` each: a sample
// which stands for that much of the sphere reads the source blurred that
// much, or it would miss what lies between the samples (Křivánek and
// Colbert's filtered importance sampling).
fn footprint_lod(solid_angle: f32) -> f32 {
    if (prefilter.texel_solid_angle <= 0.0) {
        return 0.0;
    }
    return max(0.5 * log2(solid_angle / prefilter.texel_solid_angle), 0.0);
}

// The direction through texel `texel` of face `face`, in the order and
// orientation of a cube map: +x, -x, +y, -y, +z, -z.
fn cube_direction(face: u32, texel: vec2<u32>, size: u32) -> vec3<f32> {
    let uv = (vec2<f32>(texel) + 0.5) / f32(size) * 2.0 - 1.0;
    var dir: vec3<f32>;
    switch face {
        case 0u: { dir = vec3<f32>(1.0, -uv.y, -uv.x); }
        case 1u: { dir = vec3<f32>(-1.0, -uv.y, uv.x); }
        case 2u: { dir = vec3<f32>(uv.x, 1.0, uv.y); }
        case 3u: { dir = vec3<f32>(uv.x, -1.0, -uv.y); }
        case 4u: { dir = vec3<f32>(uv.x, -uv.y, 1.0); }
        default: { dir = vec3<f32>(-uv.x, -uv.y, -1.0); }
    }
    return normalize(dir);
}

fn hammersley(i: u32, count: u32) -> vec2<f32> {
    return vec2<f32>(f32(i) / f32(count), f32(reverseBits(i)) * 2.3283064e-10);
}

// The GGX half vector of sample `xi` around `n`.
fn ggx_half(xi: vec2<f32>, n: vec3<f32>, roughness: f32) -> vec3<f32> {
    let a = roughness * roughness;
    let phi = 2.0 * PI * xi.x;
    let cos_theta = sqrt((1.0 - xi.y) / (1.0 + (a * a - 1.0) * xi.y));
    let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
    let h = vec3<f32>(cos(phi) * sin_theta, sin(phi) * sin_theta, cos_theta);
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.z) < 0.999);
    let x = normalize(cross(up, n));
    let y = cross(n, x);
    return normalize(x * h.x + y * h.y + n * h.z);
}

// One texel of a mip of the glossy cube map: the radiance around its
// direction weighted by GGX, with the view straight along it (Karis).
@compute @workgroup_size(8, 8, 1)
fn cs_glossy(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = prefilter.size;
    if (id.x >= size || id.y >= size) {
        return;
    }
    let n = cube_direction(id.z, id.xy, size);
    var color = vec3<f32>(0.0);
    // What a texel of this mip covers of the sphere.
    let texel = 4.0 * PI / (6.0 * f32(size * size));
    if (prefilter.perceptual_roughness <= 0.0) {
        color = radiance(n, footprint_lod(texel));
    } else {
        let roughness = prefilter.perceptual_roughness * prefilter.perceptual_roughness;
        let a2 = roughness * roughness;
        var weight = 0.0;
        for (var i = 0u; i < prefilter.samples; i++) {
            let h = ggx_half(hammersley(i, prefilter.samples), n, roughness);
            let n_dot_h = dot(n, h);
            let l = 2.0 * n_dot_h * h - n;
            let n_dot_l = dot(n, l);
            if (n_dot_l > 0.0) {
                // With the view along the normal, the pdf of `l` is D / 4.
                let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
                let pdf = a2 / (PI * d * d) / 4.0;
                let covered = max(1.0 / (f32(prefilter.samples) * pdf), texel);
                color += radiance(l, footprint_lod(covered)) * n_dot_l;
                weight += n_dot_l;
            }
        }
        color /= max(weight, 1e-6);
    }
    textureStore(glossy, id.xy, id.z, vec4<f32>(color, 1.0));
}

const SH_THREADS: u32 = 64u;
var<workgroup> partial: array<array<vec3<f32>, 9>, SH_THREADS>;

// The basis of the 9 spherical harmonics in `dir`, in the order the
// lighting reads them.
fn sh_basis(d: vec3<f32>) -> array<f32, 9> {
    return array<f32, 9>(
        0.282095,
        0.488603 * d.y,
        0.488603 * d.z,
        0.488603 * d.x,
        1.092548 * d.x * d.y,
        1.092548 * d.y * d.z,
        0.315392 * (3.0 * d.z * d.z - 1.0),
        1.092548 * d.x * d.z,
        0.546274 * (d.x * d.x - d.y * d.y),
    );
}

// The radiance projected onto the 9 spherical harmonics, over
// `prefilter.samples` directions evenly spread on the sphere.
@compute @workgroup_size(64, 1, 1)
fn cs_sh(@builtin(local_invocation_index) thread: u32) {
    var sum: array<vec3<f32>, 9>;
    let count = prefilter.samples;
    for (var i = thread; i < count; i += SH_THREADS) {
        // A Fibonacci sphere.
        let z = 1.0 - (2.0 * f32(i) + 1.0) / f32(count);
        let r = sqrt(max(0.0, 1.0 - z * z));
        let phi = f32(i) * 2.39996323;
        let d = vec3<f32>(r * cos(phi), r * sin(phi), z);
        let basis = sh_basis(d);
        let light = radiance(d, footprint_lod(4.0 * PI / f32(count)));
        for (var k = 0u; k < 9u; k++) {
            sum[k] += light * basis[k];
        }
    }
    partial[thread] = sum;
    workgroupBarrier();
    if (thread == 0u) {
        let weight = 4.0 * PI / f32(count);
        for (var k = 0u; k < 9u; k++) {
            var total = vec3<f32>(0.0);
            for (var t = 0u; t < SH_THREADS; t++) {
                total += partial[t][k];
            }
            sh[k] = vec4<f32>(total * weight, 0.0);
        }
    }
}
