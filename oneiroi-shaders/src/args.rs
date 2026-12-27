//! The uniforms of the draw shaders, as the backends which bind them
//! lay them out.

use std::sync::LazyLock;

use super::{MAX_DETAIL_LEVEL, PIECE_GRIDS};

/// The uniform of a [`DrawShader`](super::DrawShader).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct DrawArgs {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    /// Points from what is drawn towards the light.
    pub light: [f32; 4],
    pub color: [f32; 4],
    /// From where what is drawn is itself into the world, the three rows
    /// of an affine transform: what a material sees and is lit by. The
    /// camera of `view_projection` sees it before that.
    pub world: [[f32; 4]; 3],
    /// The word the first element starts at in the page.
    pub offset: u32,
    /// Steps along every element.
    pub rings: u32,
    /// Steps across every patch of a surface.
    pub sides: u32,
    pub _padding: u32,
}

/// The uniform of a draw shader of references, at binding 5.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ReferenceArgs {
    /// The grids of steps small references are drawn with, see [`Grids`](super::Grids): steps
    /// along in the lower half, across in the upper one. Zeros if there are none.
    pub grids: [u32; MOST_GRIDS],
    /// Not zero if triangles of those go around the other way than their grid.
    pub grids_mirrored: u32,
    pub rows_offset: u32,
    pub rows: u32,
    pub groups_offset: u32,
    pub groups: u32,
    /// How many elements the shape has.
    pub elements: u32,
    /// How many elements its longest group has.
    pub slots: u32,
    /// How far from its origin the shape reaches at scale 1.
    pub reach: f32,
    /// [`SingleStep::error`](oneiroi_core::node::SingleStep::error) of the shape,
    /// or less than 0 if it has none: references which are close enough with
    /// a single step for every patch, or too small for more, are drawn like
    /// that, without looking at any.
    pub single_step_error: f32,
    /// [`SingleStep::longest_line`](oneiroi_core::node::SingleStep::longest_line)
    /// of the shape.
    pub longest_line: f32,
    /// Not zero if [`ReferenceRow::first`] is the number of the reference, instead of
    /// where its row is: rows a view made for itself, see [`scatter`], are in
    /// another order every frame.
    ///
    /// [`scatter`]: fn@super::scatter
    /// [`ReferenceRow::first`]: oneiroi_core::types::ReferenceRow::first
    pub numbered: u32,
    /// For [placed](oneiroi_core::node::Drawable::placed) values, the words the
    /// [`Place`]s and the [`PlacedValue`]s start at in the page of the groups, and
    /// how many references there is room for at each place. The groups are then the
    /// words each starts and ends at.
    ///
    /// For references which are kept as places of a block, see
    /// [`ReferenceTotal::places`](oneiroi_core::types::ReferenceTotal::places), the word the first
    /// place starts at in the page of the rows, and how many rows the block at
    /// `rows_offset` has: 0 if every reference has a row.
    pub places_offset: u32,
    pub values_offset: u32,
    pub rows_each: u32,
    /// Not zero if every group has as many elements as the longest.
    pub full: u32,
    /// [`share_of`] `rows_each`.
    pub share: f32,
    /// Not zero if the first of the grids is a single quad for each reference instead, see
    /// [`ShapeQuad`](oneiroi_core::node::ShapeQuad).
    pub quads: u32,
    /// Not zero if the back of the shape is not drawn, for those quads.
    pub one_sided: u32,
    /// Not zero if references which are enlarged are to stay in the planes of their surfaces, see
    /// `settle.wgsl`: only for what is drawn in [pieces](super::draw_pieces).
    pub settles: u32,
    pub _padding: u32,
    /// Where it is looked at from, see [`eye_of`](crate::eye_of).
    pub eye: [f32; 4],
    /// The middle of the shape, which stays where it is when a reference is enlarged to stand
    /// for others: `w` is not used. Its origin for shapes of several groups.
    pub middle: [f32; 4],
}

/// Where one of the [placed](oneiroi_core::node::Drawable::placed) values is.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Place {
    /// From where it is itself into the world, the three rows of an affine
    /// transform, which may stretch, shear and mirror it.
    pub world: [[f32; 4]; 3],
    /// How much longer that makes anything, at least as much as it does.
    pub growth: f32,
    /// Which of the values it is.
    pub value: u32,
}

