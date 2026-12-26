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
    cost::{self, PixelWork},
    material::{Fineness, Known, Shaded},
    node::{DeviceCaps, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, Outputs, PortDecl},
    types::DataType,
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

// The corner `corner` of a lattice which repeats every `wrap` cells, or
// never where `wrap` is 0.
fn noise_wrapped(corner: vec3<i32>, wrap: i32) -> f32 {
    if (wrap <= 0) {
        return noise_corner(corner);
    }
    return noise_corner(((corner % wrap) + wrap) % wrap);
}

fn noise_value(point: vec3<f32>, wrap: i32) -> f32 {
    let cell = floor(point);
    let f = point - cell;
    let c = vec3<i32>(cell);
    let s = f * f * (3.0 - 2.0 * f);
    let x00 = noise_blend(noise_wrapped(c, wrap), noise_wrapped(c + vec3<i32>(1, 0, 0), wrap), s.x);
    let x10 = noise_blend(noise_wrapped(c + vec3<i32>(0, 1, 0), wrap), noise_wrapped(c + vec3<i32>(1, 1, 0), wrap), s.x);
    let x01 = noise_blend(noise_wrapped(c + vec3<i32>(0, 0, 1), wrap), noise_wrapped(c + vec3<i32>(1, 0, 1), wrap), s.x);
    let x11 = noise_blend(noise_wrapped(c + vec3<i32>(0, 1, 1), wrap), noise_wrapped(c + vec3<i32>(1, 1, 1), wrap), s.x);
    return noise_blend(noise_blend(x00, x10, s.y), noise_blend(x01, x11, s.y), s.z);
}

// Between 0 and 1. `footprint` is how far apart pixels are, in units of
// `point`, or 0 for no pixels at all. It repeats every `tile` units of
// `point` along each axis, the whole part of it, or never below 1.
fn noise_octaves(point: vec3<f32>, detail: f32, roughness: f32, footprint: f32, tile: f32) -> f32 {
    let cells = i32(clamp(floor(tile), 0.0, 65536.0));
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
            sum = sum + amplitude * wanted * seen * noise_value(shifted, cells << octave);
        }
        amplitude = amplitude * roughness;
        frequency = frequency * 2.0;
    }
    return 0.5 + 0.5 * sum / max(total, 1e-6);
}
"
    };
}

/// See [`noise_wgsl`]: the library both variants of [`NOISE`] call.
pub(super) const NOISE_WGSL: &str = noise_wgsl!();

/// The variant per pixel: the footprint is how far the point moves from
/// one pixel to the next.
pub(super) const NOISE_PIXELS_WGSL: &str = "
fn noise_pixels(vectors: vec3<f32>, scale: f32, detail: f32, roughness: f32, tile: f32) -> f32 {
    let point = vectors * scale;
    return noise_octaves(point, detail, roughness, length(fwidth(point)), tile);
}
";

generic_node! {
    /// A smooth random number between `0` and `1` for every point: the same for
    /// the same point, and close for points close together.
    ///
    /// Of a list of points, like the points of Distribute Points, it gives a
    /// number for each, to scale or turn references by. Of the position of a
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
            port GenericPort::implementing("scale", NUMBER).with_default(&[1.0f32]).one() => Factor;
            /// How many finer octaves are added on top, up to `15`. A fraction
            /// adds the last one partly.
            port GenericPort::implementing("detail", NUMBER).with_default(&[2.0f32]).one() => Factor;
            /// How strong each octave is against the one before: `0` adds
            /// nothing, `1` as much.
            port GenericPort::implementing("roughness", NUMBER).with_default(&[0.5f32]).one() => Fraction;
            /// After how many bumps it repeats, along every axis: `0` never.
            /// Noise which repeats can be baked into an image of one repeat
            /// where a material reads it at its UV in meters.
            port GenericPort::implementing("tile", NUMBER).with_default(&[0.0f32]).one() => Factor;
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
    version: 2,
    inputs: &NOISE.inputs_of::<5>(&[Vec3::INFO, f32::INFO, f32::INFO, f32::INFO, f32::INFO]),
    outputs: &[PortDecl::new::<f32>("values").follows(&[0])],
    cpu: noise_kernel,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: concat!(
            noise_wgsl!(),
            "
fn noise(index: u32) -> f32 {
    return noise_octaves(in_vectors(index) * in_scale(0u), in_detail(0u), in_roughness(0u), 0.0, in_tile(0u));
}
"
        ),
        outputs: &[GpuOutput {
            entry: "noise",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || {
                vec![
                    words(&example_points()),
                    words(&[1.7f32]),
                    words(&[3.5f32]),
                    words(&[0.6f32]),
                    words(&[0.0f32]),
                ]
            },
            || {
                vec![
                    words(&example_points()),
                    words(&[0.25f32]),
                    words(&[0.0f32]),
                    words(&[0.5f32]),
                    words(&[0.0f32]),
                ]
            },
            || {
                vec![
                    words(&example_points()),
                    words(&[2.5f32]),
                    words(&[4.0f32]),
                    words(&[0.5f32]),
                    words(&[3.0f32]),
                ]
            },
        ],
        work: cost::evaluate,
        stages: &[],
    }],
};

