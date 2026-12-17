//! Points spread over shapes: on their outline, and later in their inside
//! or along their edges.
//!
//! Every point that can exist has an identity of its own, which never
//! depends on how many are asked for: each element of a shape is a box of
//! its parameters, cut into a base grid of cells which are halved again
//! and again, a tree. Every cell of the tree holds at most one candidate,
//! and everything random about it comes from a hash of where it is in the
//! tree. Asking for more points goes deeper into the tree, so the points
//! there were stay exactly where they were, and more join them.
//!
//! This is the reference: what the GPU computes has to match it.

use std::ops::Range;

use glam::Vec3;

use crate::{
    curve::{
        EvaluatedFrame, SweptPatch, TubePatch,
        nurbs::{CubicNurbsSegmentCache, MovingFrame},
    },
    nurbs_surface::NurbsPatch,
    primitive::dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    surface::Surface,
};
use bytemuck::{Pod, Zeroable};
use oneiroi_core::types::{DataType, Field, FieldType, Layout, Scalar};

mod nodes;
#[cfg(test)]
mod tests;

pub use nodes::{DISTRIBUTABLE, DISTRIBUTE, Scattered, register, scattered_type};
#[cfg(feature = "meta")]
pub use nodes::{DISTRIBUTABLE_META, DISTRIBUTE_META, describe};

/// Which part of a shape points are spread over.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Domain {
    /// What bounds it: a curve itself, the surface of a solid.
    Outline = 0,
    /// What it bounds: the region inside a closed curve, the solid inside
    /// a closed surface.
    Inside = 1,
    /// The edges of a surface where it folds or ends, like the twelve of a
    /// box.
    Edges = 2,
}

impl Domain {
    /// What a stored word is, the same as [`Domain::from_choice`].
    pub fn from_word(word: u32) -> Self {
        Self::from_choice(word as usize)
    }

    pub const CHOICES: &[&str] = &["outline", "inside", "edges"];

    /// The domain of choice `index`. Anything beyond the last is the last,
    /// as in the shader.
    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Outline,
            1 => Self::Inside,
            _ => Self::Edges,
        }
    }
}

/// Where in its cell a candidate is.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strategy {
    /// Anywhere, as likely in one place as in another of the same size.
    Random = 0,
    /// On a lattice which gets finer with every level of the tree, the
    /// points of a coarser one staying where they are.
    Grid = 1,
    /// On the lattice, but moved off it by up to `jitter` of half a step.
    GridRandom = 2,
}

impl Strategy {
    /// What a stored word is, the same as [`Strategy::from_choice`].
    pub fn from_word(word: u32) -> Self {
        Self::from_choice(word as usize)
    }

    pub const CHOICES: &[&str] = &["random", "grid", "grid_random"];

    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Random,
            1 => Self::Grid,
            _ => Self::GridRandom,
        }
    }
}

/// How large the cells of the base grid of an element are.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Spacing {
    /// About as long in the world one way as the other: an element twice
    /// as long as it is wide gets two cells along.
    Even = 0,
    /// A single cell, whatever its size: the lattice follows its
    /// parameters as a texture would.
    FollowSurface = 1,
}

impl Spacing {
    pub const CHOICES: &[&str] = &["even", "follow_surface"];

    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Even,
            _ => Self::FollowSurface,
        }
    }
}

