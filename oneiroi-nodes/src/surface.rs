//! Surfaces which are kept as what they are instead of as triangles.

use std::marker::PhantomData;

use glam::{Vec2, Vec3};
use oneiroi_core::{
    cost::ElementCost,
    node::{
        Drawable, GenericPort, Inputs, NodeDef, NodeRegistry, Outputs, PatchDetail, PortDecl,
        ShapeQuad, Topology,
    },
    program::{BuildError, ProgramBuilder, SlotId},
    tasks::{Inline, TaskPool},
    types::DataType,
};

use crate::{generic::variant, parallel};

describe_trait! {
    /// A surface kept exact instead of as triangles. It gets as fine as it
    /// has to be where it is drawn or turned into a mesh.
    pub const SURFACE = "surface" { kinds: [Surface] }
}

/// One patch of a surface: a rectangle of parameters `u` and `v`, both in
/// `0..=1`, with a point of the surface for each of them.
///
/// A surface is a slice of patches like any other value. It is small and
/// exact, and how fine it gets meshed is only decided where it is drawn
/// or turned into a [mesh](MESH).
pub trait Surface: DataType + Send + Sync {
    /// What all points at one `u` share, worked out once for all of them:
    /// a ring of a sweep is one frame of its spine, whatever `v` is.
    type Row: Copy;

    /// The [`Surface::Row`] at `u` along the patch.
    fn row(&self, u: f32) -> Self::Row;

    /// Position and normal at `u` along and `v` across the patch, where
    /// `row` is [`Surface::row`] at the same `u`.
    fn at(&self, row: &Self::Row, u: f32, v: f32) -> (Vec3, Vec3);

    /// Position and normal at `u` along and `v` across the patch.
    fn point(&self, u: f32, v: f32) -> (Vec3, Vec3) {
        self.at(&self.row(u), u, v)
    }

    /// The corners of a box around the patch. Unless a type knows better,
    /// it is found by looking at a few points of it, so a bulge between
    /// them can stick out a little.
    fn extent(&self) -> (Vec3, Vec3) {
        const STEPS: usize = 4;
        let mut extent = (Vec3::MAX, Vec3::MIN);
        for ring in 0..=STEPS {
            let u = ring as f32 / STEPS as f32;
            let row = self.row(u);
            for side in 0..=STEPS {
                let point = self.at(&row, u, side as f32 / STEPS as f32).0;
                extent = (extent.0.min(point), extent.1.max(point));
            }
        }
        extent
    }

    /// Whether a patch may be drawn as several pieces, as many as it needs
    /// where it is drawn, see [`Drawable::split`]. Only for a type whose
    /// patches share no edge with a patch of another element, unless both
    /// are cut alike along it: then [`Surface::WGSL`] has
    /// `fn surface_split_from(shape: Self) -> Self`.
    const SPLIT: bool = false;

    /// The texture coordinate at the same place.
    fn uv(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u)
    }

    /// Whether [`Surface::meters`] is in meters, and [`Surface::WGSL`] has
    /// `fn surface_meters(shape: Self, uv: vec2<f32>) -> vec2<f32>`, the
    /// same on the GPU. See [`Drawable::meters`].
    const METERS: bool = false;

    /// Where the point at `u` and `v` is on the surface, in meters along
    /// it: across, the way of `v`, and along, the way of `u`. Images laid
    /// on in meters are the same size on every surface, whatever its
    /// size. Until a type knows, `v` and `u` as they are.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        Vec2::new(v, u)
    }

    /// [`Surface::row`] and [`Surface::at`] for the GPU, which draws a
    /// surface without it ever becoming a mesh: a type `SurfaceRow` (a
    /// struct or an alias),
    /// `fn surface_row(shape: Self, u: f32) -> SurfaceRow` and
    /// `fn surface_at(shape: Self, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint`,
    /// where a `SurfacePoint` is a `position` and a `normal`. Both sides
    /// have to compute the same thing. `quat_rotate` is there for it, see
    /// [`ROTATE_WGSL`](oneiroi_core::wgsl::ROTATE_WGSL).
    const WGSL: &'static str;
}

