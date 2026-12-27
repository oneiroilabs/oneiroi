//! A shape as a single quad, for references to it which are a few pixels large.

use glam::{Mat3, UVec2, Vec2, Vec2Swizzles, Vec3, Vec3Swizzles};
use oneiroi_core::node::{QUAD_POINTS, QUAD_VIEWS, ShapeQuad};

use super::Surface;

/// A shape of more patches has no quad: working it out would hold up whoever edits
/// it, and there are few references to such a shape.
const MOST_PATCHES: usize = 64;

/// How many pixels the pictures of the shape have each way.
const SIDE: usize = 32;

/// How far apart the directions are which it is looked at from: the numbers of one,
/// without their signs, add up to this.
const AROUND: i32 = (QUAD_VIEWS as i32 - 1) / 2;

/// How many pieces a patch is cut into each way to pick points among them: with
/// half as many, which colours those have is off by 5% for a blossom.
const POINT_STEPS: usize = 8;

/// How many times its thickness a shape which is as thick as wide is in front of the point
/// it is seen by: a brick of which the top was picked still has to cover its mortar.
const IN_FRONT: f32 = 3.0;

/// A flat piece of a patch.
struct Cell {
    /// Two triangles: the first three corners, and the last three.
    corners: [Vec3; 4],
    /// The point in its middle, which is beside the flat piece where the patch is bent.
    point: Vec3,
    normal: Vec3,
    area: f32,
    /// Its middle, as in [`ShapeQuad::points`].
    at: u32,
}

impl Cell {
    fn middle(&self) -> Vec3 {
        self.corners.iter().sum::<Vec3>() * 0.25
    }
}

/// How the patches in `words` are drawn as a single quad, see [`ShapeQuad`].
pub(super) fn quad<S: Surface>(words: &[u32]) -> Option<ShapeQuad> {
    let patches: &[S] = bytemuck::try_cast_slice(words).ok()?;
    if patches.len() > MOST_PATCHES {
        return None;
    }
    let mut cells = cells(patches, POINT_STEPS);
    let total: f32 = cells.iter().map(|cell| cell.area).sum();
    if !total.is_normal() {
        return None;
    }
    let (center, axis, half_length) = longest(&cells, total);
    let [across, through] = widest(&cells, center, axis);
    let (wide, thick) = (across.length(), through.length());
    let in_front = IN_FRONT * thick * thick / wide.max(f32::MIN_POSITIVE);
    cells.sort_by_key(|cell| facing(cell.normal));
    let points = spread(&cells, total);
    // Which hides which does not take as many, and there are pictures to draw of them.
    let steps = match patches.len() {
        1 => POINT_STEPS,
        2..=8 => 4,
        _ => 2,
    };
    let coarse = self::cells(patches, steps);
    let look = Look::new(
        &coarse,
        center,
        points.map(|cell| (cell.middle(), cell.normal)),
    );

    let mut seen = [(0, 0.0); QUAD_VIEWS * QUAD_VIEWS];
    let mut pictures = [([0; 2], 0.0); QUAD_VIEWS * QUAD_VIEWS];
    // The picture from the other side is the same one, only the last layer is in
    // front there.
    for (node, picture) in pictures.iter_mut().enumerate() {
        let direction = direction(node);
        if direction[2] >= 0 {
            *picture = look.from(Vec3::from_array(direction.map(|way| way as f32)).normalize());
        }
    }
    for (node, seen) in seen.iter_mut().enumerate() {
        let [x, y, z] = direction(node);
        let (picture, side) = match z >= 0 {
            true => (node, 0),
            false => (node_of(-x, -y), 1),
        };
        let (points, part) = pictures[picture];
        *seen = (points[side], part);
    }
    (half_length > 0.0).then(|| ShapeQuad {
        center: center.extend(half_length).to_array(),
        axis: axis.extend(total / QUAD_POINTS as f32).to_array(),
        across: across.extend(in_front).to_array(),
        through: through.extend(0.0).to_array(),
        points: points.map(|cell| {
            let [x, y, z] = cell.normal.to_array().map(f32::to_bits);
            [x, y, z, cell.at]
        }),
        positions: points.map(|cell| {
            let plane = (cell.middle() - center).dot(cell.normal);
            cell.point.extend(plane).to_array()
        }),
        seen: ShapeQuad::pack(&seen),
    })
}