/// [`NOISE`] of a point per pixel.
pub static NOISE_PIXELS: NodeDef = NodeDef {
    id: "value.noise<shaded<vec3>>",
    version: 2,
    inputs: &NOISE.inputs_of::<5>(&[
        Shaded::VEC3_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
    ]),
    outputs: &[PortDecl::of("values", Shaded::F32_INFO)],
    cpu: per_pixel,
    bounds: None,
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

fn value(point: Vec3, wrap: i32) -> f32 {
    let cell = point.floor();
    let f = point - cell;
    let c = cell.as_ivec3();
    let s = f * f * (3.0 - 2.0 * f);
    let at = |x, y, z| {
        let at = c + IVec3::new(x, y, z);
        corner(if wrap > 0 {
            at.rem_euclid(IVec3::splat(wrap))
        } else {
            at
        })
    };
    let x00 = blend(at(0, 0, 0), at(1, 0, 0), s.x);
    let x10 = blend(at(0, 1, 0), at(1, 1, 0), s.x);
    let x01 = blend(at(0, 0, 1), at(1, 0, 1), s.x);
    let x11 = blend(at(0, 1, 1), at(1, 1, 1), s.x);
    blend(blend(x00, x10, s.y), blend(x01, x11, s.y), s.z)
}

/// Noise of `point`, between `0` and `1`, as every variant works it out.
/// `footprint` is how far apart the pixels it is seen at are, in units of
/// `point`: octaves finer than that fade out. `0` keeps them all.
pub fn noise(point: Vec3, detail: f32, roughness: f32, footprint: f32) -> f32 {
    tiled_noise(point, detail, roughness, footprint, 0.0)
}

/// [`noise`] which repeats every `tile` units of `point` along each axis,
/// the whole part of it, or never below `1`.
pub fn tiled_noise(point: Vec3, detail: f32, roughness: f32, footprint: f32, tile: f32) -> f32 {
    let cells = tile.floor().clamp(0.0, 65536.0) as i32;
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
            sum += amplitude * wanted * seen * value(shifted, cells << octave);
        }
        amplitude *= roughness;
        frequency *= 2.0;
    }
    0.5 + 0.5 * sum / total.max(1e-6)
}

