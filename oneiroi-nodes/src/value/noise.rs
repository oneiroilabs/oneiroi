//! Noise: a smooth random number for every point, the same for the same
//! point wherever it is worked out, by a kernel, the CPU or a material.
//!
//! It is value noise on an integer lattice: every corner of a cell gets a
//! number from a hash of its coordinates, and a point blends the corners
//! of its cell. Several octaves, each twice as fine as the one before, add
//! detail. A material leaves out the octaves finer than a pixel, which
//! only shimmer: the size of a pixel is its footprint.

use glam::{IVec3, Vec3};
use oneiroi_core::{
    material::{Fineness, Known, Shaded},
    node::{Caps, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, Outputs, PortDecl},
};

use super::{NUMBER, VECTOR, per_pixel, words};

/// The most octaves, however much detail is asked for.
const MAX_OCTAVES: u32 = 16;

/// Noise of `point` and everything it uses. The Rust functions of this
/// module do the same steps in the same order.
macro_rules! noise_wgsl {
    () => {
        "
fn noise_hash(x: u32) -> u32 {
    var h = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

fn noise_corner(corner: vec3<i32>) -> f32 {
    let h = noise_hash(
        bitcast<u32>(corner.x) ^ noise_hash(bitcast<u32>(corner.y) ^ noise_hash(bitcast<u32>(corner.z)))
    );
    return f32(h >> 8u) * (2.0 / 16777216.0) - 1.0;
}

fn noise_blend(a: f32, b: f32, t: f32) -> f32 {
    return a * (1.0 - t) + b * t;
}

fn noise_value(point: vec3<f32>) -> f32 {
    let cell = floor(point);
    let f = point - cell;
    let c = vec3<i32>(cell);
    let s = f * f * (3.0 - 2.0 * f);
    let x00 = noise_blend(noise_corner(c), noise_corner(c + vec3<i32>(1, 0, 0)), s.x);
    let x10 = noise_blend(noise_corner(c + vec3<i32>(0, 1, 0)), noise_corner(c + vec3<i32>(1, 1, 0)), s.x);
    let x01 = noise_blend(noise_corner(c + vec3<i32>(0, 0, 1)), noise_corner(c + vec3<i32>(1, 0, 1)), s.x);
    let x11 = noise_blend(noise_corner(c + vec3<i32>(0, 1, 1)), noise_corner(c + vec3<i32>(1, 1, 1)), s.x);
    return noise_blend(noise_blend(x00, x10, s.y), noise_blend(x01, x11, s.y), s.z);
}

// Between 0 and 1. `footprint` is how far apart pixels are, in units of
// `point`, or 0 for no pixels at all.
fn noise_octaves(point: vec3<f32>, detail: f32, roughness: f32, footprint: f32) -> f32 {
    let octaves = clamp(detail, 0.0, 15.0);
    var sum = 0.0;
    var total = 0.0;
    var amplitude = 1.0;
    var frequency = 1.0;
    for (var octave = 0u; octave < 16u; octave = octave + 1u) {
        let wanted = clamp(octaves + 1.0 - f32(octave), 0.0, 1.0);
        if (wanted <= 0.0) {
            break;
        }
        let seen = clamp(2.0 - 4.0 * frequency * footprint, 0.0, 1.0);
        total = total + amplitude * wanted;
        if (seen > 0.0) {
            let shifted = point * frequency + f32(octave) * vec3<f32>(17.31, 23.17, 31.73);
            sum = sum + amplitude * wanted * seen * noise_value(shifted);
        }
        amplitude = amplitude * roughness;
        frequency = frequency * 2.0;
    }
    return 0.5 + 0.5 * sum / max(total, 1e-6);
}
"
    };
}

/// See [`noise_wgsl`]: the library both versions of [`NOISE`] call.
pub(super) const NOISE_WGSL: &str = noise_wgsl!();

/// The version per pixel: the footprint is how far the point moves from
/// one pixel to the next.
pub(super) const NOISE_PIXELS_WGSL: &str = "
fn noise_pixels(vectors: vec3<f32>, scale: f32, detail: f32, roughness: f32) -> f32 {
    let point = vectors * scale;
    return noise_octaves(point, detail, roughness, length(fwidth(point)));
}
";

generic_node! {
    /// A smooth random number between `0` and `1` for every point: the same for
    /// the same point, and close for points close together.
    ///
    /// Of a list of points, like the points of Distribute Points, it gives a
    /// number for each, to scale or turn copies by. Of the position of a
    /// surface it gives a number for every pixel, which a material can blend
    /// colors with: details finer than a pixel are left out, so it does not
    /// shimmer far away.
    pub static NOISE = "value.noise" {
        label: "Noise",
        category: "Value",
        inputs {
            /// The points.
            port GenericPort::implementing("vectors", VECTOR).required();
            /// How many bumps there are per unit: larger is finer.
            port GenericPort::implementing("scale", NUMBER).with_default(&[1.0f32]).one();
            /// How many finer octaves are added on top, up to `15`. A fraction
            /// adds the last one partly.
            port GenericPort::implementing("detail", NUMBER).with_default(&[2.0f32]).one();
            /// How strong each octave is against the one before: `0` adds
            /// nothing, `1` as much.
            port GenericPort::implementing("roughness", NUMBER).with_default(&[0.5f32]).one();
        }
        outputs {
            /// The numbers, one for every point.
            port GenericPort::implementing("values", NUMBER);
        }
    }
}

/// [`NOISE`] of lists of points.
pub static NOISE_VALUES: NodeDef = NodeDef {
    id: "value.noise<vec3>",
    version: 1,
    inputs: &[
        PortDecl::new::<Vec3>("vectors").required(),
        PortDecl::new::<f32>("scale").with_default(&[1.0f32]).one(),
        PortDecl::new::<f32>("detail").with_default(&[2.0f32]).one(),
        PortDecl::new::<f32>("roughness")
            .with_default(&[0.5f32])
            .one(),
    ],
    outputs: &[PortDecl::new::<f32>("values").follows(&[0])],
    cpu: noise_kernel,
    gpu: &[GpuKernel {
        wgsl: concat!(
            noise_wgsl!(),
            "
fn noise(index: u32) -> f32 {
    return noise_octaves(in_vectors(index) * in_scale(0u), in_detail(0u), in_roughness(0u), 0.0);
}
"
        ),
        outputs: &[GpuOutput {
            entry: "noise",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: Caps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || {
                vec![
                    words(&example_points()),
                    words(&[1.7f32]),
                    words(&[3.5f32]),
                    words(&[0.6f32]),
                ]
            },
            || {
                vec![
                    words(&example_points()),
                    words(&[0.25f32]),
                    words(&[0.0f32]),
                    words(&[0.5f32]),
                ]
            },
        ],
        stages: &[],
    }],
};

/// [`NOISE`] of a point per pixel.
pub static NOISE_PIXELS: NodeDef = NodeDef {
    id: "value.noise<shaded<vec3>>",
    version: 1,
    inputs: &[
        PortDecl::of("vectors", Shaded::VEC3_INFO),
        PortDecl::of("scale", Shaded::F32_INFO).one(),
        PortDecl::of("detail", Shaded::F32_INFO).one(),
        PortDecl::of("roughness", Shaded::F32_INFO).one(),
    ],
    outputs: &[PortDecl::of("values", Shaded::F32_INFO)],
    cpu: per_pixel,
    gpu: &[],
};

/// Points in and around a few cells, negative ones and lattice points
/// included, and far ones.
fn example_points() -> Vec<Vec3> {
    let mut points: Vec<Vec3> = (0..64)
        .map(|i| {
            let i = i as f32;
            Vec3::new(i * 0.37 - 9.0, (i * 1.3).sin() * 5.0, i * -0.21 + 2.0)
        })
        .collect();
    points.extend([
        Vec3::ZERO,
        Vec3::new(1.0, 2.0, -3.0),
        Vec3::new(1000.25, -2000.5, 30.75),
    ]);
    points
}

fn hash(x: u32) -> u32 {
    let mut h = x.wrapping_mul(747796405).wrapping_add(2891336453);
    h = ((h >> ((h >> 28) + 4)) ^ h).wrapping_mul(277803737);
    (h >> 22) ^ h
}

fn corner(corner: IVec3) -> f32 {
    let h = hash(corner.x as u32 ^ hash(corner.y as u32 ^ hash(corner.z as u32)));
    (h >> 8) as f32 * (2.0 / 16777216.0) - 1.0
}

fn blend(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

fn value(point: Vec3) -> f32 {
    let cell = point.floor();
    let f = point - cell;
    let c = cell.as_ivec3();
    let s = f * f * (3.0 - 2.0 * f);
    let at = |x, y, z| corner(c + IVec3::new(x, y, z));
    let x00 = blend(at(0, 0, 0), at(1, 0, 0), s.x);
    let x10 = blend(at(0, 1, 0), at(1, 1, 0), s.x);
    let x01 = blend(at(0, 0, 1), at(1, 0, 1), s.x);
    let x11 = blend(at(0, 1, 1), at(1, 1, 1), s.x);
    blend(blend(x00, x10, s.y), blend(x01, x11, s.y), s.z)
}

/// Noise of `point`, between `0` and `1`, as every version works it out.
/// `footprint` is how far apart the pixels it is seen at are, in units of
/// `point`: octaves finer than that fade out. `0` keeps them all.
pub fn noise(point: Vec3, detail: f32, roughness: f32, footprint: f32) -> f32 {
    let octaves = detail.clamp(0.0, 15.0);
    let (mut sum, mut total, mut amplitude, mut frequency) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
    for octave in 0..MAX_OCTAVES {
        let wanted = (octaves + 1.0 - octave as f32).clamp(0.0, 1.0);
        if wanted <= 0.0 {
            break;
        }
        let seen = (2.0 - 4.0 * frequency * footprint).clamp(0.0, 1.0);
        total += amplitude * wanted;
        if seen > 0.0 {
            let shifted = point * frequency + octave as f32 * Vec3::new(17.31, 23.17, 31.73);
            sum += amplitude * wanted * seen * value(shifted);
        }
        amplitude *= roughness;
        frequency *= 2.0;
    }
    0.5 + 0.5 * sum / total.max(1e-6)
}

/// How fine the version per pixel is: its finest octave is `2^detail`
/// cells per unit of the point, and a bake keeps an octave whole only
/// where a texel is at most a quarter of its cells wide (see `seen` in
/// [`noise`]), measured the way `fwidth` measures it, which is up to `√2`
/// times wider than the point moves.
pub(super) fn noise_fineness(args: &[Fineness]) -> Fineness {
    let [vectors, scale, detail, _roughness] = args else {
        return Fineness::UNKNOWN;
    };
    if vectors.rate == 0.0 {
        return Fineness::single(Known::No);
    }
    let (Some(scale), Some(detail)) = (scale.value(), detail.value()) else {
        return Fineness::UNKNOWN;
    };
    let finest = detail.x.clamp(0.0, 15.0).ceil();
    let cells = vectors.rate * scale.x.abs() * finest.exp2();
    Fineness {
        // A cell blends its corners smoothly: it changes by at most
        // about one and a half per cell.
        rate: 1.5 * cells,
        texels: vectors.texels.max(4.0 * std::f32::consts::SQRT_2 * cells),
        known: Known::No,
    }
}

fn noise_kernel(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<Vec3>(0);
    let (scale, detail, roughness) = (
        inputs.value::<f32>(1),
        inputs.value::<f32>(2),
        inputs.value::<f32>(3),
    );
    let values: Vec<f32> = points
        .iter()
        .map(|point| noise(*point * scale, detail, roughness, 0.0))
        .collect();
    outputs.set(0, &values);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_smooth_and_between_zero_and_one() {
        let points = example_points();
        let values: Vec<f32> = points.iter().map(|p| noise(*p, 4.0, 0.5, 0.0)).collect();
        assert!(values.iter().all(|v| (0.0..=1.0).contains(v)), "{values:?}");
        // It is not one number: the points are spread over many cells.
        let (low, high) = values
            .iter()
            .fold((1.0f32, 0.0f32), |(l, h), v| (l.min(*v), h.max(*v)));
        assert!(high - low > 0.3, "{low}..{high}");
        // Close points have close numbers: no jumps at the cell borders.
        for point in [Vec3::new(1.0, 2.0, 3.0), Vec3::new(-4.0, 0.0, 7.0)] {
            for offset in [Vec3::X, Vec3::Y, Vec3::Z] {
                let near = noise(point + offset * 1e-3, 0.0, 0.5, 0.0);
                let far = noise(point - offset * 1e-3, 0.0, 0.5, 0.0);
                assert!((near - far).abs() < 1e-2, "{point} {offset}");
            }
        }
    }

    #[test]
    fn octaves_finer_than_a_pixel_are_left_out() {
        let point = Vec3::new(0.3, 1.7, -2.2);
        // Without any footprint every octave counts, and with a footprint
        // which no octave is finer than, it is the same.
        assert_eq!(noise(point, 6.0, 0.5, 0.0), noise(point, 6.0, 0.5, 1e-9));
        // Pixels a whole unit apart see only the first octave, which fades
        // out too: what is left is the mean.
        assert_eq!(noise(point, 6.0, 0.5, 1.0), 0.5);
        // Pixels a 32nd apart see the first four octaves fully, as each
        // fades out between a quarter and half a cycle per pixel.
        let coarse = noise(point, 3.0, 0.5, 0.0);
        let seen = noise(point, 6.0, 0.5, 1.0 / 32.0);
        let all = noise(point, 6.0, 0.5, 0.0);
        let total_coarse = 1.0 + 0.5 + 0.25 + 0.125;
        let total_all = total_coarse + 0.0625 + 0.03125 + 0.015625;
        // The same sum, only divided by the amplitude of all octaves.
        let expected = 0.5 + (coarse - 0.5) * total_coarse / total_all;
        assert!((seen - expected).abs() < 1e-6, "{seen} {expected}");
        assert_ne!(seen, all);
    }

    /// A bake of noise of the surface UV is just large enough to keep
    /// every octave it is asked for whole: drawn into an image of the
    /// size its fineness picks, each texel is what the noise is without
    /// any footprint, and in one half as wide the finest octave fades.
    /// The footprint is what `fwidth` gives where the UV runs over the
    /// image once.
    #[test]
    fn a_bake_of_noise_keeps_every_octave_and_no_more() {
        let number = |x: f32| Fineness::single(Known::Value(Vec3::new(x, 0.0, 0.0)));
        for (scale, detail) in [(5.0, 2.0), (3.0, 0.5), (40.0, 3.0), (12.0, 0.0)] {
            let fine = noise_fineness(&[
                Fineness::SURFACE_UV,
                number(scale),
                number(detail),
                number(0.5),
            ]);
            let size = fine.size();
            let bake = |size: u32| {
                let footprint = std::f32::consts::SQRT_2 * scale / size as f32;
                (0..64).map(move |at| {
                    let uv = Vec3::new(at as f32 / 64.0 + 0.003, (at * 7 % 64) as f32 / 64.0, 0.0);
                    let point = uv * scale;
                    (
                        noise(point, detail, 0.5, footprint),
                        noise(point, detail, 0.5, 0.0),
                    )
                })
            };
            assert!(
                bake(size).all(|(baked, live)| baked == live),
                "{scale} {detail}: {size}"
            );
            assert!(
                bake(size / 2).any(|(baked, live)| baked != live),
                "{scale} {detail}: {size} is larger than it needs"
            );
        }
        // Where its scale is worked out on the GPU, it cannot tell.
        let unknown = noise_fineness(&[
            Fineness::SURFACE_UV,
            Fineness::single(Known::No),
            number(2.0),
            number(0.5),
        ]);
        assert_eq!(unknown.size(), oneiroi_core::material::BAKE_SIZE);
        // Noise of a single point is a single value.
        let single = noise_fineness(&[
            Fineness::single(Known::No),
            number(5.0),
            number(2.0),
            number(0.5),
        ]);
        assert_eq!((single.rate, single.texels), (0.0, 0.0));
    }

    #[test]
    fn more_detail_adds_octaves_and_a_fraction_adds_one_partly() {
        let point = Vec3::new(5.5, -1.25, 0.75);
        let (one, two, between) = (
            noise(point, 1.0, 0.5, 0.0),
            noise(point, 2.0, 0.5, 0.0),
            noise(point, 1.5, 0.5, 0.0),
        );
        assert_ne!(one, two);
        assert!(
            between > one.min(two) && between < one.max(two),
            "{one} {between} {two}"
        );
        // No roughness: the octaves after the first add nothing.
        assert_eq!(noise(point, 0.0, 0.0, 0.0), noise(point, 8.0, 0.0, 0.0));
    }
}
