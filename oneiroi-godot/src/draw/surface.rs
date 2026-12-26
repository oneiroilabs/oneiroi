//! One surface as one camera or the sun sees it: what its passes read and write,
//! and what Godot draws of it.

use bytemuck::Pod;
use godot::{
    classes::{
        RdUniform, RenderingDevice, RenderingServer, ShaderMaterial, Texture2Drd,
        rendering_device::{StorageBufferUsage, UniformType},
        rendering_server::{MultimeshTransformFormat, ShadowCastingSetting},
    },
    prelude::*,
};
use oneiroi::shaders::{
    CullArgs, Grids, LOD_BUCKETS, LOD_CLEARED, LOD_LOOK_ARGS, LOD_RECORD_WORDS, LOD_SORT_ARGS,
    LOD_SPLIT_ARGS, LOD_STATE_WORDS, LOD_VIEWS_WORDS, LodArgs, LodShader, PIECE_TEXELS,
    PIECE_WIDTH, PIECE_WORK_WORDS, ReferenceArgs, VISIBLE_HEADER, WORKGROUPS_PER_ROW,
};

use super::{
    blocks::{self, BlockRoom, BlockStep, Blocks},
    grid::Meshes,
    passes::Steps,
    scatter::{self, Scatter},
    words,
};
use crate::device::{pipelines::Pass, uniform};

/// How many pieces of patches which are cut there is room for at most.
const MOST_SPLIT: u64 = 1 << 16;

/// How many pieces are drawn at most. Godot reserves a transform for each, 32 bytes
/// nothing reads, and there is no way around that. One in three dimensions has 48.
pub(super) const MOST_PIECES: u64 = 1 << 18;

/// How many references to a block are drawn as a whole at most, for the camera and for the
/// shadows: a wall of bricks is only closed if enough of them stay. Each takes 88 bytes, as
/// nothing is kept of its patches.
const MOST_WHOLE: [u32; 2] = [3 << 17, 3 << 16];

/// How many patches of a block are looked at one by one at most.
const MOST_LOOKED_AT: u32 = 1 << 16;

/// How much a surface has room for.
#[derive(Debug, Clone, Copy)]
pub(super) struct Room {
    /// How many patches there are in all, seen or not.
    pub patches: u32,
    pub split: u32,
    /// How many pieces there are besides, each a reference to a block as a whole. Others take
    /// room of their patches.
    pub whole: u32,
    /// How many references there are.
    pub references: u32,
    pub groups: u32,
    /// Whether it makes the references itself, on points.
    pub scattered: bool,
    /// How many grids for whole references its mesh has, see [`Meshes::grids`].
    pub grids: u32,
    /// What it needs besides for references which are places of a block.
    pub block: Option<BlockRoom>,
}

impl Room {
    pub fn new(patches: u64, splits: bool, references: u32, groups: u32) -> Self {
        let patches = patches.min(MOST_PIECES);
        let most = u64::from(LodShader::MAX_SPLIT * LodShader::MAX_SPLIT) - 1;
        let split = match splits {
            true => (patches * most).min(MOST_SPLIT),
            false => 0,
        };
        Self {
            patches: patches as u32,
            split: split as u32,
            whole: 0,
            references,
            groups,
            scattered: false,
            grids: 0,
            block: None,
        }
    }

    /// For references which are places of a block, however many there are: `slots` patches
    /// each. Most of the room is for whole references if there are grids to draw them with, and
    /// only a few have their patches looked at. Returns how many. `which` is 0 for the
    /// camera and 1 for the shadows.
    pub fn of_block(
        block: &blocks::Block,
        slots: u32,
        splits: bool,
        groups: u32,
        grids: u32,
        which: usize,
    ) -> (Self, u32) {
        let looked_at = |pieces: u32| (pieces / slots.max(1)).max(1);
        let (most, looked_at) = match grids {
            0 => {
                let all = looked_at(MOST_PIECES as u32);
                (all, all)
            }
            _ => {
                let looked_at = looked_at(MOST_LOOKED_AT);
                (MOST_WHOLE[which].max(looked_at), looked_at)
            }
        };
        let needs = block.room(most);
        let looked_at = looked_at.min(needs.references);
        let patches = u64::from(looked_at) * u64::from(slots);
        let room = Self {
            whole: match grids {
                0 => 0,
                _ => needs.references,
            },
            grids,
            block: Some(needs),
            ..Self::new(patches, splits, needs.references, groups)
        };
        (room, looked_at)
    }