impl Place {
    /// How far the axes of a transform may be off right angles, for its size, to
    /// still say how much it stretches.
    const SKEW: f32 = 1e-4;

    /// Of value `value`, which is `world`.
    pub fn new(world: &glam::Affine3A, value: u32) -> Self {
        let matrix = world.matrix3;
        let (x, y, z) = (matrix.x_axis, matrix.y_axis, matrix.z_axis);
        let squared = [x, y, z].map(|axis| axis.length_squared());
        let longest = squared.into_iter().fold(0.0, f32::max);
        let skew = [x.dot(y), y.dot(z), z.dot(x)];
        // Along the axes if they are at right angles, and never more than all of
        // them together.
        let straight = |dot: &f32| dot.abs() <= Self::SKEW * longest;
        let growth = match skew.iter().all(straight) {
            true => longest.sqrt() * (1.0 + Self::SKEW),
            false => squared.iter().sum::<f32>().sqrt(),
        };
        let rows = matrix.transpose();
        let row = |axis: glam::Vec3A, at: f32| [axis.x, axis.y, axis.z, at];
        let at = world.translation;
        Self {
            world: [
                row(rows.x_axis, at.x),
                row(rows.y_axis, at.y),
                row(rows.z_axis, at.z),
            ],
            growth,
            value,
        }
    }
}

/// The words of a [`Place`].
pub const PLACE_WORDS: usize = size_of::<Place>() / 4;

/// One of the [placed](oneiroi_core::node::Drawable::placed) values.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PlacedValue {
    /// The word the rows of its references start at, or [`NO_ROWS`](Self::NO_ROWS).
    pub rows: u32,
    /// How many there are: one of a value which is no references.
    pub count: u32,
    /// The number of its first group.
    pub groups: u32,
}

impl PlacedValue {
    /// The [`rows`](Self::rows) of a value which is no references to anything.
    pub const NO_ROWS: u32 = u32::MAX;
}

/// The words of a [`PlacedValue`].
pub const PLACED_VALUE_WORDS: usize = size_of::<PlacedValue>() / 4;

/// How many references with rows next to each other are a cluster: as many as a
/// workgroup of the [culling](super::cull) goes over.
pub const CLUSTER_REFERENCES: u32 = 64;

/// The words the shaders take for a cluster: a sphere around all of its references, the
/// radius of the largest one, and what aligns it.
pub const CLUSTER_WORDS: u64 = 8;

/// The uniform of [`cull`](super::cull).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CullArgs {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    /// How many pixels a unit of the shape may have on screen for each grid of
    /// [`ReferenceArgs::grids`] to be fine enough, from few steps to many. Less than 0
    /// if there are none.
    pub grid_scales: [f32; MOST_GRIDS],
    /// For how many references there is room to look at their patches. All, unless
    /// there are grids to draw the rest with.
    pub most_looked_at: u32,
    /// The list of the finest grid, where the rest goes: only read if there are grids.
    pub finest_list: u32,
    /// The size in pixels of what is drawn into.
    pub viewport: [f32; 2],
    /// References smaller than this many pixels across are not drawn.
    pub min_pixels: f32,
    /// The word the first row starts at in its page, and how many there are.
    pub rows_offset: u32,
    pub rows: u32,
    /// How many places for elements each visible reference gets: see
    /// [`ReferenceArgs::slots`].
    pub slots: u32,
    /// How many vertices a draw without mesh shaders has per element.
    pub vertices: u32,
    /// Of references which are fewer pixels across, only some are drawn, and larger
    /// for it. 0 draws all.
    pub thin_pixels: f32,
    /// See [`ReferenceArgs::places_offset`]: no `rows_each` if nothing is placed.
    pub places_offset: u32,
    pub values_offset: u32,
    pub rows_each: u32,
    pub _padding: [u32; 3],
    pub sight: Sight,
}

