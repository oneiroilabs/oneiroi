//! What points spread over shapes are kept as: how they are spread over
//! each element, see `distribute` of oneiroi-nodes, which makes it, and
//! the shaders which make the points of it.

use bytemuck::{Pod, Zeroable};

use super::{DataType, Field, FieldType, Layout, Scalar};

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
    pub const WGSL: &str = crate::wgsl_words!(Domain {
        Outline,
        Inside,
        Edges
    });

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
    pub const WGSL: &str = crate::wgsl_words!(Strategy {
        Random,
        Grid,
        GridRandom
    });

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
    pub const WGSL: &str = crate::wgsl_words!(Spacing {
        Even,
        FollowSurface
    });

    pub const CHOICES: &[&str] = &["even", "follow_surface"];

    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Even,
            _ => Self::FollowSurface,
        }
    }
}

/// How points are spread over one element, worked out once for it: who it
/// is, how it is spread, and what was measured of it. Everything a point
/// needs besides the element itself, so points can be made of it again
/// and again, every frame and every view, without measuring anything.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct DistributeRecipe {
    /// The group of the shape, and which element of the group it is.
    pub group: u32,
    pub element: u32,
    pub seed: u32,
    /// A [`Strategy`], see [`DistributeRecipe::strategy`].
    pub strategy: u32,
    /// A [`Domain`], see [`DistributeRecipe::domain`].
    pub domain: u32,
    pub jitter: f32,
    /// Points per unit of the measure, as asked for.
    pub density: f32,
    /// What `measure` of oneiroi-nodes found: the size, and the most it stretches.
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

impl DistributeRecipe {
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

    /// How many points there may be, of `dims` parameters: hardly ever more, as each of
    /// the deepest level is there by chance.
    pub fn most_points(&self, dims: u32) -> u64 {
        // A level has all places of the one above and as many again for each other child.
        let above = match self.deepest {
            0 => 0.0,
            level => 2f64.powi((dims * (level - 1)) as i32),
        };
        let deepest = 2f64.powi((dims * self.deepest) as i32) - above;
        let cells = f64::from(self.cells(dims));
        let by_chance = cells * deepest * f64::from(self.fraction);
        // Six standard deviations of so many throws, and some for very few.
        (cells * above + by_chance + 6.0 * by_chance.sqrt()).ceil() as u64 + 8
    }
}

impl DataType for DistributeRecipe {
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