/// The pieces of `patches` which have a size, `steps` along and across each.
fn cells<S: Surface>(patches: &[S], steps: usize) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(patches.len() * steps * steps);
    for (index, patch) in patches.iter().enumerate() {
        let at = |i: f32, j: f32| patch.point(i / steps as f32, j / steps as f32);
        for i in 0..steps {
            for j in 0..steps {
                let (i, j) = (i as f32, j as f32);
                let corners = [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 1.0)]
                    .map(|(along, across)| at(i + along, j + across).0);
                let [a, b, c, d] = corners;
                let area = ((b - a).cross(c - a).length() + (b - d).cross(c - d).length()) * 0.5;
                let (point, normal) = at(i + 0.5, j + 0.5);
                let normal = normal.normalize_or_zero();
                if area > 0.0 && normal != Vec3::ZERO {
                    let place = |way: f32| ((way + 0.5) * 256.0) as u32 / steps as u32;
                    let at = (index as u32) << 16 | place(i) << 8 | place(j);
                    cells.push(Cell {
                        corners,
                        point,
                        normal,
                        area,
                        at,
                    });
                }
            }
        }
    }
    cells
}

/// The middle of `cells`, the way they are longest, and half their length that way.
fn longest(cells: &[Cell], total: f32) -> (Vec3, Vec3, f32) {
    let middles = || cells.iter().map(|cell| (cell.middle(), cell.area));
    let mean = middles().map(|(middle, area)| middle * area).sum::<Vec3>() / total;
    let spread = middles().fold(Mat3::ZERO, |spread, (middle, area)| {
        let from = middle - mean;
        spread + Mat3::from_cols(from * from.x, from * from.y, from * from.z) * area
    });
    // Goes to the longest axis by itself, from anywhere but another axis.
    let axis = (0..32).fold(Vec3::new(0.61, 0.53, 0.59), |axis, _| {
        (spread * axis).normalize_or(axis)
    });
    let axis = axis.normalize();
    let (low, high) = (cells.iter().flat_map(|cell| cell.corners))
        .map(|corner| (corner - mean).dot(axis))
        .fold((f32::MAX, f32::MIN), |(low, high), along| {
            (low.min(along), high.max(along))
        });
    (mean + axis * (low + high) * 0.5, axis, (high - low) * 0.5)
}

/// How far `cells` reach from the line through `center` along `axis`, see
/// [`ShapeQuad::across`] and [`ShapeQuad::through`].
fn widest(cells: &[Cell], center: Vec3, axis: Vec3) -> [Vec3; 2] {
    let (x, y) = axis.any_orthonormal_pair();
    let flat = |point: Vec3| Vec2::new((point - center).dot(x), (point - center).dot(y));
    // Twice the angle of the longer axis of how they are spread.
    let twice = cells.iter().fold(Vec2::ZERO, |twice, cell| {
        let at = flat(cell.middle());
        twice + Vec2::new(at.x * at.x - at.y * at.y, 2.0 * at.x * at.y) * cell.area
    });
    let way = Vec2::from_angle(twice.to_angle() * 0.5);
    let reach = (cells.iter().flat_map(|cell| cell.corners))
        .map(|corner| Vec2::new(flat(corner).dot(way), flat(corner).perp_dot(way)).abs())
        .fold(Vec2::ZERO, Vec2::max);
    [
        (x * way.x + y * way.y) * reach.x,
        (y * way.x - x * way.y) * reach.y,
    ]
}

/// Where to put a cell of `normal` among the others so that those next to each other
/// face about the same way: then [`spread`] takes some which face every way there is.
fn facing(normal: Vec3) -> u32 {
    let flat = normal.xy() / normal.abs().element_sum();
    let folded = match normal.z < 0.0 {
        true => (Vec2::ONE - flat.yx().abs()) * flat.map(|way| if way < 0.0 { -1.0 } else { 1.0 }),
        false => flat,
    };
    let place = ((folded + 1.0) * 4.0).as_uvec2().min(UVec2::splat(7));
    (0..3).fold(0, |order, bit| {
        order | (place.x >> bit & 1) << (2 * bit) | (place.y >> bit & 1) << (2 * bit + 1)
    })
}