/// The uniform of [`cull_blocks`](super::cull_blocks).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BlockArgs {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    pub sight: Sight,
    /// See [`CullArgs::grid_scales`].
    pub grid_scales: [f32; MOST_GRIDS],
    /// See [`CullArgs::most_looked_at`].
    pub most_looked_at: u32,
    /// See [`CullArgs::finest_list`].
    pub finest_list: u32,
    /// The size in pixels of what is drawn into.
    pub viewport: [f32; 2],
    /// References smaller than this many pixels across are not drawn.
    pub min_pixels: f32,
    /// See [`CullArgs::thin_pixels`]: where there is no room, larger ones are thinned out.
    pub thin_pixels: f32,
    /// The word the rows of the block start at in their page, and how many there are.
    pub rows_offset: u32,
    pub rows: u32,
    /// The word the first place starts at in the same page: of those which are in places
    /// themselves the first inner one.
    pub places_offset: u32,
    /// How many references are drawn at most.
    pub room: u32,
    /// See [`CullArgs::slots`] and [`CullArgs::vertices`].
    pub slots: u32,
    pub vertices: u32,
    /// How many units there is room for: the sections of all places, or fewer if those are in
    /// places themselves.
    pub units: u32,
    /// How many clusters the block has: those of the sections are behind them.
    pub clusters: u32,
    /// Of places which are in places themselves, and zero of others: the word the first
    /// outer one starts at, and how many there are.
    pub outer_offset: u32,
    pub outer: u32,
    /// How many inner places there are, how many units those are together, and how many times 64 those are.
    pub inner: u32,
    pub inner_units: u32,
    pub inner_clusters: u32,
    /// Which word of the list the ones which are seen start at, and how many there is room
    /// for.
    pub outer_list: u32,
    pub outer_room: u32,
    /// How many places there is room for in the rows of the view, which those of the block
    /// are behind.
    pub opened: u32,
    /// The word those start at in the table of a view which draws in pieces, see
    /// [`cull_blocks_in_pieces`](super::cull_blocks_in_pieces).
    pub opened_at: u32,
    /// What is in a uniform itself starts at a multiple of 16 bytes.
    pub _padding: u32,
    pub sections: BlockSections,
    pub _rest: [u32; 3],
}

/// [`BlockArgs::outer_offset`] of places which are in no others, for
/// [`cull_blocks_in_pieces`](super::cull_blocks_in_pieces).
pub const NO_OUTER: u32 = u32::MAX;

/// How a block of references is cut into sections, which [`cull_blocks`](super::cull_blocks)
/// looks at first, and in which order the references to one are thinned out.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BlockSections {
    /// How many there are.
    pub count: u32,
    /// How many rows each has, whole [clusters](CLUSTER_REFERENCES). The last ones of the last
    /// section may be beyond the block.
    pub rows: u32,
    /// [`share_of`] `rows`.
    pub share: f32,
    /// Row `i` of a section is reference `i * step % rows` to stay, and reference `i` is row
    /// `i * step_back % rows`.
    pub step: u32,
    pub step_back: u32,
}

impl BlockSections {
    /// A sixteenth of them is a cluster, and that is the least which stays of far ones
    /// as long as there is room. Smaller sections are looked at more often, larger ones
    /// say less of where their references are.
    pub const MOST: u32 = 2048;

    /// The sections of a block of `rows` rows.
    pub fn of(rows: u32) -> Self {
        let count = rows.div_ceil(Self::MOST).max(1);
        let rows = rows
            .div_ceil(count)
            .max(1)
            .next_multiple_of(CLUSTER_REFERENCES);
        let (step, step_back) = STEPS[(rows / CLUSTER_REFERENCES) as usize - 1];
        Self {
            count,
            rows,
            share: share_of(rows),
            step,
            step_back,
        }
    }

    /// How many references a view keeps room for of a block of `rows` rows in `places` places:
    /// at most `most`, but for all where that is less.
    pub fn room(places: u32, rows: u32, most: u32) -> u32 {
        let sections = Self::of(rows);
        let units = u64::from(places) * u64::from(sections.count);
        // As `cs_fit` counts them if none is thinned out, with some room to spare.
        let all = units * u64::from(sections.rows) * 20 / 19 + 1;
        all.min(u64::from(most)) as u32
    }
}