/// A sphere around the patches in `words`, around the boxes of all of
/// them, see [`Surface::extent`].
fn bounds<S: Surface>(words: &[u32]) -> Option<(Vec3, f32)> {
    let patches: &[S] = bytemuck::try_cast_slice(words).ok()?;
    let (min, max) = patches
        .iter()
        .map(Surface::extent)
        .fold((Vec3::MAX, Vec3::MIN), |(min, max), (low, high)| {
            (min.min(low), max.max(high))
        });
    (min.x <= max.x).then(|| ((min + max) * 0.5, (max - min).length() * 0.5))
}

/// More patches than that are not searched for edges they share, see
/// [`PatchDetail::crossed`], which goes over every pair of them.
const MOST_SEARCHED: usize = 64;

/// See [`Drawable::detail`]: from the same lines and points as
/// `lod_look` of the shaders, the edges of each patch and through its
/// middle both ways, and with the same measures, `lod_edge_of` and
/// `lod_twist`. A patch without any size leaves nothing to draw however few
/// steps it gets, so it asks for none.
fn details<S: Surface>(words: &[u32]) -> Option<PatchDetail> {
    let patches: &[S] = bytemuck::try_cast_slice(words).ok()?;
    let there = |detail: &PatchDetail| {
        // What is not a number is found in how it bends.
        detail.longest_line != [0.0; 2] || detail.bend != [0.0; 2]
    };
    let mut details = patches.iter().map(patch_detail).filter(there);
    let first = details.next()?;
    let mut detail = details.fold(first, |all, detail| all.and(&detail));
    detail.crossed = patches.len() > MOST_SEARCHED || crossed(patches);
    let sizes = [detail.bend, detail.longest_line, [detail.twist, 0.0]];
    let finite = sizes.iter().flatten().all(|size| size.is_finite());
    detail.quad = finite.then(|| shape_quad(patches)).flatten();
    finite.then_some(detail)
}