    /// Some more of what may grow by a little, see [`BlockRoom::grown`].
    pub fn grown(self) -> Self {
        let Some(block) = self.block else {
            return self;
        };
        let block = block.grown();
        Self {
            patches: self.patches.next_power_of_two().min(MOST_PIECES as u32),
            whole: match self.whole {
                0 => 0,
                _ => block.references,
            },
            references: block.references,
            block: Some(block),
            ..self
        }
    }

    /// Whether something which needs `room` can use this one: it has all of it, and not
    /// far more.
    pub fn fits(&self, room: &Room) -> bool {
        let each = [
            (self.patches, room.patches),
            (self.split, room.split),
            (self.whole, room.whole),
            (self.references, room.references),
            (self.groups, room.groups),
        ];
        let blocks = match (&self.block, &room.block) {
            (Some(has), Some(needs)) => has.fits(needs),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        self.scattered == room.scattered
            && blocks
            && self.grids >= room.grids
            && each
                .iter()
                .all(|(has, needs)| (*needs..=needs.saturating_mul(4)).contains(has))
    }

    /// How many are looked at one by one.
    fn looked_at(&self) -> u32 {
        self.patches + self.split
    }

    fn pieces(&self) -> u32 {
        self.looked_at() + self.whole
    }
}

/// The buffers of a surface. Freed with it.
struct Buffers {
    args: Rid,
    records: Rid,
    order: Rid,
    state: Rid,
    views: Rid,
    dispatch: Rid,
    work: Rid,
    work_dispatch: Rid,
    cull_args: Rid,
    reference_args: Rid,
    spheres: Rid,
    visible: Rid,
}

/// What binds all of it for each pass. Godot frees it when one of the buffers goes.
struct Bound {
    arena: Rid,
    table: Rid,
    cull: Rid,
    /// In the order of [`Steps::all`].
    sets: [Rid; 8],
}

pub(super) struct Surface {
    pub room: Room,
    buffers: Buffers,
    bound: Option<Bound>,
    pieces: Rid,
    texture: Gd<Texture2Drd>,
    /// What references which are small enough are drawn with as a whole.
    pub grids: Option<Grids>,
    multimesh: Rid,
    /// Its place in the world.
    pub instance: Rid,
    commands: Rid,
    pub scatter: Option<Scatter>,
    pub blocks: Option<Blocks>,
}

/// All that finds what of a surface is drawn.
#[derive(Clone, Copy)]
pub(super) struct Finds<'a> {
    pub steps: &'a Steps,
    pub cull: &'a Pass,
    /// Makes its references, if it does itself.
    pub scatter: Option<&'a scatter::Passes>,
    /// Culls its references if they are places of a block.
    pub blocks: Option<&'a blocks::Passes>,
}

pub(super) fn storage(rd: &mut Gd<RenderingDevice>, words: u64) -> Rid {
    rd.storage_buffer_create((words.max(4) * 4) as u32)
}

pub(super) fn indirect(rd: &mut Gd<RenderingDevice>, words: u64) -> Rid {
    rd.storage_buffer_create_ex((words * 4) as u32)
        .usage(StorageBufferUsage::DISPATCH_INDIRECT)
        .done()
}

fn bytes_of<T: Pod>(values: &[T]) -> PackedByteArray {
    PackedByteArray::from(bytemuck::cast_slice::<T, u8>(values))
}

