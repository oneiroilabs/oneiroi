//! Finding which references to a block in many places are drawn, for the camera and for what
//! casts shadows: see Design > Drawing in the book. Each view puts the places together
//! which it sees, and the other passes and Godot take those for ones of a value.

use std::cell::Cell;

use godot::{
    classes::{
        RenderingDevice, Texture2Drd, rendering_device::DataFormat,
        rendering_device::TextureUsageBits, rendering_device::UniformType,
    },
    prelude::*,
};
use oneiroi::{
    shaders::{
        BLOCK_CLEARED, BlockArgs, BlockSections, CLUSTER_REFERENCES, CLUSTER_WORDS, MOST_SEEN,
        NO_LINE_ROWS, NO_OUTER, PLACE_WORDS, PLACED_VALUE_WORDS, PLACES_ACROSS, WORKGROUPS_PER_ROW,
        block_clusters, block_list_words, cull_blocks_in_pieces,
    },
    types::{DataType, ReferenceRow, ReferenceTotal},
    wgsl::ShaderError,
};

use super::{
    surface::{indirect, storage, write},
    words,
};
use crate::device::{
    pipelines::{self, Pass},
    uniform,
};

/// How many times 64 units a view looks at of all places at most, as in oneiroi-wgpu.
const MOST_OUTER_SEEN: u32 = 1 << 20;

const ROW_WORDS: u32 = <ReferenceRow as DataType>::INFO.words;

/// Where in the arena a block is, and its places.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Block {
    /// The word its rows start at, and how many there are.
    pub rows: (u32, u32),
    /// The same of its places, and of the places all of those are in: none if they are in
    /// no others.
    places: (u32, u32),
    outer: (u32, u32),
}

impl Block {
    /// Of `rows` rows at `start`. `None` if each is a reference of its own.
    pub fn of(start: u32, rows: u32, total: ReferenceTotal) -> Option<Self> {
        if total.places == 0 {
            return None;
        }
        let places = start + total.outer * ROW_WORDS;
        Some(Self {
            rows: (
                places + total.places * ROW_WORDS,
                rows.saturating_sub(total.outer + total.places),
            ),
            places: (places, total.places),
            outer: (start, total.outer),
        })
    }

    /// How many places there are.
    pub fn count(&self) -> u64 {
        u64::from(self.places.1) * u64::from(self.outer.1.max(1))
    }

    /// What [`draw_lines`](oneiroi::shaders::draw_lines) finds its places with.
    pub fn words(&self) -> [u32; 4] {
        let outer = match self.outer.1 {
            0 => NO_LINE_ROWS,
            _ => self.outer.0,
        };
        [self.rows.1, self.places.0, self.places.1, outer]
    }

    /// How many rows there are of the outer places, the places and the block.
    #[cfg(feature = "check")]
    pub fn kept(&self) -> [u32; 3] {
        [self.outer.1, self.places.1, self.rows.1]
    }

    /// How much a view keeps room for which draws at most `most` of its references.
    pub fn room(&self, most: u32) -> BlockRoom {
        let (_, rows) = self.rows;
        let sections = BlockSections::of(rows);
        let places = self.places.1.saturating_mul(self.outer.1.max(1));
        let references = BlockSections::room(places, rows, most);
        let units = places.saturating_mul(sections.count);
        let units = units.min(references.saturating_mul(2)).min(MOST_SEEN);
        let inner_clusters = self.inner_clusters();
        BlockRoom {
            references,
            units,
            outer: self
                .outer
                .1
                .max(1)
                .saturating_mul(inner_clusters)
                .min(MOST_OUTER_SEEN),
            // Each has a reference at least, and every reference to one of them a number.
            opened: units.min(references).min(u32::MAX / rows.max(1)),
            clusters: rows.div_ceil(CLUSTER_REFERENCES) + sections.count + inner_clusters,
        }
    }

    /// How many units there are in one of the outer places.
    fn inner_units(&self) -> u32 {
        let sections = BlockSections::of(self.rows.1);
        self.places.1.saturating_mul(sections.count)
    }

    /// How many times 64 units those are.
    fn inner_clusters(&self) -> u32 {
        self.inner_units().div_ceil(64)
    }
}

/// How much a view has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BlockRoom {
    /// How many references are drawn at most.
    pub references: u32,
    units: u32,
    outer: u32,
    opened: u32,
    clusters: u32,
}

impl BlockRoom {
    /// Whether what needs `room` can use this one, and does not leave most of it empty.
    pub fn fits(&self, room: &Self) -> bool {
        let each = [
            (self.references, room.references),
            (self.units, room.units),
            (self.outer, room.outer),
            (self.opened, room.opened),
            (self.clusters, room.clusters),
        ];
        each.iter()
            .all(|(has, needs)| (*needs..=needs.saturating_mul(4)).contains(has))
    }