/// Some of `cells`, each for as much of the area as any other.
fn spread(cells: &[Cell], total: f32) -> [&Cell; QUAD_POINTS] {
    let mut next = 0;
    let mut before = 0.0;
    std::array::from_fn(|index| {
        let wanted = (index as f32 + 0.5) / QUAD_POINTS as f32 * total;
        while before + cells[next].area < wanted && next + 1 < cells.len() {
            before += cells[next].area;
            next += 1;
        }
        &cells[next]
    })
}

/// The direction of a node of [`ShapeQuad::seen`], [`AROUND`] long: an octahedron
/// folded open, as `quad_seen` of the shaders finds it again.
fn direction(node: usize) -> [i32; 3] {
    let [x, y] = [node % QUAD_VIEWS, node / QUAD_VIEWS].map(|way| way as i32 - AROUND);
    let z = AROUND - x.abs() - y.abs();
    let sign = |way: i32| if way < 0 { -1 } else { 1 };
    match z >= 0 {
        true => [x, y, z],
        false => [
            (AROUND - y.abs()) * sign(x),
            (AROUND - x.abs()) * sign(y),
            z,
        ],
    }
}

/// The node of a direction which does not point down.
fn node_of(x: i32, y: i32) -> usize {
    (y + AROUND) as usize * QUAD_VIEWS + (x + AROUND) as usize
}

/// Looks at cells from any side.
struct Look<'a> {
    cells: &'a [Cell],
    center: Vec3,
    points: [(Vec3, Vec3); QUAD_POINTS],
    /// How far the cells reach from the center.
    reach: f32,
}

impl<'a> Look<'a> {
    fn new(cells: &'a [Cell], center: Vec3, points: [(Vec3, Vec3); QUAD_POINTS]) -> Self {
        let corners = cells.iter().flat_map(|cell| cell.corners);
        let reach = corners.map(|corner| corner.distance_squared(center));
        Self {
            cells,
            center,
            points,
            reach: reach.fold(0.0, f32::max).sqrt(),
        }
    }

    /// Which points are seen from one side and from the other, and how much of the
    /// area which faces there is not behind another part.
    fn from(&self, looking: Vec3) -> ([u16; 2], f32) {
        let pixel = 2.0 * self.reach / SIDE as f32;
        let (x, y) = looking.any_orthonormal_pair();
        let on_screen = |point: Vec3| {
            let from = point - self.center;
            // A little beside the middle: an edge right through a pixel would count
            // for both of its triangles.
            let middle = Vec2::splat(SIDE as f32 * 0.5) + Vec2::new(0.013, 0.007);
            let place = Vec2::new(from.dot(x), from.dot(y)) / pixel + middle;
            place.extend(from.dot(looking))
        };
        // The first and the last there is at each pixel, and whether they face away.
        let mut depth = [[(f32::MAX, false), (f32::MIN, false)]; SIDE * SIDE];
        let mut layers = 0;
        for cell in self.cells {
            let [a, b, c, d] = cell.corners.map(on_screen);
            let away = cell.normal.dot(looking) > 0.0;
            for [a, b, c] in [[a, b, c], [b, c, d]] {
                fill([a, b, c], |at, z| {
                    let [first, last] = &mut depth[at];
                    if z < first.0 {
                        *first = (z, away);
                    }
                    if z > last.0 {
                        *last = (z, away);
                    }
                    layers += 1;
                });
            }
        }
        let mut seen = [0; 2];
        for (index, (point, normal)) in self.points.iter().enumerate() {
            let place = on_screen(*point);
            let [column, row] = [place.x, place.y].map(|way| (way as usize).min(SIDE - 1));
            // Something thin may miss the middle of its own pixel.
            let beside = [0, -1, 1, -(SIDE as isize), SIDE as isize]
                .map(|beside| (row * SIDE + column) as isize + beside);
            let mut there = (beside.iter())
                .filter_map(|at| depth.get(usize::try_from(*at).ok()?))
                .filter(|[first, _]| first.0 < f32::MAX);
            let Some([first, last]) = there.next() else {
                seen = seen.map(|seen| seen | 1 << index);
                continue;
            };
            // How much further back it may be within its pixel, for how steep it is.
            // What is that close but faces the other way is the back of it.
            let facing = normal.dot(looking);
            let within = (2.0 * pixel / facing.abs()).min(0.3 * self.reach);
            let away = facing > 0.0;
            let [front, back] = [
                place.z <= first.0 + within && away == first.1,
                place.z >= last.0 - within && away == last.1,
            ];
            seen[0] |= u16::from(front) << index;
            seen[1] |= u16::from(back) << index;
        }
        let covered = depth.iter().filter(|[first, _]| first.0 < f32::MAX);
        let part = match layers {
            0 => 1.0,
            layers => covered.count() as f32 / layers as f32,
        };
        (seen, part)
    }
}