pub(super) fn write<T: Pod>(rd: &mut Gd<RenderingDevice>, buffer: Rid, values: &[T]) {
    let bytes = bytes_of(values);
    rd.buffer_update(buffer, 0, bytes.len() as u32, &bytes);
}

impl Surface {
    pub fn new(
        rd: &mut Gd<RenderingDevice>,
        meshes: &Meshes,
        room: Room,
        scenario: Rid,
        shadows: ShadowCastingSetting,
    ) -> Self {
        let pieces = room.pieces();
        let buffers = Buffers {
            args: rd.uniform_buffer_create(size_of::<LodArgs>() as u32),
            records: storage(rd, u64::from(room.looked_at()) * LOD_RECORD_WORDS),
            order: storage(rd, u64::from(room.looked_at())),
            state: storage(rd, LOD_STATE_WORDS),
            views: storage(rd, LOD_VIEWS_WORDS),
            dispatch: indirect(rd, LOD_VIEWS_WORDS),
            work: storage(rd, PIECE_WORK_WORDS),
            work_dispatch: indirect(rd, 3),
            cull_args: rd.uniform_buffer_create(size_of::<CullArgs>() as u32),
            reference_args: rd.uniform_buffer_create(size_of::<ReferenceArgs>() as u32),
            spheres: storage(rd, u64::from(room.groups) * 4),
            // Every two lists have room for all of them, see `visible.wgsl`.
            visible: storage(
                rd,
                VISIBLE_HEADER + VISIBLE_HEADER.div_ceil(2) * 2 * u64::from(room.references),
            ),
        };
        let rows = 1 + (pieces * PIECE_TEXELS).div_ceil(PIECE_WIDTH);
        let image = words::image(rd, rows);
        let mut texture = Texture2Drd::new_gd();
        texture.set_texture_rd_rid(image);

        let mut server = RenderingServer::singleton();
        let multimesh = server.multimesh_create();
        server
            .multimesh_allocate_data_ex(
                multimesh,
                pieces as i32,
                MultimeshTransformFormat::TRANSFORM_2D,
            )
            .use_indirect(true)
            .done();
        server.multimesh_set_mesh(multimesh, meshes.with(room.grids).get_rid());
        let identity = [1f32, 0., 0., 0., 0., 1., 0., 0.];
        let transforms = identity.iter().copied().cycle().take(8 * pieces as usize);
        server.multimesh_set_buffer(multimesh, &transforms.collect());
        let instance = server.instance_create2(multimesh, scenario);
        server.instance_geometry_set_cast_shadows_setting(instance, shadows);
        Self {
            room,
            buffers,
            bound: None,
            pieces: image,
            texture,
            grids: None,
            multimesh,
            instance,
            commands: server.multimesh_get_command_buffer_rd_rid(multimesh),
            scatter: room.scattered.then(|| Scatter::new(rd, room.references)),
            blocks: (room.block).map(|block| Blocks::new(rd, block, room.groups)),
        }
    }

    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    /// The image of its pieces and how many are drawn of each size.
    pub fn drawn_pieces(&self) -> (Rid, Rid) {
        (self.pieces, self.commands)
    }

    pub fn set_material(&self, material: &Gd<ShaderMaterial>) {
        RenderingServer::singleton()
            .instance_geometry_set_material_override(self.instance, material.get_rid());
    }

    pub fn set_bounds(&self, bounds: Aabb) {
        RenderingServer::singleton().multimesh_set_custom_aabb(self.multimesh, bounds);
    }

    /// Where its references are and which `grids` they have, once for each change of what is
    /// copied.
    pub fn set_references(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        args: ReferenceArgs,
        grids: Option<Grids>,
        spheres: &[[f32; 4]],
    ) {
        self.grids = grids;
        let args = ReferenceArgs {
            grids: grids.map_or([0; _], |grids| grids.steps()),
            grids_mirrored: grids.is_some_and(|grids| grids.mirrored) as u32,
            ..args
        };
        write(rd, self.buffers.reference_args, &[args]);
        write(rd, self.buffers.spheres, spheres);
    }