    /// Some more, so that not every new place needs new buffers.
    pub fn grown(&self) -> Self {
        let grown = |count: u32| count + count / 4;
        Self {
            references: self.references.next_multiple_of(1 << 14),
            units: grown(self.units),
            outer: grown(self.outer),
            opened: grown(self.opened),
            clusters: grown(self.clusters),
        }
    }
}

/// What finds the references, in the order of [`BlockStep`].
pub(super) type Passes = [Pass; 8];

/// The passes for what the camera sees, and then those for the shadows, which share those
/// for the clusters.
pub(super) fn passes(rd: &mut Gd<RenderingDevice>) -> Result<[Passes; 2], ShaderError> {
    let entries = ["cs_clusters", "cs_sections", "cs_inner"];
    let [clusters, sections, inner] =
        pipelines::entries_alone(rd, "block clusters", &block_clusters(true)?, entries)?;
    let mut make = |around| {
        let wgsl = cull_blocks_in_pieces(around)?;
        let entries = [
            "cs_outer",
            "cs_open",
            "cs_fit",
            "cs_spread",
            "cs_references",
        ];
        let cull = pipelines::entries_alone(rd, "blocks", &wgsl, entries)?;
        let [outer, open, fit, spread, references] = cull;
        Ok([
            clusters, sections, inner, outer, open, fit, spread, references,
        ])
    };
    Ok([make(false)?, make(true)?])
}

/// Each of them once.
pub(super) fn each([camera, shadows]: &[Passes; 2]) -> impl Iterator<Item = Pass> {
    let own = &shadows[BlockStep::Outer as usize..];
    camera.iter().chain(own).copied()
}

/// The bindings of group 0 each of [`Passes`] has.
const BOUND: [&[i32]; 8] = [
    &[0, 1, 2, 6],
    &[1, 6],
    &[0, 1, 6],
    &[0, 1, 5, 6],
    &[0, 1, 5, 6],
    &[1, 5],
    &[0, 1, 5, 7, 8],
    &[0, 1, 2, 3, 5, 6, 7],
];

/// One of the passes, see [`cull_blocks_in_pieces`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockStep {
    /// Find what is around the block, once.
    Clusters,
    Sections,
    InnerClusters,
    Outer,
    Open,
    Fit,
    Spread,
    References,
}

/// The passes which write how many workgroups another has, and which that is.
const DISPATCHES: [(BlockStep, BlockStep); 3] = [
    (BlockStep::Outer, BlockStep::Open),
    (BlockStep::Fit, BlockStep::Spread),
    (BlockStep::Spread, BlockStep::References),
];

/// What the passes read and write besides what a surface has anyway.
pub(super) struct Blocks {
    args: Rid,
    clusters: Rid,
    /// Whether they are those of what is shown.
    found: Cell<bool>,
    work: Rid,
    /// The values of the view, then its places and which unit each is.
    table: Rid,
    image: Rid,
    texture: Gd<Texture2Drd>,
    dispatches: [Rid; 3],
    /// The sets of each pass, the second for those which write a dispatch.
    sets: Option<[(Rid, Option<Rid>); 8]>,
    shown: Option<Shown>,
}

/// What is drawn, and how much of the buffers it takes.
struct Shown {
    block: Block,
    room: BlockRoom,
    /// How many words its value and groups are: the places of the view are behind them.
    values: u32,
}

/// Words in front of the places of a view: a value and its groups.
fn header(groups: u32) -> u32 {
    PLACED_VALUE_WORDS as u32 + groups * 2
}

impl Blocks {
    /// For a shape of up to `groups` groups.
    pub fn new(rd: &mut Gd<RenderingDevice>, room: BlockRoom, groups: u32) -> Self {
        let opened = u64::from(room.opened);
        let places = opened * (PLACE_WORDS as u64 + 1);
        let usage = TextureUsageBits::STORAGE_BIT;
        let rows = room.opened.div_ceil(PLACES_ACROSS).max(1);
        let image = words::texture(rd, DataFormat::R32G32B32A32_SFLOAT, rows, usage);
        let mut texture = Texture2Drd::new_gd();
        texture.set_texture_rd_rid(image);
        let list = block_list_words(room.units, room.references) + u64::from(room.outer);
        Self {
            args: rd.uniform_buffer_create(size_of::<BlockArgs>() as u32),
            clusters: storage(rd, u64::from(room.clusters) * CLUSTER_WORDS),
            found: Cell::new(false),
            work: storage(rd, BLOCK_CLEARED + list),
            table: storage(rd, u64::from(header(groups)) + places),
            image,
            texture,
            dispatches: [(); 3].map(|()| indirect(rd, 3)),
            sets: None,
            shown: None,
        }
    }

    /// Whether what is around the block is still to be found.
    pub fn is_new(&self) -> bool {
        !self.found.get()
    }

    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    pub fn image(&self) -> Rid {
        self.image
    }

    /// The values and places of the view, as the passes read them.
    pub fn table(&self) -> Rid {
        self.table
    }