/// [`BlockSections::step`] and [`BlockSections::step_back`] for sections of 1, 2 and more
/// clusters.
static STEPS: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
    let steps = |rows: u32| {
        // Those which stay are `step_back` apart, over and over around the section. How
        // evenly any number of them is spread follows from the quotients Euclid finds of
        // it and `rows`: small ones are best, all 1 for the golden ratio. `None` if some
        // rows never have their turn.
        let worst = |step: u32| {
            let (mut a, mut b, mut worst) = (rows, step, 0);
            while b != 0 {
                worst = worst.max(a / b);
                (a, b) = (b, a % b);
            }
            (a == 1).then_some(worst)
        };
        let step_back = (rows / 2..rows)
            .filter_map(|step| Some((worst(step)?, step)))
            .min()
            .expect("the last one shares no factor")
            .1;
        let step = (1..rows)
            .find(|step| step * step_back % rows == 1)
            .expect("it shares no factor");
        (step, step_back)
    };
    let clusters = 1..=BlockSections::MOST / CLUSTER_REFERENCES;
    clusters
        .map(|clusters| steps(clusters * CLUSTER_REFERENCES))
        .collect()
});

/// How many references to one value a view draws at most, if they are places of a block:
/// where more are seen, they are thinned out earlier. The number is what fits into 16 MiB,
/// with four words for each and the header of the lists. Half of them of the 6 pixels they
/// are thinned out from without that cover a picture of 2560 by 1440 more than twice, so
/// `cs_fit` only takes more where large ones would be missing.
pub const MOST_SEEN: u32 = (1 << 20) - 1;

/// How many sizes [`cull_blocks`](super::cull_blocks) tells apart.
pub const BLOCK_BINS: u32 = 88;

/// How many words of what [`cull_blocks`](super::cull_blocks) keeps between its steps are
/// zero before, and are there besides its list.
pub const BLOCK_CLEARED: u64 = 10 + BLOCK_BINS as u64;

/// How many words the list of [`cull_blocks`](super::cull_blocks) takes for `units` units
/// if `room` references are drawn at most.
pub fn block_list_words(units: u32, room: u32) -> u64 {
    // Fewer than 17 references are no group, but listed one by one.
    let groups = room.div_ceil(CLUSTER_REFERENCES) + units.min(room.div_ceil(17));
    (u64::from(room) + u64::from(units)) * 2 + u64::from(groups) * 3
}

/// What culling asks about every sphere, of the matrix which is the same for all: found
/// once here, since a GPU which has no scalar unit for floats does it for every reference.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Sight {
    /// How long the normals of the planes left, right, below and above are.
    pub sides: [f32; 4],
    /// How long the rows for x, y and w are.
    pub lengths: [f32; 3],
    pub _padding: u32,
}

impl Sight {
    pub fn of(view_projection: glam::Mat4) -> Self {
        let [x, y, w] = [0, 1, 3].map(|row| view_projection.row(row).truncate());
        Self {
            sides: [w + x, w - x, w + y, w - y].map(|plane| plane.length()),
            lengths: [x, y, w].map(|row| row.length()),
            _padding: 0,
        }
    }

    /// Of what casts shadows, whose `around` is [`around_of`] the camera: how far away
    /// something is stands for its depth, and nothing is beside what is seen.
    pub fn around(around: glam::Mat4) -> Self {
        let height = around.row(1).truncate().length();
        // Without perspective nothing is larger for being near.
        let nearer = match around.w_axis.w > 0.0 {
            true => 0.0,
            false => 1.0,
        };
        Self {
            sides: [0.0; 4],
            lengths: [0.0, height, nearer],
            _padding: 0,
        }
    }
}

/// What a shader multiplies the number of a reference with, half a reference further, to find
/// which place of a block of `rows` rows it is in: whole divisions are slow on a GPU.
/// That is exact for up to 2^22 references, more than any page has room for, as both
/// roundings together are off by less than the half. 0 for no rows.
pub fn share_of(rows: u32) -> f32 {
    match rows {
        0 => 0.0,
        rows => 1.0 / rows as f32,
    }
}