    /// Where it is seen from, before what finds its pieces is recorded.
    pub fn look(&self, rd: &mut Gd<RenderingDevice>, args: &LodArgs, cull: &CullArgs) {
        let buffers = &self.buffers;
        write(rd, buffers.args, std::slice::from_ref(args));
        write(rd, buffers.cull_args, std::slice::from_ref(cull));
        rd.buffer_clear(buffers.visible, 0, (VISIBLE_HEADER * 4) as u32);
        let cleared = LOD_CLEARED.start * 4..LOD_CLEARED.end * 4;
        rd.buffer_clear(
            buffers.state,
            cleared.start as u32,
            (cleared.end - cleared.start) as u32,
        );
        rd.buffer_clear(buffers.views, 0, (LOD_VIEWS_WORDS * 4) as u32);
    }

    pub fn is_bound(&self, arena: Rid, table: Rid) -> bool {
        let bound = self.bound.as_ref();
        bound.is_some_and(|bound| (bound.arena, bound.table) == (arena, table))
    }

    /// Binds everything, unless it still is. `table` says where the values are.
    pub fn bind(&mut self, rd: &mut Gd<RenderingDevice>, finds: Finds<'_>, arena: Rid, table: Rid) {
        if self.is_bound(arena, table) {
            return;
        }
        let storage = |binding, buffer| uniform(UniformType::STORAGE_BUFFER, binding, buffer);
        let constant = |binding, buffer| uniform(UniformType::UNIFORM_BUFFER, binding, buffer);
        let buffers = &self.buffers;
        let all: Array<Gd<RdUniform>> = [
            storage(0, arena),
            constant(1, buffers.args),
            storage(
                3,
                self.scatter.as_ref().map_or(arena, |scatter| scatter.rows),
            ),
            storage(4, table),
            constant(5, buffers.reference_args),
            storage(6, buffers.visible),
            storage(7, buffers.records),
            storage(8, buffers.order),
            storage(9, buffers.state),
            storage(10, buffers.views),
            uniform(UniformType::IMAGE, 11, self.pieces),
            storage(12, self.commands),
            storage(13, buffers.work),
        ]
        .into_iter()
        .collect();
        let culling = array![
            &storage(0, arena),
            &constant(1, buffers.cull_args),
            &storage(2, buffers.spheres),
            &storage(3, buffers.visible),
            // Only what draws without a prepass writes something there.
            &storage(4, buffers.work),
            &storage(5, table),
        ];
        let culled = rd.uniform_set_create(&culling, finds.cull.shader, 0);
        if let (Some(scatter), Some(passes)) = (&mut self.scatter, finds.scatter) {
            let shared = scatter::Shared {
                arena,
                spheres: buffers.spheres,
                visible: buffers.visible,
                indirect: buffers.work,
            };
            scatter.bind(rd, passes, &shared);
        }
        if let (Some(blocks), Some(passes)) = (&mut self.blocks, finds.blocks) {
            blocks.bind(rd, passes, arena, buffers.spheres, buffers.visible);
        }
        self.bound = Some(Bound {
            arena,
            table,
            cull: culled,
            sets: finds
                .steps
                .all()
                .map(|pass| rd.uniform_set_create(&all, pass.shader, 0)),
        });
    }

    fn run(&self, rd: &mut Gd<RenderingDevice>, list: i64, passes: &Steps, at: usize) {
        let bound = self.bound.as_ref().expect("bound before");
        rd.compute_list_bind_compute_pipeline(list, passes.all()[at].pipeline);
        rd.compute_list_bind_uniform_set(list, bound.sets[at], 0);
    }

