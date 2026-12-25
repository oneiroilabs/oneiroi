//! Points on simple shapes, to put copies on with Instance on Points: along
//! a line, in a grid and around a circle.
//!
//! They are the points people place things by, so they can be made without a
//! curve to sample. Each is worked out from its index alone, on the GPU as
//! well as here. The ones on the ground have their normal up, like the points
//! Distribute Points puts on a plane which lies there.

use glam::{Vec2, Vec3};
use oneiroi_core::{
    cost,
    node::{DeviceCaps, GpuKernel, GpuOutput, Inputs, NodeRegistry, Outputs, PortDecl},
    types::Bounds,
    wgsl,
    wgsl::PCG,
};

use crate::{
    curve::{EvaluatedFrame, nurbs::MovingFrame},
    distribute::{pcg, unit},
};

const FRAMES: &str = include_str!("points.wgsl");

node! {
    /// Points along a straight line, from one end to the other, as far apart
    /// from each other: for posts, steps or anything in a row.
    ///
    /// They head along the line. Upright copies put on them face where it
    /// goes.
    pub static LINE = "points.line" {
        label: "Points on Line",
        category: "Points",
        version: 1,
        inputs {
            /// Where the first point is.
            port PortDecl::new::<Vec3>("from").with_default(&[Vec3::ZERO]).one() => Length;
            /// Where the last point is.
            port PortDecl::new::<Vec3>("to").with_default(&[Vec3::new(10.0, 0.0, 0.0)]).one() => Length;
            /// How many points, with the ones at both ends. A single one is at
            /// the start.
            port PortDecl::new::<u32>("count").with_default(&[10u32]).one() => Count;
        }
        outputs {
            /// The points, from the start of the line to its end.
            port PortDecl::new::<EvaluatedFrame>("points");
        }
        cpu: line,
        bounds: |known| Some(Bounds::around([known.value(0, Vec3::ZERO)?, known.value(1, Vec3::ZERO)?])),
        gpu: &[GpuKernel {
            wgsl: wgsl!(FRAMES, "
fn line_points(index: u32) -> EvaluatedFrame {
    let start = in_from(0u);
    let end = in_to(0u);
    let t = f32(index) / f32(max(in_count(0u), 2u) - 1u);
    return points_along(start * (1.0 - t) + end * t, end - start);
}
"),
            outputs: &[GpuOutput {
                entry: "line_points",
                len: |inputs| inputs.value::<u32>(2) as usize,
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // The count.
            reads: &[2],
            accepts: None,
            examples: &[
                || vec![words(&[Vec3::new(1.0, 2.0, 3.0)]), words(&[Vec3::new(-4.0, 3.0, 9.0)]), vec![7]],
                || vec![words(&[Vec3::ZERO]), words(&[Vec3::new(0.0, 5.0, 0.0)]), vec![3]],
                || vec![words(&[Vec3::ONE]), words(&[Vec3::ONE]), vec![1]],
                || vec![words(&[Vec3::ZERO]), words(&[Vec3::X]), vec![0]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

node! {
    /// Points in rows and columns on the ground, around the origin: for trees
    /// of an orchard, tiles or columns.
    ///
    /// With `jitter`, every point moves off its place at random, but stays in
    /// its own cell: things stand loosely and never crowd, as in a meadow.
    pub static GRID = "points.grid" {
        label: "Points on Grid",
        category: "Points",
        version: 1,
        inputs {
            /// How many points along `x`.
            port PortDecl::new::<u32>("count_x").with_default(&[10u32]).one() => Count;
            /// How many points along `z`.
            port PortDecl::new::<u32>("count_z").with_default(&[10u32]).one() => Count;
            /// How far apart the rows and the columns are.
            port PortDecl::new::<f32>("spacing").with_default(&[1.0f32]).one() => Size;
            /// How far points move off their place: `0` not at all, `1` to
            /// anywhere in their cell.
            port PortDecl::new::<f32>("jitter").with_default(&[0.0f32]).one() => Fraction;
            /// Another seed moves the points to other places.
            port PortDecl::new::<u32>("seed").with_default(&[0u32]).one() => Seed;
        }
        outputs {
            /// The points, row by row: along `x` first, then along `z`.
            port PortDecl::new::<EvaluatedFrame>("points");
        }
        cpu: grid,
        bounds: |known| {
            let cells = |index: usize| Some(known.value(index, 0u32)?.saturating_sub(1) as f32);
            // Points move up to half a cell off their place.
            let jitter = known.value(3, 0.0f32)?.clamp(0.0, 1.0);
            let size = Vec3::new(cells(0)? + jitter, 0.0, cells(1)? + jitter);
            Some(Bounds::centered(size * 0.5 * known.value(2, 0.0)?))
        },
        gpu: &[GpuKernel {
            wgsl: wgsl!(FRAMES, PCG, "
fn grid_points(index: u32) -> EvaluatedFrame {
    let count = vec2<u32>(in_count_x(0u), in_count_z(0u));
    let cell = vec2<u32>(index % count.x, index / count.x);
    let hash = pcg(cell.x ^ pcg(cell.y ^ pcg(in_seed(0u))));
    let random = vec2<f32>(vec2<u32>(pcg(hash ^ 1u) >> 8u, pcg(hash ^ 2u) >> 8u)) * (1.0 / 16777216.0);
    let middle = vec2<f32>(count - 1u) * 0.5;
    let moved = (random - 0.5) * clamp(in_jitter(0u), 0.0, 1.0);
    let place = (vec2<f32>(cell) - middle + moved) * in_spacing(0u);
    return points_on_ground(vec3<f32>(place.x, 0.0, place.y), vec3<f32>(1.0, 0.0, 0.0));
}
"),
            outputs: &[GpuOutput {
                entry: "grid_points",
                len: |inputs| cells(inputs),
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // Both counts.
            reads: &[0, 1],
            accepts: None,
            examples: &[
                || vec![vec![5], vec![4], words(&[1.5f32]), words(&[0.0f32]), vec![0]],
                || vec![vec![3], vec![8], words(&[2.0f32]), words(&[0.7f32]), vec![11]],
                || vec![vec![0], vec![8], words(&[2.0f32]), words(&[1.0f32]), vec![0]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

node! {
    /// Points around a circle on the ground, as far apart from each other: for
    /// chairs around a table, spokes or the petals of a flower.
    ///
    /// They head away from the middle, so the `x` of upright copies put on
    /// them points outward.
    pub static CIRCLE = "points.circle" {
        label: "Points on Circle",
        category: "Points",
        version: 1,
        inputs {
            /// How far the points are from the middle, which is the origin.
            port PortDecl::new::<f32>("radius").with_default(&[1.0f32]).one() => Size;
            /// How many points.
            port PortDecl::new::<u32>("count").with_default(&[8u32]).one() => Count;
        }
        outputs {
            /// The points, from the one along `x` on towards `z`.
            port PortDecl::new::<EvaluatedFrame>("points");
        }
        cpu: circle,
        bounds: |known| {
            let radius = known.value(0, 0.0)?;
            Some(Bounds::centered(Vec3::new(radius, 0.0, radius)))
        },
        gpu: &[GpuKernel {
            wgsl: wgsl!(FRAMES, "
fn circle_points(index: u32) -> EvaluatedFrame {
    let angle = f32(index) / f32(in_count(0u)) * 6.283185307179586;
    let outward = vec3<f32>(cos(angle), 0.0, sin(angle));
    return points_on_ground(outward * in_radius(0u), outward);
}
"),
            outputs: &[GpuOutput {
                entry: "circle_points",
                len: |inputs| inputs.value::<u32>(1) as usize,
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // The count.
            reads: &[1],
            accepts: None,
            examples: &[
                || vec![words(&[2.5f32]), vec![9]],
                || vec![words(&[1.0f32]), vec![0]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

fn cells(inputs: &Inputs<'_>) -> usize {
    (inputs.value::<u32>(0) as usize).saturating_mul(inputs.value::<u32>(1) as usize)
}

/// A frame which stands on the ground and heads for `heading`, which is flat.
fn on_ground(position: Vec3, heading: Vec3) -> EvaluatedFrame {
    EvaluatedFrame::from(MovingFrame {
        position,
        tangent: heading,
        normal: Vec3::Y,
        binormal: heading.cross(Vec3::Y),
    })
}

/// Along `direction`, with a normal which points up as far as it can.
fn along(position: Vec3, direction: Vec3) -> EvaluatedFrame {
    let tangent = match direction.length() {
        size if size > 0.0 => direction / size,
        _ => Vec3::X,
    };
    let up = match tangent.y.abs() > 0.9999 {
        true => Vec3::X,
        false => Vec3::Y,
    };
    let normal = (up - tangent * up.dot(tangent)).normalize();
    EvaluatedFrame::from(MovingFrame {
        position,
        tangent,
        normal,
        binormal: tangent.cross(normal),
    })
}

fn line(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (from, to) = (inputs.value::<Vec3>(0), inputs.value::<Vec3>(1));
    let count = inputs.value::<u32>(2);
    let last = (count.max(2) - 1) as f32;
    let points: Vec<_> = (0..count)
        .map(|index| {
            let t = index as f32 / last;
            along(from * (1.0 - t) + to * t, to - from)
        })
        .collect();
    outputs.set(0, &points);
}

fn grid(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (across, rows) = (inputs.value::<u32>(0), inputs.value::<u32>(1));
    let spacing = inputs.value::<f32>(2);
    let jitter = inputs.value::<f32>(3).clamp(0.0, 1.0);
    let seed = pcg(inputs.value::<u32>(4));
    let middle = Vec2::new(across as f32 - 1.0, rows as f32 - 1.0) * 0.5;
    let mut points = Vec::with_capacity(cells(inputs));
    for z in 0..rows {
        let row = pcg(z ^ seed);
        for x in 0..across {
            let hash = pcg(x ^ row);
            let random = Vec2::new(unit(pcg(hash ^ 1)), unit(pcg(hash ^ 2)));
            let moved = (random - 0.5) * jitter;
            let place = (Vec2::new(x as f32, z as f32) - middle + moved) * spacing;
            points.push(on_ground(Vec3::new(place.x, 0.0, place.y), Vec3::X));
        }
    }
    outputs.set(0, &points);
}

fn circle(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (radius, count) = (inputs.value::<f32>(0), inputs.value::<u32>(1));
    let points: Vec<_> = (0..count)
        .map(|index| {
            let angle = index as f32 / count as f32 * std::f32::consts::TAU;
            let outward = Vec3::new(angle.cos(), 0.0, angle.sin());
            on_ground(outward * radius, outward)
        })
        .collect();
    outputs.set(0, &points);
}

pub fn register(registry: &mut NodeRegistry) {
    registry.register(&LINE);
    registry.register(&GRID);
    registry.register(&CIRCLE);
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{engine::Engine, node::NodeDef, program::ProgramBuilder};

    use super::*;

    /// The points of `node` on the CPU, given its inputs as words.
    fn points(node: &'static NodeDef, inputs: &[Vec<u32>]) -> Vec<MovingFrame> {
        let mut b = ProgramBuilder::new("points");
        let given: Vec<_> = node
            .inputs
            .iter()
            .zip(inputs)
            .map(|(port, words)| b.constant_words(port.ty, words))
            .collect();
        let made = b.node(node, &given).unwrap()[0];
        b.output("points", made);
        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        let frames = engine.read::<EvaluatedFrame>(&instance, "points").unwrap();
        frames
            .iter()
            .map(|frame| MovingFrame::from(*frame))
            .collect()
    }

    /// Copies are turned by the three axes of a frame, which only works
    /// where they are at right angles and turn the same way round as x, y
    /// and z.
    fn assert_turns(frame: &MovingFrame) {
        let across = frame.normal.cross(frame.binormal);
        assert!(across.distance(frame.tangent) < 1e-5, "{frame:?}");
    }

    #[test]
    fn a_line_has_its_ends_and_even_steps() {
        for to in [Vec3::new(3.0, 6.0, -6.0), Vec3::new(0.0, -9.0, 0.0)] {
            let line = points(&LINE, &[words(&[Vec3::ZERO]), words(&[to]), vec![4]]);
            assert_eq!(line.len(), 4);
            for (index, frame) in line.iter().enumerate() {
                assert!(frame.position.distance(to * index as f32 / 3.0) < 1e-5);
                assert!(frame.tangent.distance(to / 9.0) < 1e-5);
                assert_turns(frame);
            }
        }
        let single = points(&LINE, &[words(&[Vec3::ONE]), words(&[Vec3::ZERO]), vec![1]]);
        assert_eq!(single[0].position, Vec3::ONE);
    }

    /// Jitter moves every point, none of them out of its cell, and another
    /// seed moves them elsewhere.
    #[test]
    fn a_point_of_a_grid_stays_in_its_cell() {
        let grid = |jitter: f32, seed: u32| {
            points(
                &GRID,
                &[
                    vec![7],
                    vec![4],
                    words(&[2.0f32]),
                    words(&[jitter]),
                    vec![seed],
                ],
            )
        };
        let (even, loose, other) = (grid(0.0, 0), grid(1.0, 0), grid(1.0, 1));
        assert_eq!((even.len(), loose.len()), (28, 28));
        let middle: Vec3 = even.iter().map(|frame| frame.position).sum();
        assert!(middle.length() < 1e-4, "around the origin");
        assert_eq!(even[1].position - even[0].position, Vec3::X * 2.0);
        assert_eq!(even[7].position - even[0].position, Vec3::Z * 2.0);
        for ((even, loose), other) in even.iter().zip(&loose).zip(&other) {
            let moved = (loose.position - even.position).abs();
            assert!(moved.max_element() <= 1.0 && moved.max_element() > 0.0);
            assert_ne!(loose.position, other.position);
            assert_turns(loose);
        }
    }

    #[test]
    fn points_around_a_circle_head_outward() {
        let circle = points(&CIRCLE, &[words(&[3.0f32]), vec![5]]);
        let step = circle[0].position.distance(circle[1].position);
        for (index, frame) in circle.iter().enumerate() {
            assert!(frame.position.distance(frame.tangent * 3.0) < 1e-5);
            // The last one is as far from the first as from its neighbour.
            let next = circle[(index + 1) % 5].position;
            assert!((frame.position.distance(next) - step).abs() < 1e-5);
            assert_turns(frame);
        }
    }
}