/// How `patches` are drawn as a single quad.
fn shape_quad<S: Surface>(patches: &[S]) -> Option<ShapeQuad> {
    const STEPS: usize = 8;
    const SIDE: usize = 64;
    const VIEWS: usize = 24;
    if patches.len() > 1 << 14 {
        return None;
    }
    struct Cell {
        corners: [Vec3; 4],
        area: f32,
        at: u32,
        normal: Vec3,
    }
    let mut cells = Vec::with_capacity(patches.len() * STEPS * STEPS);
    for (index, patch) in patches.iter().enumerate() {
        let at = |i: usize, j: usize| patch.point(i as f32 / 8.0, j as f32 / 8.0).0;
        for i in 0..STEPS {
            for j in 0..STEPS {
                let corners = [at(i, j), at(i, j + 1), at(i + 1, j), at(i + 1, j + 1)];
                let [a, b, c, d] = corners;
                let area = ((b - a).cross(c - a).length() + (b - d).cross(c - d).length()) * 0.5;
                let (u, v) = (i as f32 + 0.5, j as f32 + 0.5);
                let normal = patch.point(u / 8.0, v / 8.0).1.normalize_or_zero();
                let place = (i * 32 + 16) << 8 | (j * 32 + 16);
                let at = (index as u32) << 16 | place as u32;
                if area > 0.0 && normal != Vec3::ZERO {
                    cells.push(Cell {
                        corners,
                        area,
                        at,
                        normal,
                    });
                }
            }
        }
    }
    let total: f32 = cells.iter().map(|cell| cell.area).sum();
    if !total.is_normal() {
        return None;
    }
    let middle_of = |cell: &Cell| cell.corners.iter().sum::<Vec3>() * 0.25;
    let mean = cells
        .iter()
        .map(|cell| middle_of(cell) * cell.area)
        .sum::<Vec3>()
        / total;
    // The way it is longest.
    let mut axis = Vec3::new(0.61, 0.53, 0.59).normalize();
    for _ in 0..64 {
        let next: Vec3 = (cells.iter())
            .map(|cell| {
                let from = middle_of(cell) - mean;
                from * from.dot(axis) * cell.area
            })
            .sum();
        axis = next.normalize_or(axis);
    }
    let corners = || cells.iter().flat_map(|cell| cell.corners);
    let (low, high) = corners().fold((f32::MAX, f32::MIN), |(low, high), corner| {
        let along = (corner - mean).dot(axis);
        (low.min(along), high.max(along))
    });
    let half_length = (high - low) * 0.5;
    let center = mean + axis * (low + high) * 0.5;
    // How much it covers on average, from all sides.
    let reach = corners()
        .map(|corner| corner.distance(center))
        .fold(0.0, f32::max);
    let pixel = 2.0 * reach / SIDE as f32;
    let mut covered = 0;
    for view in 0..VIEWS {
        let z = 1.0 - (view as f32 + 0.5) / VIEWS as f32;
        let (sin, cos) = (view as f32 * 2.399_963).sin_cos();
        let looking = Vec3::new(cos * (1.0 - z * z).sqrt(), sin * (1.0 - z * z).sqrt(), z);
        let (x, y) = looking.any_orthonormal_pair();
        let mut seen = vec![false; SIDE * SIDE];
        for cell in &cells {
            let [a, b, c, d] = cell.corners.map(|corner| {
                let from = corner - center;
                Vec2::new(from.dot(x), from.dot(y)) / pixel + SIDE as f32 * 0.5
            });
            for [a, b, c] in [[a, b, c], [b, d, c]] {
                let (low, high) = (a.min(b).min(c), a.max(b).max(c));
                let first = low.floor().max(Vec2::ZERO).as_usizevec2();
                let last = high.ceil().min(Vec2::splat(SIDE as f32)).as_usizevec2();
                for row in first.y..last.y {
                    for column in first.x..last.x {
                        let p = Vec2::new(column as f32 + 0.5, row as f32 + 0.5);
                        let sides = [(a, b), (b, c), (c, a)].map(|(a, b)| (b - a).perp_dot(p - a));
                        let within = sides.iter().all(|side| *side >= 0.0)
                            || sides.iter().all(|side| *side <= 0.0);
                        seen[row * SIDE + column] |= within;
                    }
                }
            }
        }
        covered += seen.iter().filter(|seen| **seen).count();
    }
    let area = covered as f32 * pixel * pixel / VIEWS as f32;
    let mut points = [[0; 4]; 16];
    let mut cell = cells.iter();
    let mut current = cell.next()?;
    let mut before = 0.0;
    for (index, point) in points.iter_mut().enumerate() {
        let wanted = (index as f32 + 0.5) / 16.0 * total;
        while before + current.area < wanted {
            before += current.area;
            let Some(next) = cell.next() else { break };
            current = next;
        }
        let [x, y, z] = current.normal.to_array().map(f32::to_bits);
        *point = [x, y, z, current.at];
    }
    // Which of them are seen from where: in front of everything else in a picture
    // of the shape from each node of an octahedron.
    let mut visible = [[0u32; 4]; 11];
    for node in 0..81usize {
        let e = Vec2::new((node % 9) as f32, (node / 9) as f32) / 4.0 - 1.0;
        let z = 1.0 - e.x.abs() - e.y.abs();
        let fold = (-z).max(0.0);
        let looking = Vec3::new(e.x - fold.copysign(e.x), e.y - fold.copysign(e.y), z).normalize();
        let (x, y) = looking.any_orthonormal_pair();
        let on_screen = |point: Vec3| {
            let from = point - center;
            let place = Vec2::new(from.dot(x), from.dot(y)) / pixel + SIDE as f32 * 0.5;
            place.extend(from.dot(looking))
        };
        let mut depth = vec![f32::MAX; SIDE * SIDE];
        for cell in &cells {
            let [a, b, c, d] = cell.corners.map(on_screen);
            for [a, b, c] in [[a, b, c], [b, d, c]] {
                let (low, high) = (a.min(b).min(c), a.max(b).max(c));
                let first = low.truncate().floor().max(Vec2::ZERO).as_usizevec2();
                let last = high
                    .truncate()
                    .ceil()
                    .min(Vec2::splat(SIDE as f32))
                    .as_usizevec2();
                let [a2, b2, c2] = [a, b, c].map(Vec3::truncate);
                let whole = (b2 - a2).perp_dot(c2 - a2);
                if whole.abs() < 1e-6 {
                    continue;
                }
                for row in first.y..last.y {
                    for column in first.x..last.x {
                        let p = Vec2::new(column as f32 + 0.5, row as f32 + 0.5);
                        let u = (c2 - b2).perp_dot(p - b2) / whole;
                        let v = (a2 - c2).perp_dot(p - c2) / whole;
                        let w = 1.0 - u - v;
                        if u.min(v).min(w) >= 0.0 {
                            let at = &mut depth[row * SIDE + column];
                            *at = at.min(u * a.z + v * b.z + w * c.z);
                        }
                    }
                }
            }
        }
        let mut mask = 0u32;
        for (index, point) in points.iter().enumerate() {
            let [_, u, v] = [point[3] >> 16, point[3] >> 8 & 0xff, point[3] & 0xff];
            let patch = &patches[(point[3] >> 16) as usize];
            let place = on_screen(patch.point(u as f32 / 256.0, v as f32 / 256.0).0);
            let normal = Vec3::from_array([0, 1, 2].map(|at| f32::from_bits(point[at])));
            let near = (2.0 * pixel / normal.dot(looking).abs().max(1e-3)).min(0.3 * reach);
            let (column, row) = (place.x as usize, place.y as usize);
            let front = depth[row.min(SIDE - 1) * SIDE + column.min(SIDE - 1)];
            mask |= u32::from(place.z <= front + near) << index;
        }
        visible[node / 8][node / 2 % 4] |= mask << (16 * (node % 2));
    }
    // What `quad.wgsl` adds up covers half of that on average, from all sides.
    let covers = area / (16.0 * 0.5);
    (half_length > 0.0).then(|| ShapeQuad {
        center: center.extend(half_length).to_array(),
        axis: axis.extend(covers).to_array(),
        points,
        visible,
    })
}