/// The uniform of [`scatter`](fn@super::scatter).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ScatterArgs {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    /// See [`CullArgs::grid_scales`].
    pub grid_scales: [f32; MOST_GRIDS],
    /// See [`CullArgs::most_looked_at`].
    pub most_looked_at: u32,
    /// See [`CullArgs::finest_list`].
    pub finest_list: u32,
    /// The size in pixels of what is drawn into.
    pub viewport: [f32; 2],
    pub sight: Sight,
    /// How many pixels apart the points of a tier are where the tier
    /// is gone: a tier grows in while its points come from `fade` to
    /// twice as far apart.
    pub fade: f32,
    /// References smaller than this many pixels across are not drawn.
    pub min_pixels: f32,
    /// The word the first element starts at in its page, and how many
    /// elements there are.
    pub offset: u32,
    pub elements: u32,
    /// How many rows there is room for: a whole number of points, each
    /// with a row for every group of the shape.
    pub capacity: u32,
    /// How many groups the shape put on the points has.
    pub groups: u32,
    /// See [`ReferenceArgs::slots`].
    pub slots: u32,
    /// How many vertices a draw without mesh shaders has per element.
    pub vertices: u32,
    /// How far from its origin the shape reaches at scale 1: the radius of
    /// a sphere around every reference to it, before it is scaled.
    pub reach: f32,
    /// How many items the lists of the work have room for, see
    /// [`SCATTER_CELLS_ARGS`](super::SCATTER_CELLS_ARGS).
    pub cells_capacity: u32,
    pub tiles_capacity: u32,
    pub _padding: u32,
}

/// How many words are in front of the lists of visible references: how many there are
/// of those whose patches are looked at, and with each grid, of which the host
/// with the most has [`PIECE_GRIDS`]. Then two for each reference, its row and how many times
/// its size it is drawn at.
pub const VISIBLE_HEADER: u64 = 1 + PIECE_GRIDS as u64;

/// How many grids there are places for in what the shaders take: two vectors of four.
pub const MOST_GRIDS: usize = 8;

const _: () = assert!(PIECE_GRIDS as usize <= MOST_GRIDS && LOD_GRIDS <= PIECE_GRIDS as u64);

/// How many words [`cull`](super::cull) writes: the arguments of an indirect draw.
pub const CULL_WORDS: u64 = 4;

/// The uniform of a [`LodShader`](super::LodShader).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LodArgs {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    /// Points from what is drawn towards the light.
    pub light: [f32; 4],
    pub color: [f32; 4],
    /// Where the camera is, `w = 1`, or for a camera without perspective
    /// the way back towards it, `w = 0`: see [`eye_of`]. Pieces which
    /// face away from it are not drawn.
    pub eye: [f32; 4],
    /// From where what is drawn is itself into the world, the three rows
    /// of an affine transform: what a material sees and is lit by. The
    /// camera of `view_projection` sees it before that.
    pub world: [[f32; 4]; 3],
    /// The size in pixels of what is drawn into.
    pub viewport: [f32; 2],
    /// How far what is drawn may be off from the surface on screen, in
    /// pixels: more than 0.
    pub error: f32,
    /// The word the first patch starts at in the page.
    pub offset: u32,
    /// Patches never get finer than `2^max_detail_level` steps along a side.
    /// At most [`MAX_DETAIL_LEVEL`].
    pub max_detail_level: u32,
    /// How surfaces are coloured, see [`LodColors`](super::LodColors).
    pub debug: u32,
    /// How many patches there are. For references the culling says how many, and
    /// this is how many the sorted list has room for.
    pub patches: u32,
    /// How many patches can be looked at. Each of those gets a
    /// [record](LOD_RECORD_WORDS), and the pieces it is cut into get records
    /// behind all of those. Where they run out, patches of references are drawn
    /// with a single step, and left out if that is not enough for any of them.
    pub capacity: u32,
    /// How many records there are behind those, for the pieces of patches
    /// which are cut: a patch cut into `n` takes `n - 1` of them. Where
    /// they run out, a patch stays whole.
    pub split_capacity: u32,
    /// Into how many pieces a patch can be cut at most along each side, a
    /// power of two. `1` cuts none.
    pub max_split: u32,
    /// How many slices of patches the slice table has, see [`LOD_SLICE_WORDS`]:
    /// `0` for none, which draws all patches as draw batch 0 with the material
    /// at the start of the constants.
    pub slices: u32,
    /// How many draw batches the patches are sorted into, each drawn on its own
    /// with a pipeline of its own: at least 1, at most [`LOD_MAX_DRAW_BATCHES`].
    /// Each has a block of [`LOD_DRAW_BATCH_WORDS`] in the state.
    pub draw_batches: u32,
    /// Whether the camera [mirrors] what it sees, 1 or 0.
    pub mirrored: u32,
    pub _padding: [u32; 3],
}