/// How fine the variant per pixel is: its finest octave is `2^detail`
/// cells per unit of the point, and a bake keeps an octave whole only
/// where a texel is at most a quarter of its cells wide (see `seen` in
/// [`noise`]), measured the way `fwidth` measures it, which is up to `√2`
/// times wider than the point moves. It repeats where its point does, or
/// where it tiles and its point is whole steps of the coordinate: then a
/// tile is a whole number of steps of its scaled point.
pub(super) fn noise_fineness(args: &[Fineness]) -> Fineness {
    let [vectors, scale, detail, _roughness, tile] = args else {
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
    let tile = tile.value().map_or(0.0, |tile| tile.x.floor());
    let step = vectors.step * scale.x.abs();
    let period = if vectors.period.is_finite() {
        vectors.period
    } else if tile >= 1.0 && step > 0.0 && step.is_finite() {
        tile / step
    } else {
        f32::INFINITY
    };
    Fineness {
        // A cell blends its corners smoothly: it changes by at most
        // about one and a half per cell.
        rate: 1.5 * cells,
        texels: vectors.texels.max(4.0 * std::f32::consts::SQRT_2 * cells),
        known: Known::No,
        period,
        step: f32::INFINITY,
    }
}

/// What an octave takes for each pixel, measured (`benchmarks/baking.md`):
/// eight corners hashed and blended.
/// Multiplying whole numbers, which the hash does, takes four times as long
/// as other arithmetic.
const OCTAVE_COST: u32 = 325;
/// What an octave of noise which tiles takes more: every corner is divided
/// by the tile, and there is no instruction to divide whole numbers.
const TILE_COST: u32 = 650;

/// What the variant per pixel takes, by its octaves. Those finer than a pixel
/// are left out where it is drawn, which nothing knows before.
pub(super) fn noise_cost(args: &[Fineness]) -> PixelWork {
    let number = |at: usize| args.get(at).and_then(Fineness::value).map(|v| v.x);
    // What the node starts with where the graph works it out.
    let detail = number(2).unwrap_or(2.0).clamp(0.0, 15.0);
    let tiles = number(4).is_none_or(|tile| tile >= 1.0);
    let octave = OCTAVE_COST + if tiles { TILE_COST } else { 0 };
    PixelWork::instructions((detail.ceil() as u32 + 1) * octave)
}

fn noise_kernel(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<Vec3>(0);
    let (scale, detail, roughness, tile) = (
        inputs.value::<f32>(1),
        inputs.value::<f32>(2),
        inputs.value::<f32>(3),
        inputs.value::<f32>(4),
    );
    let values: Vec<f32> = points
        .iter()
        .map(|point| tiled_noise(*point * scale, detail, roughness, 0.0, tile))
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
                Fineness::COORDINATE,
                number(scale),
                number(detail),
                number(0.5),
                number(0.0),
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
            Fineness::COORDINATE,
            Fineness::single(Known::No),
            number(2.0),
            number(0.5),
            number(0.0),
        ]);
        assert_eq!(unknown.size(), oneiroi_core::material::BAKE_SIZE);
        // Noise of a single point is a single value.
        let single = noise_fineness(&[
            Fineness::single(Known::No),
            number(5.0),
            number(2.0),
            number(0.5),
            number(0.0),
        ]);
        assert_eq!((single.rate, single.texels), (0.0, 0.0));
    }

    /// Noise which tiles is the same a whole tile further along any
    /// axis, with every octave, wherever the octaves are shifted to, and
    /// on both sides of zero; a fraction of a tile is left out, and below
    /// one it never repeats, like the noise that does not tile.
    #[test]
    fn tiled_noise_repeats_after_a_tile_along_every_axis() {
        for point in example_points().into_iter().take(24) {
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                let here = tiled_noise(point, 4.5, 0.6, 0.0, 3.7);
                let there = tiled_noise(point + 3.0 * axis, 4.5, 0.6, 0.0, 3.7);
                let back = tiled_noise(point - 6.0 * axis, 4.5, 0.6, 0.0, 3.7);
                assert!(
                    (here - there).abs() < 1e-5,
                    "{point} {axis}: {here} {there}"
                );
                assert!((here - back).abs() < 1e-5, "{point} {axis}: {here} {back}");
            }
            assert_eq!(
                tiled_noise(point, 4.5, 0.6, 0.0, 0.5),
                noise(point, 4.5, 0.6, 0.0)
            );
        }
        // Without tiling it does not repeat after three.
        let point = Vec3::new(0.3, 0.6, 0.1);
        assert_ne!(
            noise(point, 4.5, 0.6, 0.0),
            noise(point + 3.0 * Vec3::X, 4.5, 0.6, 0.0)
        );
    }

    /// Noise of a point a whole step of the coordinate apart repeats once
    /// its tile fits: tile 4 of a point scaled by 2 x 3 is 4/6 long. Where
    /// it does not tile, or reads a point which bends, it never repeats.
    #[test]
    fn noise_of_whole_steps_repeats_after_its_tile() {
        let number = |x: f32| Fineness::single(Known::Value(Vec3::new(x, 0.0, 0.0)));
        let point = Fineness {
            rate: 3.0,
            step: 3.0,
            ..Fineness::COORDINATE
        };
        let of = |point, tile| {
            noise_fineness(&[point, number(2.0), number(1.0), number(0.5), number(tile)]).period
        };
        assert_eq!(of(point, 4.0), 4.0 / 6.0);
        assert_eq!(of(point, 4.9), 4.0 / 6.0);
        assert!(of(point, 0.0).is_infinite());
        let bent = Fineness {
            step: f32::INFINITY,
            ..point
        };
        assert!(of(bent, 4.0).is_infinite());
        // Of a point which repeats itself, it repeats with it.
        let repeating = Fineness {
            period: 0.5,
            ..bent
        };
        assert_eq!(of(repeating, 0.0), 0.5);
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

    /// Each octave costs as much, and tiling makes each dearer. What nothing
    /// knows before the graph ran counts as if it tiled, with the detail the
    /// node starts with.
    #[test]
    fn noise_costs_by_its_octaves() {
        let number = |x: f32| Fineness::single(Known::Value(Vec3::splat(x)));
        let unknown = Fineness::single(Known::No);
        let cost = |detail, tile| {
            noise_cost(&[Fineness::COORDINATE, unknown, detail, unknown, tile]).instructions
        };
        let one = cost(number(0.0), number(0.0));
        assert_eq!(cost(number(7.0), number(0.0)), 8 * one);
        // A part of an octave is all of the work.
        assert_eq!(cost(number(1.5), number(0.0)), 3 * one);
        assert_eq!(cost(number(99.0), number(0.0)), 16 * one);
        // Below one it does not tile.
        assert_eq!(cost(number(0.0), number(0.9)), one);
        assert!(cost(number(0.0), number(3.0)) > one);
        assert_eq!(cost(unknown, unknown), cost(number(2.0), number(3.0)));
    }
}