fn patch_detail<S: Surface>(patch: &S) -> PatchDetail {
    const STEPS: usize = 4;
    const MIDDLE: usize = STEPS / 2;
    const LINES: [usize; 3] = [0, MIDDLE, STEPS];
    /// `LOD_OFF` of the shaders.
    const OFF: f32 = 2.467_401;
    let mut points = [[Vec3::ZERO; STEPS + 1]; STEPS + 1];
    let mut normal = Vec3::ZERO;
    for (ring, points) in points.iter_mut().enumerate() {
        let u = ring as f32 / STEPS as f32;
        let row = patch.row(u);
        for (side, point) in points.iter_mut().enumerate() {
            // The others are on none of the lines.
            if LINES.contains(&ring) || LINES.contains(&side) {
                let (position, faces) = patch.at(&row, u, side as f32 / STEPS as f32);
                *point = position;
                if (ring, side) == (MIDDLE, MIDDLE) {
                    normal = faces;
                }
            }
        }
    }
    let lines = [
        LINES.map(|side| points.map(|ring| ring[side])),
        LINES.map(|ring| points[ring]),
    ];
    let lengths = lines.map(|lines| {
        lines.map(|line| -> f32 { line.windows(2).map(|step| step[0].distance(step[1])).sum() })
    });
    let ways = [0, 1].map(|way| {
        // Close to what the shaders take for closed or for a point
        // counts as well: they may round the other way. A line which is a point
        // is closed too, but needs no steps for it.
        let longest = lengths[way].into_iter().fold(0.0, f32::max);
        let closed = (lines[way].iter().zip(lengths[way])).any(|(line, length)| {
            length > 1e-3 * longest && line[0].distance(line[STEPS]) < 1e-2 * length
        });
        // Where the edges the other way are points, one step goes from
        // point to point and covers nothing.
        let across = lengths[1 - way];
        let pointed = across[0].max(across[2]) <= 1e-2 * across[1];
        let least = match (closed, pointed) {
            (true, _) => 4,
            (false, true) => 2,
            (false, false) => 1,
        };
        let mut bend = 0.0f32;
        for line in lines[way] {
            let at = |at: usize| (line[at - 1] - 2.0 * line[at] + line[at + 1]).length();
            // As `lod_most_bend`.
            for pair in [at(1), at(2), at(3)].windows(2) {
                let ends = [2.0 * pair[0] - pair[1], 2.0 * pair[1] - pair[0]];
                bend = bend.max(OFF * ends[0].max(ends[1]));
            }
        }
        // `max` would drop what is not a number.
        let lengths: f32 = lengths[way].iter().sum();
        let bend = if lengths.is_finite() { bend } else { lengths };
        (least, bend)
    });
    let twist = [(0, 0), (0, 2), (2, 0), (2, 2)].map(|(ring, side)| {
        let (a, b) = (points[ring][side], points[ring][side + 2]);
        let (c, d) = (points[ring + 2][side], points[ring + 2][side + 2]);
        (a - b - c + d).length()
    });
    let along = points[3][MIDDLE] - points[1][MIDDLE];
    let across = points[MIDDLE][3] - points[MIDDLE][1];
    PatchDetail {
        bend: ways.map(|(_, bend)| bend),
        twist: twist.into_iter().fold(0.0, f32::max),
        longest_line: lengths.map(|lengths| lengths.into_iter().fold(0.0, f32::max)),
        least: ways.map(|(least, _)| least),
        crossed: false,
        // As `lod_mirrored`.
        mirrored: Some(across.cross(along).dot(normal) < 0.0),
        quad: None,
    }
}