/// Calls `put` for every pixel whose middle is within the triangle, with how far
/// away it is there.
fn fill([a, b, c]: [Vec3; 3], mut put: impl FnMut(usize, f32)) {
    let (along, across) = (b - a, c - a);
    let area = along.x * across.y - along.y * across.x;
    if area.abs() < 1e-6 {
        return;
    }
    let pixels = |low: f32, high: f32| {
        (low + 0.5).max(0.0) as usize..((high + 0.5).max(0.0) as usize).min(SIDE)
    };
    let columns = pixels(a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x));
    // How much of `along` and `across` it takes to get there grows evenly.
    let u_by = Vec2::new(across.y, -across.x) / area;
    let v_by = Vec2::new(-along.y, along.x) / area;
    for row in pixels(a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y)) {
        let from = Vec2::new(columns.start as f32, row as f32) + 0.5 - a.xy();
        let (mut u, mut v) = (from.dot(u_by), from.dot(v_by));
        for column in columns.clone() {
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
                put(row * SIDE + column, a.z + along.z * u + across.z * v);
            }
            u += u_by.x;
            v += v_by.x;
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::Vec4;

    use super::*;
    use crate::primitive::dim3::{Plane, PrimitivePose, Sphere};

    fn quad_of<S: Surface>(patches: &[S]) -> ShapeQuad {
        quad::<S>(bytemuck::cast_slice(patches)).unwrap()
    }

    /// Every node, and which way it looks.
    fn nodes() -> impl Iterator<Item = (usize, Vec3)> {
        let ways = (0..QUAD_VIEWS * QUAD_VIEWS).map(|node| (node, direction(node)));
        ways.map(|(node, way)| {
            (
                node,
                Vec3::from_array(way.map(|way| way as f32)).normalize(),
            )
        })
    }

    fn normal(point: &[u32; 4]) -> Vec3 {
        Vec3::from_array([point[0], point[1], point[2]].map(f32::from_bits))
    }

    #[test]
    fn a_sheet_is_as_long_as_it_is_and_seen_from_everywhere() {
        let quad = quad_of(&[Plane::at(PrimitivePose::IDENTITY, Vec2::new(3.0, 1.0))]);
        let [x, y, z, half_length] = quad.center;
        assert!(Vec3::new(x, y, z).length() < 1e-4, "{:?}", quad.center);
        assert!((half_length - 1.5).abs() < 1e-3, "{half_length}");
        assert!(quad.axis[0].abs() > 0.999, "{:?}", quad.axis);
        let across = Vec4::from(quad.across);
        assert!((across.z.abs() - 0.5).abs() < 1e-3, "{across}");
        assert!(across.w < 1e-3, "it is flat: {across}");
        assert!(quad.thickness() < 1e-3, "{}", quad.thickness());
        assert!(
            Vec4::from(quad.through).length() < 1e-3,
            "{:?}",
            quad.through
        );
        assert!(
            quad.positions.iter().all(|position| position[3] == 0.0),
            "all of it in one plane: {:?}",
            quad.positions
        );
        // All points together stand for all of it.
        let area = quad.axis[3] * QUAD_POINTS as f32;
        assert!((area - 3.0).abs() < 1e-3, "{area}");
        for (node, looking) in nodes().filter(|(_, looking)| looking.y.abs() > 0.1) {
            let (points, part) = quad.seen_from(node);
            assert_eq!(points, u16::MAX, "from {looking}");
            assert!(part > 0.995, "from {looking}: {part}");
        }
    }

    #[test]
    fn half_of_a_ball_is_seen_from_every_side() {
        let quad = quad_of(&[Sphere::at(PrimitivePose::IDENTITY, Vec3::splat(2.0))]);
        for (node, looking) in nodes() {
            let (points, part) = quad.seen_from(node);
            assert!((part - 0.5).abs() < 0.03, "from {looking}: {part}");
            for (index, point) in quad.points.iter().enumerate() {
                let facing = -normal(point).dot(looking);
                // At the rim it may be either.
                if facing.abs() > 0.4 {
                    let seen = points >> index & 1 != 0;
                    assert_eq!(seen, facing > 0.0, "{index} from {looking}: {facing}");
                }
            }
            // A disc from everywhere.
            let facing = quad
                .points
                .iter()
                .map(|point| normal(point).dot(looking).abs());
            let covers = facing.sum::<f32>() * quad.axis[3] * part;
            let disc = 4.0 * std::f32::consts::PI;
            assert!(
                (covers / disc - 1.0).abs() < 0.2,
                "from {looking}: {covers}"
            );
        }
    }

    #[test]
    fn a_shape_is_as_thick_as_its_shortest_side() {
        let of = |radii| quad_of(&[Sphere::at(PrimitivePose::IDENTITY, radii)]).thickness();
        for (radii, expected) in [
            (Vec3::splat(3.0), 1.0),
            (Vec3::new(1.0, 4.0, 2.0), 0.25),
            (Vec3::new(0.1, 2.0, 0.1), 0.05),
            (Vec3::new(2.0, 2.0, 0.2), 0.1),
        ] {
            // Cut into flat pieces it is a bit smaller.
            let thickness = of(radii);
            assert!(
                (thickness / expected - 1.0).abs() < 0.1,
                "{radii}: {thickness}"
            );
        }
    }

    #[test]
    fn what_is_behind_something_else_is_not_seen() {
        let sheet = |height: f32, size: f32| {
            let pose = PrimitivePose {
                origin: Vec3::Y * height,
                ..PrimitivePose::IDENTITY
            };
            Plane::at(pose, Vec2::splat(size))
        };
        // The lower one is hidden from above, and seen around the upper one from
        // no other side than from below.
        let quad = quad_of(&[sheet(1.0, 1.0), sheet(-1.0, 1.0)]);
        let of = |patch: u32| {
            let points = quad.points.iter().enumerate();
            let own = points.filter(move |(_, point)| point[3] >> 16 == patch);
            own.fold(0u16, |all, (index, _)| all | 1 << index)
        };
        assert_eq!((of(0) | of(1), of(0).count_ones()), (u16::MAX, 8));
        let from = |looking: Vec3| {
            let node = nodes().find(|(_, node)| node.distance(looking) < 1e-3);
            quad.seen_from(node.unwrap().0)
        };
        let (points, part) = from(Vec3::NEG_Y);
        assert_eq!(points, of(0));
        assert!((part - 0.5).abs() < 0.01, "{part}");
        let (points, part) = from(Vec3::Y);
        assert_eq!(points, of(1));
        assert!((part - 0.5).abs() < 0.01, "{part}");
        // From the side they are next to each other.
        let (points, part) = from(Vec3::new(3.0, -1.0, 0.0).normalize());
        assert_eq!(points, u16::MAX);
        assert!(part > 0.95, "{part}");
    }

    #[test]
    fn nothing_and_far_too_much_have_no_quad() {
        let sheet = Plane::at(PrimitivePose::IDENTITY, Vec2::ONE);
        let none = Plane::at(PrimitivePose::IDENTITY, Vec2::ZERO);
        let words = |sheets: &[Plane]| bytemuck::cast_slice::<_, u32>(sheets).to_vec();
        assert_eq!(quad::<Plane>(&words(&[])), None);
        assert_eq!(quad::<Plane>(&words(&[none])), None);
        assert!(quad::<Plane>(&words(&[none, sheet])).is_some());
        assert_eq!(quad::<Plane>(&words(&[sheet; MOST_PATCHES + 1])), None);
    }
}