/// Whether a camera which sees through `view_projection`, with reversed
/// depth like everything drawn here, mirrors the world: what turns
/// against the clock seen from in front turns with it on screen. One
/// which looks along its own positive z does, a left-handed one, since
/// the world is right-handed.
pub fn mirrors(view_projection: glam::Mat4) -> bool {
    view_projection.determinant() < 0.0
}

/// [`LodArgs::eye`] of a camera which sees through `view_projection`,
/// with reversed depth like everything drawn here: where the camera is,
/// `w = 1`, or for a camera without perspective the way back towards it,
/// `w = 0`. All zeros, which turns nothing away, where `view_projection`
/// sees nothing.
///
/// Both are what the camera maps to the middle of the screen with no
/// distance at all: the eye itself, or the way it looks from, at depth 1,
/// which is nearest.
pub fn eye_of(view_projection: glam::Mat4) -> [f32; 4] {
    let eye = view_projection.inverse() * glam::Vec4::Z;
    if !eye.is_finite() {
        return [0.0; 4];
    }
    let direction = eye.truncate();
    if eye.w.abs() > 1e-6 * direction.length() {
        return (direction / eye.w).extend(1.0).to_array();
    }
    match direction.try_normalize() {
        Some(direction) => direction.extend(0.0).to_array(),
        None => [0.0; 4],
    }
}

/// What the shaders for what casts shadows want as `view_projection`, see
/// [`prepass_around`](super::LodShader::prepass_around) and
/// [`cull_around`](super::cull_around), for a camera which sees `view_projection`: the
/// way from it in the last column, whether it has no perspective behind that, and how
/// large something is on its screen at a distance of 1.
pub fn around_of(view_projection: glam::Mat4) -> glam::Mat4 {
    let height = view_projection.row(1).truncate().length();
    let depth = view_projection.row(3).truncate().length();
    let [x, y, z, perspective] = eye_of(view_projection);
    let (scale, from) = match perspective > 0.0 {
        true => (height / depth, glam::Vec4::new(-x, -y, -z, 0.0)),
        false => (height, glam::Vec4::W),
    };
    let mut around = glam::Mat4::from_scale(glam::Vec3::splat(scale));
    around.w_axis = from;
    around
}

/// How many words a record of the LOD prepass has: the patch, which piece
/// of it, how fine it is drawn (its [`Lod`](super::draw_lod)), and the
/// bucket it is drawn in, `draw_batch * LOD_BUCKETS + bucket`.
pub const LOD_RECORD_WORDS: u64 = 9;

/// The slice table of a view, behind all of its records: for every slice of
/// patches drawn with the same material, ordered by where they start, the
/// first patch and the draw batch it is drawn in. The prepass finds the slice of
/// each patch by a binary search, so a joined value is one view however
/// many materials it has, and every material among them one draw: all of
/// its pixels read the same constants, which a GPU reads best.
pub const LOD_SLICE_WORDS: u64 = 2;

/// The most draw batches a view draws its patches with.
pub const LOD_MAX_DRAW_BATCHES: u32 = 64;

/// How many buckets the patches are sorted into by how fine they are
/// drawn, both ways: every detail level from 0 to [`MAX_DETAIL_LEVEL`] along times
/// every one across. Without mesh shaders each is a draw of its own, all
/// of them handed over at once.
pub const LOD_BUCKETS: u64 = (MAX_DETAIL_LEVEL as u64 + 1) * (MAX_DETAIL_LEVEL as u64 + 1);