/// See [`PatchDetail::crossed`].
fn crossed<S: Surface>(patches: &[S]) -> bool {
    // Both ends and the middle of each edge.
    let edges = |ends: [[(f32, f32); 3]; 2]| -> Vec<[Vec3; 3]> {
        let edge =
            |patch: &S, at: [(f32, f32); 3]| at.map(|(u, v)| patch.at(&patch.row(u), u, v).0);
        let edges = patches
            .iter()
            .flat_map(|patch| ends.map(|at| edge(patch, at)));
        // One which is a point meets the others with any steps.
        edges
            .filter(|[a, middle, b]| a.distance(*middle) + middle.distance(*b) > 0.0)
            .collect()
    };
    let along = edges([0.0, 1.0].map(|v| [0.0, 0.5, 1.0].map(|u| (u, v))));
    let across = edges([0.0, 1.0].map(|u| [0.0, 0.5, 1.0].map(|v| (u, v))));
    along.iter().any(|[a, middle, b]| {
        let near = 1e-3 * (a.distance(*middle) + middle.distance(*b));
        across.iter().any(|[c, other, d]| {
            let meets = |x: &Vec3, y: &Vec3| x.distance(*y) <= near;
            meets(middle, other) && (meets(a, c) && meets(b, d) || meets(a, d) && meets(b, c))
        })
    })
}

/// How far the triangles of a mesh may be from the surface it is made of,
/// unless told otherwise.
pub const TOLERANCE: f32 = 0.001;

/// No more steps than these along or across a patch, however small the
/// tolerance.
pub const MAX_STEPS: usize = 128;