/// A shape points can be spread over: each element a box of parameters of
/// one to three dimensions for every [`Domain`] it has.
pub trait Distributable: DataType + Send + Sync {
    /// The name of [`Distributed`] of it, `distribution<name>` by
    /// convention, its WGSL struct, and the WGSL struct of [`Scattered`]
    /// of it.
    const DISTRIBUTION: (&'static str, &'static str, &'static str);

    /// How many parameters `domain` has, or `None` without it.
    fn dims(domain: Domain) -> Option<u32>;

    /// The frame at `p` of `domain`, each parameter of it in `0..=1`; those
    /// beyond [`Distributable::dims`] are ignored. The normal points out of
    /// a surface, the tangent along the first parameter.
    fn frame(&self, domain: Domain, p: Vec3) -> MovingFrame;
}

/// The frame of a surface at `u` and `v`: its normal, the tangent along
/// `u`, found from the neighbouring points.
fn surface_frame<S: Surface>(patch: &S, u: f32, v: f32) -> MovingFrame {
    let (position, normal) = patch.point(u, v);
    let (low, high) = ((u - STEP).max(0.0), (u + STEP).min(1.0));
    let along = patch.point(high, v).0 - patch.point(low, v).0;
    let normal = normal.normalize_or_zero();
    // Along `u` without what of it leans into the normal.
    let tangent = (along - normal * along.dot(normal)).normalize_or_zero();
    MovingFrame {
        position,
        tangent,
        normal,
        binormal: normal.cross(tangent),
    }
}

macro_rules! surfaces {
    ($($ty:ty: $name:literal, $wgsl:literal, $scattered:literal);* $(;)?) => {$(
        impl Distributable for $ty {
            const DISTRIBUTION: (&'static str, &'static str, &'static str) = ($name, $wgsl, $scattered);

            fn dims(domain: Domain) -> Option<u32> {
                match domain {
                    Domain::Outline => Some(2),
                    Domain::Inside | Domain::Edges => None,
                }
            }

            fn frame(&self, _domain: Domain, p: Vec3) -> MovingFrame {
                surface_frame(self, p.x, p.y)
            }
        }
    )*};
}

surfaces!(
    Sphere: "distribution<sphere>", "DistributedSphere", "ScatteredSphere";
    Torus: "distribution<torus>", "DistributedTorus", "ScatteredTorus";
    Cylinder: "distribution<cylinder>", "DistributedCylinder", "ScatteredCylinder";
    Cone: "distribution<cone>", "DistributedCone", "ScatteredCone";
    Disk: "distribution<disk>", "DistributedDisk", "ScatteredDisk";
    Plane: "distribution<plane>", "DistributedPlane", "ScatteredPlane";
    NurbsPatch: "distribution<nurbs_patch>", "DistributedNurbsPatch", "ScatteredNurbsPatch";
    TubePatch: "distribution<tube_patch>", "DistributedTubePatch", "ScatteredTubePatch";
    SweptPatch: "distribution<swept_patch>", "DistributedSweptPatch", "ScatteredSweptPatch";
);

/// A segment of a curve: its outline is itself, its parameter `u`.
impl Distributable for CubicNurbsSegmentCache {
    const DISTRIBUTION: (&'static str, &'static str, &'static str) =
        ("distribution<curve>", "DistributedCurve", "ScatteredCurve");

    fn dims(domain: Domain) -> Option<u32> {
        match domain {
            Domain::Outline => Some(1),
            Domain::Inside | Domain::Edges => None,
        }
    }

    fn frame(&self, _domain: Domain, p: Vec3) -> MovingFrame {
        CubicNurbsSegmentCache::frame(self, p.x)
    }
}

/// The step of the differences which find how a shape stretches.
const STEP: f32 = 1e-3;

/// The deepest the tree under a cell of the base grid goes. The base grid
/// keeps it shallow; this only bounds what a wrong input can ask for.
pub const MAX_LEVEL: u32 = 16;

/// How many cells the base grid of an element has at most along each of
/// its parameters.
pub const MAX_BASE: u32 = 256;

/// How a shape is spread with points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub domain: Domain,
    pub strategy: Strategy,
    pub spacing: Spacing,
    /// Points per unit of length, area or volume, by the dimension of the
    /// domain.
    pub density: f32,
    pub seed: u32,
    /// How far [`Strategy::GridRandom`] moves a point off the lattice,
    /// from `0` to `1` of half a step.
    pub jitter: f32,
}

/// Where a point is in the tree of its shape, all that its hash is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PointId {
    /// The group of the shape, and the element within it: a point does not
    /// change when elements of other groups come or go.
    pub group: u32,
    pub element: u32,
    pub base: [u32; 3],
    pub level: u32,
    pub cell: [u32; 3],
}

impl PointId {
    /// The hash of the point, of which everything random about it comes.
    pub fn hash(&self, seed: u32) -> u32 {
        hash(&[
            seed,
            self.group,
            self.element,
            self.base[0],
            self.base[1],
            self.base[2],
            self.level,
            self.cell[0],
            self.cell[1],
            self.cell[2],
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub id: PointId,
    pub frame: EvaluatedFrame,
}

/// How points are spread over one element, worked out once for it: who it
/// is, how it is spread, and what was measured of it. Everything a point
/// needs besides the element itself, so points can be made of it again
/// and again, every frame and every view, without measuring anything.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Recipe {
    /// The group of the shape, and which element of the group it is.
    pub group: u32,
    pub element: u32,
    pub seed: u32,
    /// A [`Strategy`], see [`Recipe::strategy`].
    pub strategy: u32,
    /// A [`Domain`], see [`Recipe::domain`].
    pub domain: u32,
    pub jitter: f32,
    /// Points per unit of the measure, as asked for.
    pub density: f32,
    /// What [`measure`] found: the size, and the most it stretches.
    pub size: f32,
    pub stretch: f32,
    /// How many cells the base grid has along each parameter.
    pub base: [u32; 3],
    /// How deep the tree goes, and how much of its deepest level is kept.
    /// Nothing is kept of an element without points: a `fraction` of
    /// zero at level zero.
    pub deepest: u32,
    pub fraction: f32,
}

impl Recipe {
    pub fn strategy(&self) -> Strategy {
        Strategy::from_word(self.strategy)
    }

    pub fn domain(&self) -> Domain {
        Domain::from_word(self.domain)
    }

    /// How many cells the base grid has in all, of `dims` parameters.
    pub fn cells(&self, dims: u32) -> u32 {
        self.base[..dims as usize].iter().product()
    }
}

impl DataType for Recipe {
    type ConfigurationOptions = ();

    const NAME: &'static str = "distribute_recipe";
    const WGSL: &'static str = "DistributeRecipe";
    const SCALAR: Scalar = Scalar::U32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("group", FieldType::U32),
        Field::new("element", FieldType::U32),
        Field::new("seed", FieldType::U32),
        Field::new("strategy", FieldType::U32),
        Field::new("domain", FieldType::U32),
        Field::new("jitter", FieldType::F32),
        Field::new("density", FieldType::F32),
        Field::new("size", FieldType::F32),
        Field::new("stretch", FieldType::F32),
        Field::new("base_x", FieldType::U32),
        Field::new("base_y", FieldType::U32),
        Field::new("base_z", FieldType::U32),
        Field::new("deepest", FieldType::U32),
        Field::new("fraction", FieldType::F32),
    ]);
}

/// An element of a shape with its [`Recipe`]: what Distribute Points
/// gives. The points themselves are never stored; whoever needs them
/// makes them of this, as many as it needs, where it needs them. The
/// shape is copied in, so nothing else has to come along.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Distributed<D> {
    pub source: D,
    pub recipe: Recipe,
}