    /// Whether it has anything to do in `step`.
    pub fn has(&self, step: Step) -> bool {
        match step {
            Step::Clusters | Step::Sections | Step::InnerClusters => {
                self.blocks.as_ref().is_some_and(Blocks::is_new)
            }
            Step::Elements | Step::CellsArgs | Step::Cells | Step::TilesArgs => {
                self.scatter.is_some() || self.block_step(step).is_some()
            }
            Step::Spread => self.blocks.is_some(),
            Step::Cull
            | Step::SplitArgs
            | Step::Split
            | Step::SplitDone
            | Step::Look
            | Step::Buckets
            | Step::Sort
            | Step::Pieces => true,
        }
    }

    /// What is done for a block in `step`.
    fn block_step(&self, step: Step) -> Option<BlockStep> {
        self.blocks.as_ref()?;
        match step {
            Step::Clusters => Some(BlockStep::Clusters),
            Step::Sections => Some(BlockStep::Sections),
            Step::InnerClusters => Some(BlockStep::InnerClusters),
            Step::Elements => Some(BlockStep::Outer),
            Step::Cells => Some(BlockStep::Open),
            Step::TilesArgs => Some(BlockStep::Fit),
            Step::Spread => Some(BlockStep::Spread),
            Step::Cull => Some(BlockStep::References),
            Step::CellsArgs
            | Step::SplitArgs
            | Step::Split
            | Step::SplitDone
            | Step::Look
            | Step::Buckets
            | Step::Sort
            | Step::Pieces => None,
        }
    }

    /// Records step `step` of [`STEPS`]. All surfaces do the same one side by side,
    /// so there is one barrier for all of them.
    pub fn record(&self, rd: &mut Gd<RenderingDevice>, list: i64, finds: Finds<'_>, step: Step) {
        if let (Some(blocks), Some(passes), Some(step)) =
            (&self.blocks, finds.blocks, self.block_step(step))
        {
            blocks.record(rd, list, passes, step);
            return;
        }
        let passes = finds.steps;
        let buffers = &self.buffers;
        let one = |rd: &mut Gd<RenderingDevice>, at| {
            self.run(rd, list, passes, at);
            rd.compute_list_dispatch(list, 1, 1, 1);
        };
        let views = |rd: &mut Gd<RenderingDevice>, at, words: u64| {
            self.run(rd, list, passes, at);
            rd.compute_list_dispatch_indirect(list, buffers.dispatch, (words * 4) as u32);
        };
        let made = self.scatter.as_ref().zip(finds.scatter);
        let make = |rd: &mut Gd<RenderingDevice>, at| {
            if let Some((scatter, passes)) = made {
                scatter.record(rd, list, passes, at);
            }
        };
        match step {
            Step::Clusters | Step::Sections | Step::InnerClusters | Step::Spread => {}
            Step::Elements => make(rd, 0),
            Step::CellsArgs => make(rd, 1),
            Step::Cells => make(rd, 2),
            Step::TilesArgs => make(rd, 3),
            Step::Cull if made.is_some() => make(rd, 4),
            Step::Cull => {
                let bound = self.bound.as_ref().expect("bound before");
                rd.compute_list_bind_compute_pipeline(list, finds.cull.pipeline);
                rd.compute_list_bind_uniform_set(list, bound.cull, 0);
                let groups = self.room.references.div_ceil(64);
                rd.compute_list_dispatch(
                    list,
                    groups.min(WORKGROUPS_PER_ROW),
                    groups.div_ceil(WORKGROUPS_PER_ROW),
                    1,
                );
            }
            Step::SplitArgs => {
                one(rd, 0);
                // Reads the same.
                make(rd, 5);
            }
            Step::Split => views(rd, 1, LOD_SPLIT_ARGS),
            Step::SplitDone => one(rd, 2),
            Step::Look => views(rd, 3, LOD_LOOK_ARGS),
            Step::Buckets => one(rd, 4),
            Step::Sort => {
                views(rd, 5, LOD_SORT_ARGS);
                // Reads only what the buckets left.
                one(rd, 6);
            }
            Step::Pieces => {
                self.run(rd, list, passes, 7);
                rd.compute_list_dispatch_indirect(list, buffers.work_dispatch, 0);
            }
        }
    }