generic_node! {
    /// A triangle mesh of a surface, as fine as it has to be for no triangle to
    /// be further than `tolerance` from the surface.
    ///
    /// Surfaces are drawn as they are, so this is only needed where triangles
    /// are, like for an export. Each group of patches is a surface of its own,
    /// and all of its patches get the same detail so that where they meet their
    /// edges line up.
    pub static MESH = "surface.mesh" {
        label: "Mesh Surface",
        category: "Surface",
        inputs {
            /// The surfaces to mesh.
            port GenericPort::implementing("surface", SURFACE).grouped(), "Surfaces";
            /// How far a triangle may be from the surface at most. Smaller makes more triangles.
            port GenericPort::exact::<f32>("tolerance")
                .with_default(&[TOLERANCE])
                .one();
        }
        outputs {
            /// A point for each corner of the triangles.
            port GenericPort::exact::<Vec3>("positions");
            /// The normal of the surface at each point.
            port GenericPort::exact::<Vec3>("normals");
            /// Where each point is on the surface, `u` along it and `v` across.
            port GenericPort::exact::<Vec2>("uvs"), "UVs";
            /// Three points for each triangle, counter-clockwise seen from outside.
            port GenericPort::exact::<u32>("indices");
        }
    }
}

/// The outputs of [`MESH`] of `surface`, under the names of its ports. What
/// a host calls which needs triangles of a surface.
pub fn mesh(
    builder: &mut ProgramBuilder,
    registry: &NodeRegistry,
    surface: SlotId,
    tolerance: SlotId,
) -> Result<Vec<(&'static str, SlotId)>, BuildError> {
    let slots = builder.generic(registry, &MESH, &[surface, tolerance])?;
    Ok(MESH
        .outputs
        .iter()
        .map(|port| port.name)
        .zip(slots)
        .collect())
}

struct Ports<S>(PhantomData<S>);

impl<S: Surface> Ports<S> {
    const INPUTS: &'static [PortDecl] = &MESH.inputs_of::<2>(&[S::INFO]);
}

const OUTPUTS: &[PortDecl] = &[
    PortDecl::new::<Vec3>("positions"),
    PortDecl::new::<Vec3>("normals"),
    PortDecl::new::<Vec2>("uvs"),
    PortDecl::new::<u32>("indices"),
];

/// Makes `S` usable wherever a surface is asked for, by registering the
/// variant of every node that takes one for it.
pub fn register_surface<S: Surface>(registry: &mut NodeRegistry) {
    let node = variant(&MESH, S::NAME, |id| NodeDef {
        id,
        inputs: Ports::<S>::INPUTS,
        outputs: OUTPUTS,
        version: 2,
        cpu: tessellate::<S>,
        gpu: &[],
    });
    registry.register_variant(&MESH, node);
    registry.hide(MESH.id);
    registry.register_drawable(Drawable {
        ty: S::INFO,
        topology: Topology::Surface,
        wgsl: <S as Surface>::WGSL,
        bounds: bounds::<S>,
        detail: details::<S>,
        split: S::SPLIT,
        meters: S::METERS,
        scatter: None,
        placed: false,
    });
}

/// How many steps along `u` and across `v` the patches of a surface need
/// for the mesh to be no further than `tolerance` from it.
///
/// Every patch is looked at in [`PROBES`] steps both ways. How far the
/// middle of a step is from the straight line between its ends says how
/// much the surface bends there. That distance shrinks with the square
/// of the step, which tells how short the steps have to be. It is only
/// as good as the probes, so a bend much smaller than a probe step can go
/// unseen.
pub fn detail<S: Surface>(patches: &[S], tolerance: f32) -> (usize, usize) {
    detail_on(&Inline, patches, tolerance)
}