    /// Draws `block` from now on, whose value and groups are `values`, in as much of `room`
    /// as was asked for.
    pub fn show(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        block: Block,
        room: BlockRoom,
        values: &[u32],
    ) {
        write(rd, self.table, values);
        self.shown = Some(Shown {
            block,
            room,
            values: values.len() as u32,
        });
        self.found.set(false);
    }

    /// Where it is seen from, before the passes are recorded: `args` has all which is not
    /// about the block.
    pub fn look(&self, rd: &mut Gd<RenderingDevice>, args: BlockArgs) {
        let shown = self.shown.as_ref().expect("shown before");
        let Shown {
            block,
            room,
            values,
        } = shown;
        let (rows_offset, rows) = block.rows;
        let args = BlockArgs {
            rows_offset,
            rows,
            places_offset: block.places.0,
            room: room.references,
            units: room.units,
            clusters: rows.div_ceil(CLUSTER_REFERENCES),
            outer_offset: match block.outer.1 {
                0 => NO_OUTER,
                _ => block.outer.0,
            },
            outer: block.outer.1.max(1),
            inner: block.places.1,
            inner_units: block.inner_units(),
            inner_clusters: block.inner_clusters(),
            outer_list: block_list_words(room.units, room.references) as u32,
            outer_room: room.outer,
            opened: room.opened,
            opened_at: *values,
            sections: BlockSections::of(rows),
            ..args
        };
        write(rd, self.args, &[args]);
        rd.buffer_clear(self.work, 0, (BLOCK_CLEARED * 4) as u32);
        for dispatch in self.dispatches {
            rd.buffer_clear(dispatch, 0, 3 * 4);
        }
    }

    /// The buffers of `spheres` and `visible` references are those of the surface.
    pub fn bind(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        passes: &Passes,
        arena: Rid,
        spheres: Rid,
        visible: Rid,
    ) {
        let storage = |binding, buffer| uniform(UniformType::STORAGE_BUFFER, binding, buffer);
        let all = |binding: i32| match binding {
            0 => storage(0, arena),
            1 => uniform(UniformType::UNIFORM_BUFFER, 1, self.args),
            2 => storage(2, spheres),
            3 => storage(3, visible),
            5 => storage(5, self.work),
            6 => storage(6, self.clusters),
            7 => storage(7, self.table),
            _ => uniform(UniformType::IMAGE, 8, self.image),
        };
        self.sets = Some(std::array::from_fn(|at| {
            let shader = passes[at].shader;
            let bound = BOUND[at].iter().map(|binding| all(*binding)).collect();
            let set = rd.uniform_set_create(&bound, shader, 0);
            let writes = DISPATCHES.iter().position(|(by, _)| *by as usize == at);
            let next = writes.map(|which| {
                let next = array![&storage(0, self.dispatches[which])];
                rd.uniform_set_create(&next, shader, 1)
            });
            (set, next)
        }));
    }

    pub fn record(
        &self,
        rd: &mut Gd<RenderingDevice>,
        list: i64,
        passes: &Passes,
        step: BlockStep,
    ) {
        let finds = matches!(
            step,
            BlockStep::Clusters | BlockStep::Sections | BlockStep::InnerClusters
        );
        // What was found in another arena is the same: only where the rows are changed.
        if finds && self.found.get() {
            return;
        }
        if step == BlockStep::Outer {
            // Recorded before it, if they were not.
            self.found.set(true);
        }
        let at = step as usize;
        let (set, next) = self.sets.as_ref().expect("bound before")[at];
        rd.compute_list_bind_compute_pipeline(list, passes[at].pipeline);
        rd.compute_list_bind_uniform_set(list, set, 0);
        if let Some(next) = next {
            rd.compute_list_bind_uniform_set(list, next, 1);
        }
        if let Some(which) = DISPATCHES.iter().position(|(_, of)| *of == step) {
            rd.compute_list_dispatch_indirect(list, self.dispatches[which], 0);
            return;
        }
        let block = &self.shown.as_ref().expect("shown before").block;
        let (_, rows) = block.rows;
        let groups = match step {
            BlockStep::Clusters => rows.div_ceil(CLUSTER_REFERENCES),
            BlockStep::Sections => BlockSections::of(rows).count.div_ceil(64),
            BlockStep::InnerClusters => block.inner_clusters(),
            BlockStep::Outer => {
                let looked_at = block.outer.1.max(1).saturating_mul(block.inner_clusters());
                looked_at.div_ceil(64)
            }
            BlockStep::Fit => 1,
            BlockStep::Open | BlockStep::Spread | BlockStep::References => 0,
        };
        rd.compute_list_dispatch(
            list,
            groups.min(WORKGROUPS_PER_ROW),
            groups.div_ceil(WORKGROUPS_PER_ROW),
            1,
        );
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        self.texture.set_texture_rd_rid(Rid::Invalid);
        let all = [self.args, self.clusters, self.work, self.table, self.image];
        for rid in all.into_iter().chain(self.dispatches) {
            rd.free_rid(rid);
        }
    }
}