    /// Copies how many workgroups the next steps have to where they are dispatched
    /// from: a dispatch can't bind the buffer it comes from.
    pub fn copy_dispatches(&self, rd: &mut Gd<RenderingDevice>, before: Step) {
        let buffers = &self.buffers;
        let (from, to, at, words) = match before {
            // The passes for blocks write where they are dispatched from.
            Step::Clusters | Step::Spread => return,
            Step::Cells | Step::Cull => {
                if let Some(scatter) = &self.scatter {
                    scatter.copy_dispatch(rd);
                }
                return;
            }
            Step::Pieces => (buffers.work, buffers.work_dispatch, LOD_BUCKETS, 3),
            Step::Split | Step::Look => (buffers.views, buffers.dispatch, 0, LOD_VIEWS_WORDS),
            Step::Sections
            | Step::InnerClusters
            | Step::Elements
            | Step::CellsArgs
            | Step::TilesArgs
            | Step::SplitArgs
            | Step::SplitDone
            | Step::Buckets
            | Step::Sort => unreachable!("none of them is the first of `STEPS`"),
        };
        rd.buffer_copy(from, to, (at * 4) as u32, 0, (words * 4) as u32);
    }

    /// How many instances each draw has, and how many triangles each of them. Waits for the
    /// device: for checks only.
    #[cfg(feature = "check")]
    pub fn drawn(&self, rd: &mut Gd<RenderingDevice>) -> Vec<[u32; 2]> {
        let bytes = rd.buffer_get_data(self.commands);
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(bytes.as_slice());
        words.chunks(5).map(|draw| [draw[1], draw[0] / 3]).collect()
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        let mut server = RenderingServer::singleton();
        server.free_rid(self.instance);
        server.free_rid(self.multimesh);
        self.texture.set_texture_rd_rid(Rid::Invalid);
        if let Some(scatter) = &mut self.scatter {
            scatter.free(rd);
        }
        if let Some(blocks) = &mut self.blocks {
            blocks.free(rd);
        }
        let buffers = &self.buffers;
        let all = [
            self.pieces,
            buffers.args,
            buffers.records,
            buffers.order,
            buffers.state,
            buffers.views,
            buffers.dispatch,
            buffers.work,
            buffers.work_dispatch,
            buffers.cull_args,
            buffers.reference_args,
            buffers.spheres,
            buffers.visible,
        ];
        for rid in all {
            rd.free_rid(rid);
        }
    }
}

/// What finds the pieces of surfaces, one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// What is around a block and its sections, once.
    Clusters,
    Sections,
    InnerClusters,
    /// Makes references on points, up to `Cull`, which it does as well. Those which are places
    /// of a block are found beside it.
    Elements,
    CellsArgs,
    Cells,
    TilesArgs,
    /// Only for places of a block.
    Spread,
    Cull,
    SplitArgs,
    Split,
    SplitDone,
    Look,
    Buckets,
    Sort,
    Pieces,
}

/// The steps which go into one compute list each: what is dispatched from a buffer
/// has to wait for what writes it, which can't be in the same list. Those no surface
/// [has](Surface::has) are left out.
pub(super) const STEPS: [&[Step]; 7] = [
    &[
        Step::Clusters,
        Step::Sections,
        Step::InnerClusters,
        Step::Elements,
        Step::CellsArgs,
    ],
    &[Step::Cells, Step::TilesArgs],
    &[Step::Spread],
    &[Step::Cull, Step::SplitArgs],
    &[Step::Split, Step::SplitDone],
    &[Step::Look, Step::Buckets, Step::Sort],
    &[Step::Pieces],
];