/// [`detail`] with the patches split up over `tasks`.
pub fn detail_on<S: Surface>(
    tasks: &dyn TaskPool,
    patches: &[S],
    tolerance: f32,
) -> (usize, usize) {
    // The largest sag along and across of every patch. The largest is the
    // same in any order. The ends of a step are on the lines of the grid,
    // its middle is halfway between two.
    const HALVES: usize = 2 * PROBES;
    let at = |half: usize| half as f32 / HALVES as f32;
    let probes = (PROBES + 1) * HALVES * 2;
    let runs = parallel::even(
        patches.len(),
        parallel::chunks(
            tasks,
            patches.len(),
            patches.len() * probes,
            ElementCost::Evaluate,
        ),
    );
    let largest = parallel::run(tasks, runs, |run| {
        patches[run]
            .iter()
            .fold((0.0f32, 0.0f32), |largest, patch| {
                let rows: [_; HALVES + 1] = std::array::from_fn(|half| patch.row(at(half)));
                let point = |u: usize, v: usize| patch.at(&rows[u], at(u), at(v)).0;
                let (mut along, mut across) = largest;
                for line in (0..=HALVES).step_by(2) {
                    along = along.max(sag(|half| point(half, line)));
                    across = across.max(sag(|half| point(line, half)));
                }
                (along, across)
            })
    });
    let (along, across) = largest
        .into_iter()
        .fold((0.0f32, 0.0f32), |a, b| (a.0.max(b.0), a.1.max(b.1)));
    // Where the surface bends both ways, the middle of a quad is off by
    // both, so each way gets half of it.
    let tolerance = (tolerance * 0.5).max(f32::EPSILON);
    let steps = |sag: f32| {
        let steps = (PROBES as f32 * (sag / tolerance).sqrt()).ceil();
        (steps as usize).clamp(1, MAX_STEPS)
    };
    (steps(along), steps(across))
}

/// How far the middle of any of the [`PROBES`] steps along a line is off the
/// straight one between its ends, from the points at every half step.
fn sag(point: impl Fn(usize) -> Vec3) -> f32 {
    let mut from = point(0);
    (0..PROBES).fold(0.0, |largest, step| {
        let (middle, to) = (point(2 * step + 1), point(2 * step + 2));
        let sag = middle.distance((from + to) * 0.5);
        from = to;
        sag.max(largest)
    })
}

/// How many steps [`detail`] looks at a patch in, both ways.
pub const PROBES: usize = 8;

/// One patch as a grid of `rings` by `sides` cells, its vertices numbered
/// from `first` on, written into room for exactly as many.
#[allow(clippy::too_many_arguments)]
fn grid<S: Surface>(
    patch: &S,
    rings: usize,
    sides: usize,
    first: usize,
    positions: &mut [Vec3],
    normals: &mut [Vec3],
    uvs: &mut [Vec2],
    indices: &mut [u32],
) {
    let mut vertex = 0;
    for ring in 0..=rings {
        let u = ring as f32 / rings as f32;
        let row = patch.row(u);
        for side in 0..=sides {
            let v = side as f32 / sides as f32;
            (positions[vertex], normals[vertex]) = patch.at(&row, u, v);
            uvs[vertex] = patch.uv(u, v);
            vertex += 1;
        }
    }
    let mut corners = indices.as_chunks_mut::<6>().0.iter_mut();
    for ring in 0..rings {
        for side in 0..sides {
            let a = (first + ring * (sides + 1) + side) as u32;
            let b = a + 1;
            let c = a + sides as u32 + 1;
            let d = c + 1;
            *corners.next().unwrap() = [a, b, c, b, d, c];
        }
    }
}