// `cs_buckets` takes every bucket in an invocation of its own, all of them
// in one workgroup of 64.
const _: () = assert!(LOD_BUCKETS <= 64);

/// How many grids of steps small references are drawn with as a whole, none of their
/// patches looked at. Each is a draw of its own behind those of the buckets.
pub const LOD_GRIDS: u64 = 3;

/// The most cells such a grid has. Looking at a patch takes a graphics card about
/// as long as drawing 50 triangles, so with many more than that it is better to
/// know that some are not needed.
pub const LOD_GRID_CELLS: u32 = 32;

/// How many draws a view without mesh shaders is.
pub const LOD_DRAWS: u64 = LOD_BUCKETS + LOD_GRIDS;

// The buffer all views which go through the LOD prepass together share, in
// words: how many workgroups each step takes, enough along x and y for the
// largest view, and one along z for each.

/// The workgroups of `cs_split`, which cuts every patch.
pub const LOD_SPLIT_ARGS: u64 = 0;

/// The workgroups of `cs_look`, which looks at every record.
pub const LOD_LOOK_ARGS: u64 = 4;

/// The workgroups of `cs_sort`, which sorts every record into its bucket.
pub const LOD_SORT_ARGS: u64 = 8;

/// How many words the buffer has which the views of a prepass share.
pub const LOD_VIEWS_WORDS: u64 = 12;

// The state the LOD prepass keeps for every draw batch of a view, in words. It is
// the indirect buffer of the draw as well.

/// The mesh shaders which draw the sorted pieces, as indirect arguments.
pub const LOD_MESH_ARGS: u64 = 0;

/// An indirect indexed draw for every bucket and then every grid,
/// [`LOD_DRAW_WORDS`] each.
pub const LOD_DRAW_ARGS: u64 = 4;

/// How long the arguments of an indexed draw are.
pub const LOD_DRAW_WORDS: u64 = 5;

/// How many of the extra records for pieces of cut patches are taken.
pub const LOD_SPLIT_TAKEN: u64 = LOD_DRAW_ARGS + LOD_DRAW_WORDS * LOD_DRAWS;

/// How many triangles all pieces drawn have together.
pub const LOD_TRIANGLES: u64 = LOD_SPLIT_TAKEN + 1;

/// How many pieces are drawn.
pub const LOD_TOTAL: u64 = LOD_SPLIT_TAKEN + 2;

/// How many triangles the pieces which face away from the camera would have.
pub const LOD_TURNED_AWAY: u64 = LOD_SPLIT_TAKEN + 3;

/// How many pieces had points evaluated to find how fine they are drawn. The
/// others were known to be too small for more than one step.
pub const LOD_LOOKED: u64 = LOD_SPLIT_TAKEN + 4;

/// How many patches asked for a record.
pub const LOD_PATCHES_TAKEN: u64 = LOD_SPLIT_TAKEN + 5;

/// How many pieces each bucket gets.
pub const LOD_COUNTS: u64 = LOD_SPLIT_TAKEN + 6;

/// How many pieces are sorted into each bucket so far.
pub const LOD_CURSORS: u64 = LOD_COUNTS + LOD_BUCKETS;

/// Where the pieces of each bucket start in the sorted list.
pub const LOD_BASES: u64 = LOD_CURSORS + LOD_BUCKETS;

/// The first mesh shader of each bucket, and after the last bucket how
/// many there are in all.
pub const LOD_MESH_FIRST: u64 = LOD_BASES + LOD_BUCKETS;

/// What the first patch drawn with each grid would have in the sorted list. The
/// others count up from there, so they need no list.
pub const LOD_GRID_FIRST: u64 = LOD_MESH_FIRST + LOD_BUCKETS + 1;

/// The workgroups of `cs_quads` of [`quads`](fn@super::quads), as indirect arguments.
pub const LOD_QUAD_ARGS: u64 = LOD_GRID_FIRST + LOD_GRIDS;

/// How long the state of a draw batch is, in words.
pub const LOD_STATE_WORDS: u64 = LOD_QUAD_ARGS + 3;