// SAFETY: a `DataType` is made of whole words and aligned like them, and
// so is a `Recipe`: there is no padding between or after them, and any
// words are a valid value of both.
unsafe impl<D: DataType> Zeroable for Distributed<D> {}
unsafe impl<D: DataType> Pod for Distributed<D> {}

impl<D: Distributable> DataType for Distributed<D> {
    type ConfigurationOptions = ();

    const NAME: &'static str = D::DISTRIBUTION.0;
    const WGSL: &'static str = D::DISTRIBUTION.1;
    const SCALAR: Scalar = D::SCALAR;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("source", D::INFO),
        Field::nested("recipe", Recipe::INFO),
    ]);
    const PARTS: bool = D::PARTS;
}

/// A hash which scatters neighbouring numbers far apart (PCG). The same as
/// `lod_hash` in the shaders.
pub fn pcg(value: u32) -> u32 {
    let state = value.wrapping_mul(747796405).wrapping_add(2891336453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277803737);
    (word >> 22) ^ word
}

/// All of `words` hashed into one.
pub fn hash(words: &[u32]) -> u32 {
    words
        .iter()
        .fold(0x9e37_79b9, |hash, word| pcg(hash ^ word))
}

/// `hash` as a number in `0..1`, exactly the same in `f32` everywhere: 24
/// bits of it.
pub fn unit(hash: u32) -> f32 {
    (hash >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// What is measured of an element before points are spread over it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measure {
    /// Its length, area or volume.
    pub size: f32,
    /// The most it stretches anywhere: how much length, area or volume a
    /// unit of its parameters becomes, with some room to spare.
    pub stretch: f32,
    /// Its length in the world along each parameter.
    pub extent: Vec3,
}

/// How much length, area or volume `dims` parameters become at `p`.
fn stretch<D: Distributable>(element: &D, domain: Domain, dims: u32, p: Vec3) -> f32 {
    let derivative = |axis: usize| {
        let mut low = p;
        let mut high = p;
        low[axis] = (p[axis] - STEP).max(0.0);
        high[axis] = (p[axis] + STEP).min(1.0);
        let span = high[axis] - low[axis];
        (element.frame(domain, high).position - element.frame(domain, low).position) / span
    };
    match dims {
        1 => derivative(0).length(),
        2 => derivative(0).cross(derivative(1)).length(),
        _ => derivative(0).cross(derivative(1)).dot(derivative(2)).abs(),
    }
}

/// Three-point Gauss-Legendre on `0..1`: places and weights.
const GAUSS: [(f32, f32); 3] = [
    (0.112_701_67, 5.0 / 18.0),
    (0.5, 8.0 / 18.0),
    (0.887_298_33, 5.0 / 18.0),
];

/// How many pieces each parameter is cut into to measure an element.
const PIECES: usize = 4;

/// Measures `element`: how large it is, from Gauss-Legendre on a few
/// pieces of every parameter, and the most it stretches at those places.
pub fn measure<D: Distributable>(element: &D, domain: Domain, dims: u32) -> Measure {
    let per_axis = PIECES * GAUSS.len();
    let places = |index: usize| {
        let (piece, gauss) = (index / GAUSS.len(), index % GAUSS.len());
        let (at, weight) = GAUSS[gauss];
        ((piece as f32 + at) / PIECES as f32, weight / PIECES as f32)
    };
    let mut size = 0.0;
    let mut most = 0.0f32;
    let count = per_axis.pow(dims);
    for index in 0..count {
        let mut p = Vec3::ZERO;
        let mut weight = 1.0;
        let mut rest = index;
        for axis in 0..dims as usize {
            let (at, w) = places(rest % per_axis);
            rest /= per_axis;
            p[axis] = at;
            weight *= w;
        }
        let s = stretch(element, domain, dims, p);
        size += s * weight;
        most = most.max(s);
    }

    // The length along each parameter, through the middle of the others.
    let mut extent = Vec3::ZERO;
    for axis in 0..dims as usize {
        let mut last = None;
        for step in 0..=8 {
            let mut p = Vec3::splat(0.5);
            p[axis] = step as f32 / 8.0;
            let position = element.frame(domain, p).position;
            if let Some(last) = last {
                extent[axis] += position.distance(last);
            }
            last = Some(position);
        }
    }
    Measure {
        size,
        // The samples can miss the most between them.
        stretch: most * 1.1,
        extent,
    }
}

/// How many cells of the base grid an element gets along each parameter.
fn base_cells(measure: &Measure, dims: u32, spacing: Spacing) -> [u32; 3] {
    let mut cells = [1u32; 3];
    if spacing == Spacing::FollowSurface {
        return cells;
    }
    let extent = &measure.extent.to_array()[..dims as usize];
    let shortest = extent.iter().copied().fold(f32::MAX, f32::min);
    if shortest <= 0.0 {
        return cells;
    }
    for (axis, length) in extent.iter().enumerate() {
        // Rounded half up, as the shader does: WGSL rounds half to even.
        cells[axis] = ((length / shortest + 0.5).floor() as u32).clamp(1, MAX_BASE);
    }
    cells
}

/// How deep the tree goes, and how many candidates of its deepest level
/// are kept, for `wanted` candidates in a cell of the base grid.
fn depth(wanted: f32, dims: u32) -> (u32, f32) {
    if wanted <= 1.0 {
        return (0, wanted.max(0.0));
    }
    let children = (1u32 << dims) as f32;
    // Powers of two, exact in `f32` as in the shader.
    let mut level = 1;
    let mut above = 1.0;
    while level < MAX_LEVEL && above * children < wanted {
        level += 1;
        above *= children;
    }
    let fraction = ((wanted - above) / (above * (children - 1.0))).clamp(0.0, 1.0);
    (level, fraction)
}

/// The recipe of `element`, which is element `index` of group `group`:
/// it is measured, and its base grid and tree are worked out.
pub fn plan<D: Distributable>(element: &D, group: u32, index: u32, settings: &Settings) -> Recipe {
    let mut recipe = Recipe {
        group,
        element: index,
        seed: settings.seed,
        strategy: settings.strategy as u32,
        domain: settings.domain as u32,
        jitter: settings.jitter,
        density: settings.density,
        size: 0.0,
        stretch: 0.0,
        base: [1; 3],
        deepest: 0,
        fraction: 0.0,
    };
    let Some(dims) = D::dims(settings.domain) else {
        return recipe;
    };
    let measure = measure(element, settings.domain, dims);
    let base = base_cells(&measure, dims, settings.spacing);
    let cells = base[..dims as usize].iter().product::<u32>() as f32;
    // Random candidates are kept where the shape stretches, so there have
    // to be as many more of them as it stretches at most. The lattice is
    // never thinned, the parameters decide where it is.
    let wanted = match settings.strategy {
        Strategy::Random => settings.density * measure.stretch,
        Strategy::Grid | Strategy::GridRandom => settings.density * measure.size,
    } / cells;
    recipe.size = measure.size;
    recipe.stretch = measure.stretch;
    recipe.base = base;
    if wanted > 0.0 && measure.size > 0.0 {
        (recipe.deepest, recipe.fraction) = depth(wanted, dims);
    }
    recipe
}

/// The recipe of every element of `elements`, which are in `groups`.
pub fn plan_all<D: Distributable>(
    elements: &[D],
    groups: &[Range<usize>],
    settings: &Settings,
) -> Vec<Recipe> {
    let mut recipes = Vec::with_capacity(elements.len());
    for (group, range) in groups.iter().enumerate() {
        for (element, index) in range.clone().enumerate() {
            recipes.push(plan(
                &elements[index],
                group as u32,
                element as u32,
                settings,
            ));
        }
    }
    recipes
}

/// Every point of `elements`, which are in `groups`, spread as `settings`
/// say. Points are ordered by element, then by level, then by cell.
pub fn distribute<D: Distributable>(
    elements: &[D],
    groups: &[Range<usize>],
    settings: &Settings,
) -> Vec<Point> {
    let mut points = Vec::new();
    for (group, range) in groups.iter().enumerate() {
        for (element, index) in range.clone().enumerate() {
            let element = Distributed {
                source: elements[index],
                recipe: plan(&elements[index], group as u32, element as u32, settings),
            };
            spread(&element, &mut points);
        }
    }
    points
}

/// Every point of one element, as its recipe says.
pub fn spread<D: Distributable>(element: &Distributed<D>, points: &mut Vec<Point>) {
    let recipe = &element.recipe;
    let domain = recipe.domain();
    let Some(dims) = D::dims(domain) else {
        return;
    };
    let source = &element.source;
    let base = recipe.base;
    let area_test = recipe.strategy() == Strategy::Random;
    for b in 0..recipe.cells(dims) {
        let mut base_cell = [0u32; 3];
        let mut rest = b;
        for axis in 0..dims as usize {
            base_cell[axis] = rest % base[axis];
            rest /= base[axis];
        }
        for level in 0..=recipe.deepest {
            let side = 1u32 << level;
            for c in 0..side.pow(dims) {
                let mut cell = [0u32; 3];
                let mut rest = c;
                for axis in 0..dims as usize {
                    cell[axis] = rest % side;
                    rest /= side;
                }
                // The first child of a cell has the place of its parent.
                if level > 0 && cell[..dims as usize].iter().all(|c| c & 1 == 0) {
                    continue;
                }
                let id = PointId {
                    group: recipe.group,
                    element: recipe.element,
                    base: base_cell,
                    level,
                    cell,
                };
                let h = id.hash(recipe.seed);
                if level == recipe.deepest && unit(pcg(h ^ 1)) >= recipe.fraction {
                    continue;
                }
                let local = place(cell, level, dims, h, recipe);
                let mut p = Vec3::ZERO;
                for axis in 0..dims as usize {
                    p[axis] = ((base_cell[axis] as f32 + local[axis]) / base[axis] as f32)
                        .clamp(0.0, 1.0);
                }
                if area_test {
                    let s = stretch(source, domain, dims, p);
                    if unit(pcg(h ^ 5)) * recipe.stretch >= s {
                        continue;
                    }
                }
                points.push(Point {
                    id,
                    frame: source.frame(domain, p).into(),
                });
            }
        }
    }
}

/// Where in its cell of the base grid, in `0..1` along each parameter, the
/// candidate of `cell` at `level` is.
fn place(cell: [u32; 3], level: u32, dims: u32, hash: u32, recipe: &Recipe) -> Vec3 {
    let size = 1.0 / (1u32 << level) as f32;
    let mut local = Vec3::ZERO;
    for axis in 0..dims as usize {
        let corner = cell[axis] as f32 * size;
        let random = unit(pcg(hash ^ (2 + axis as u32)));
        local[axis] = match recipe.strategy() {
            // Anywhere in the parent: every parent holds the candidates of
            // all but its first child, so each level covers it evenly.
            Strategy::Random => match level {
                0 => random,
                _ => (cell[axis] >> 1) as f32 * size * 2.0 + random * size * 2.0,
            },
            Strategy::Grid => corner,
            Strategy::GridRandom => corner + (random - 0.5) * recipe.jitter.clamp(0.0, 1.0) * size,
        };
    }
    local
}

/// Where a point is, for tests.
#[cfg(test)]
pub(crate) fn position(point: &Point) -> Vec3 {
    MovingFrame::from(point.frame).position
}