/// Every patch becomes a grid of its own. Patches which meet share their
/// positions there but not their vertices, so an edge between two of
/// them stays sharp when their normals differ.
fn tessellate<S: Surface>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let patches = inputs.get::<S>(0);
    let tolerance = inputs.value::<f32>(1);

    // Every patch of a surface has as many vertices, so how many there are
    // in all is known before any is made.
    let surfaces: Vec<_> = inputs
        .groups(0)
        .into_iter()
        .map(|surface| {
            let (rings, sides) = detail_on(inputs.tasks(), &patches[surface.clone()], tolerance);
            (surface, rings, sides)
        })
        .collect();
    let (vertices, corners) =
        surfaces
            .iter()
            .fold((0, 0), |(vertices, corners), (surface, rings, sides)| {
                let patches = surface.len();
                (
                    vertices + patches * (rings + 1) * (sides + 1),
                    corners + patches * rings * sides * 6,
                )
            });

    // Each patch writes its grid right where it is kept.
    let tasks = inputs.tasks();
    let mut positions = outputs.alloc_unset::<Vec3>(0, vertices);
    let mut normals = outputs.alloc_unset::<Vec3>(1, vertices);
    let mut uvs = outputs.alloc_unset::<Vec2>(2, vertices);
    let mut indices = outputs.alloc_unset::<u32>(3, corners);
    let mut first = 0;
    for (surface, rings, sides) in surfaces {
        let per_patch = (rings + 1) * (sides + 1);
        let per_patch_corners = rings * sides * 6;
        let count = surface.len();
        let (p, rest) = std::mem::take(&mut positions).split_at_mut(count * per_patch);
        positions = rest;
        let (n, rest) = std::mem::take(&mut normals).split_at_mut(count * per_patch);
        normals = rest;
        let (u, rest) = std::mem::take(&mut uvs).split_at_mut(count * per_patch);
        uvs = rest;
        let (i, rest) = std::mem::take(&mut indices).split_at_mut(count * per_patch_corners);
        indices = rest;
        let runs = parallel::even(
            count,
            parallel::chunks(tasks, count, count * per_patch, ElementCost::Evaluate),
        );
        let lens = |per: usize| runs.iter().map(move |run| run.len() * per);
        let parts: Vec<_> = parallel::cut(p, lens(per_patch))
            .into_iter()
            .zip(parallel::cut(n, lens(per_patch)))
            .zip(parallel::cut(u, lens(per_patch)))
            .zip(parallel::cut(i, lens(per_patch_corners)))
            .zip(runs.iter().cloned())
            .collect();
        let patches = &patches[surface];
        parallel::run(tasks, parts, |((((p, n), u), i), run)| {
            let chunks = p
                .chunks_mut(per_patch)
                .zip(n.chunks_mut(per_patch))
                .zip(u.chunks_mut(per_patch))
                .zip(i.chunks_mut(per_patch_corners));
            for (index, ((((p, n), u), i), patch)) in chunks.zip(&patches[run.clone()]).enumerate()
            {
                let index = run.start + index;
                grid(patch, rings, sides, first + index * per_patch, p, n, u, i)
            }
        });
        first += count * per_patch;
    }
}

#[cfg(test)]
/// How far apart two points close to each other are in meters, for every
/// step of `step` (in `u` and `v`) over a patch, against how far apart
/// they are on it: the worst ratio, which is `1` for an exact length. Only
/// where `keep` says the length is meant to be exact.
pub(crate) fn stretch<S: Surface>(patch: &S, step: Vec2, keep: impl Fn(f32, f32) -> bool) -> f32 {
    let mut worst: f32 = 1.0;
    let steps = 16;
    for i in 0..steps {
        for j in 0..steps {
            let (u, v) = (
                (i as f32 + 0.5) / steps as f32,
                (j as f32 + 0.5) / steps as f32,
            );
            if !keep(u, v) {
                continue;
            }
            let (a, b) = (patch.point(u, v).0, patch.point(u + step.x, v + step.y).0);
            let meters = patch
                .meters(u, v)
                .distance(patch.meters(u + step.x, v + step.y));
            let ratio = meters / a.distance(b);
            worst = if (ratio - 1.0).abs() > (worst - 1.0).abs() {
                ratio
            } else {
                worst
            };
        }
    }
    worst
}