/// How far apart the states of the draw batches of a view are, in words: the
/// state, at the alignment of offsets of storage bindings, since the draw
/// of each draw batch binds its own as if it were all there is. Draw batch 0 has
/// what all draw batches count together: how many records are taken,
/// how many triangles, patches, ones turned away and looked at there are.
pub const LOD_DRAW_BATCH_WORDS: u64 = LOD_STATE_WORDS.div_ceil(64) * 64;

/// The words of the state buffer which start at 0 every frame: those
/// from [`LOD_SPLIT_TAKEN`] on, up to the bases.
pub const LOD_CLEARED: std::ops::Range<u64> = LOD_SPLIT_TAKEN..LOD_BASES;

/// Without mesh shaders every bucket of a view is a draw of the same multi
/// draw, with nothing bound in between. Which draw a vertex is of comes from
/// [`lod_corners`], a vertex buffer the draw starts at its own corners in: the
/// input assembler applies the first vertex itself on every backend, where the
/// vertex index only has it on some (DX12 patches it in through root constants
/// for each indirect draw). Each entry is the draw shifted up by twice this many
/// bits, how many steps along the corner is shifted up by them once, and how many
/// across.
pub const LOD_CORNER_BITS: u32 = MAX_DETAIL_LEVEL + 1;

/// The finest detail level a grid of [`LOD_GRID_CELLS`] can have one way.
pub const LOD_GRID_MAX_DETAIL_LEVEL: u32 = LOD_GRID_CELLS.ilog2();

const _: () = {
    assert!(1 << MAX_DETAIL_LEVEL < 1 << LOD_CORNER_BITS);
    assert!(LOD_DRAWS << (2 * LOD_CORNER_BITS) <= u32::MAX as u64);
    // The corners of one draw are counted with 16 bits.
    let side = (1u64 << MAX_DETAIL_LEVEL) + 1;
    assert!(side * side <= 1 << 16);
};

/// Every pair of detail levels up to `most`, in the order corners and triangles are in.
fn detail_levels_up_to(most: u32) -> impl Iterator<Item = [u32; 2]> {
    (0..=most).flat_map(move |along| (0..=most).map(move |across| [along, across]))
}

/// The vertex buffer of the multi draw, see [`LOD_CORNER_BITS`]: the corners of
/// the cells of every bucket in turn, and then for each of [`LOD_GRIDS`],
/// numbered behind the buckets, those of every pair of detail levels up to
/// [`LOD_GRID_MAX_DETAIL_LEVEL`]. `lod_first_corner` of the shaders finds them. The same
/// for every view and type.
pub fn lod_corners() -> Vec<u32> {
    let buckets = (0u32..).zip(detail_levels_up_to(MAX_DETAIL_LEVEL));
    let grids = (LOD_BUCKETS as u32..LOD_DRAWS as u32).flat_map(|grid| {
        detail_levels_up_to(LOD_GRID_MAX_DETAIL_LEVEL)
            .map(move |detail_levels| (grid, detail_levels))
    });
    let mut corners = Vec::new();
    for (draw, [along, across]) in buckets.chain(grids) {
        for x in 0..=1u32 << along {
            for y in 0..=1u32 << across {
                corners.push((draw << LOD_CORNER_BITS | x) << LOD_CORNER_BITS | y);
            }
        }
    }
    corners
}

/// The index buffer of the multi draw: for every bucket in turn two triangles for
/// each cell of its detail levels, of corners counted from the first one of the draw. So
/// a corner is worked out about once and not for each of its up to six triangles.
/// A grid takes those of the bucket with the same detail levels, which
/// `lod_first_index` of the shaders finds.
pub fn lod_indices() -> Vec<u16> {
    let mut indices = Vec::new();
    for [along, across] in detail_levels_up_to(MAX_DETAIL_LEVEL) {
        let ring = (1u16 << across) + 1;
        for x in 0..1u16 << along {
            for y in 0..1u16 << across {
                let near = x * ring + y;
                let far = near + ring;
                indices.extend([near, near + 1, far, near + 1, far + 1, far]);
            }
        }
    }
    indices
}
