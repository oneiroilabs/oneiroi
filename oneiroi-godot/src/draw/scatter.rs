//! Making the references to a shape on points spread over a surface, for the camera and for
//! what casts shadows, where they are drawn.

use godot::{
    classes::{RenderingDevice, Texture2Drd, rendering_device::UniformType},
    prelude::*,
};
use oneiroi::{
    node::Drawable,
    shaders::{
        PIECE_WIDTH, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_HEADER_WORDS, SCATTER_ITEM_WORDS,
        SCATTER_TILES_ARGS, ScatterArgs, WORKGROUPS_PER_ROW, scatter_pieces,
    },
    types::{DataType, ReferenceRow},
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

/// How many references are made at most, for the camera and for the shadows. Those which are
/// too many are left out far away first. Each takes about 200 bytes in all.
pub(super) const ROOMS: [u32; 2] = [1 << 17, 1 << 16];

/// How many pixels apart the points of a tier are where the tier is gone, and as in all
/// hosts.
pub(super) const FADE: f32 = 6.0;

/// How many frames it takes the device to find how many references there is room for, after
/// something changed.
pub(super) const SETTLING: u32 = 24;

const ROW_WORDS: u32 = <ReferenceRow as DataType>::INFO.words;

/// What makes the references, in the order it runs, see [`scatter_pieces`].
pub(super) type Passes = [Pass; 6];

/// For what the camera sees and for the shadows, of points spread over `source`.
pub(super) fn passes(
    rd: &mut Gd<RenderingDevice>,
    source: &Drawable,
) -> Result<[Passes; 2], ShaderError> {
    let mut make = |around| {
        let wgsl = scatter_pieces(source, around)?;
        let entries = [
            "cs_elements",
            "cs_cells_args",
            "cs_cells",
            "cs_tiles_args",
            "cs_points",
            "cs_finish",
        ];
        pipelines::entries(rd, source.ty.name, &wgsl, entries)
    };
    Ok([make(false)?, make(true)?])
}

/// How many rows there is room for within `room` rows: a whole number of references to `groups`
/// rows each, whose `slots` patches can all be drawn as one of `most` pieces.
pub(super) fn rows(room: u32, groups: u32, slots: u32, most: u32) -> u32 {
    let groups = groups.max(1);
    room.min(most / slots.max(1)) / groups * groups
}

/// What the passes read and write besides what a surface has anyway.
pub(super) struct Scatter {
    pub rows: Rid,
    image: Rid,
    texture: Gd<Texture2Drd>,
    args: Rid,
    work: Rid,
    dispatch: Rid,
    /// How many cells and tiles there is room for.
    pub lists: (u32, u32),
    sets: Option<[Rid; 6]>,
    elements: u32,
}

/// What of the surface it is of the passes read and write.
pub(super) struct Shared {
    pub arena: Rid,
    pub spheres: Rid,
    pub visible: Rid,
    /// Only what draws without a prepass reads what they write there.
    pub indirect: Rid,
}

impl Scatter {
    pub fn new(rd: &mut Gd<RenderingDevice>, rows: u32) -> Self {
        let words = rows * ROW_WORDS;
        let image = words::image(rd, (words / 2).div_ceil(PIECE_WIDTH));
        let mut texture = Texture2Drd::new_gd();
        texture.set_texture_rd_rid(image);
        // As many as `Scattering` of oneiroi-wgpu has.
        let lists = (1 << 14, (rows / 4).max(1 << 12));
        let items = u64::from(lists.0 + lists.1) * SCATTER_ITEM_WORDS;
        let work = storage(rd, SCATTER_HEADER_WORDS + items);
        rd.buffer_clear(work, 0, (SCATTER_HEADER_WORDS * 4) as u32);
        Self {
            rows: storage(rd, words.into()),
            image,
            texture,
            args: rd.uniform_buffer_create(size_of::<ScatterArgs>() as u32),
            work,
            dispatch: indirect(rd, SCATTER_CLEARED.end),
            lists,
            sets: None,
            elements: 0,
        }
    }

    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    pub fn image(&self) -> Rid {
        self.image
    }

    /// Where it is seen from, before the passes are recorded.
    pub fn look(&mut self, rd: &mut Gd<RenderingDevice>, args: &ScatterArgs) {
        self.elements = args.elements;
        write(rd, self.args, std::slice::from_ref(args));
        let cleared = SCATTER_CLEARED;
        let len = cleared.end - cleared.start;
        rd.buffer_clear(self.work, (cleared.start * 4) as u32, (len * 4) as u32);
    }

    pub fn bind(&mut self, rd: &mut Gd<RenderingDevice>, passes: &Passes, shared: &Shared) {
        let storage = |binding, buffer| uniform(UniformType::STORAGE_BUFFER, binding, buffer);
        let all = array![
            &storage(0, shared.arena),
            &uniform(UniformType::UNIFORM_BUFFER, 1, self.args),
            &storage(2, shared.spheres),
            &storage(3, self.work),
            &storage(4, self.rows),
            &storage(5, shared.visible),
            &storage(6, shared.indirect),
            &uniform(UniformType::IMAGE, 7, self.image),
        ];
        self.sets = Some(passes.map(|pass| rd.uniform_set_create(&all, pass.shader, 0)));
    }

    /// Records pass `at` of `passes`.
    pub fn record(&self, rd: &mut Gd<RenderingDevice>, list: i64, passes: &Passes, at: usize) {
        rd.compute_list_bind_compute_pipeline(list, passes[at].pipeline);
        let sets = self.sets.as_ref().expect("bound before");
        rd.compute_list_bind_uniform_set(list, sets[at], 0);
        let mut from = |words: u64| {
            rd.compute_list_dispatch_indirect(list, self.dispatch, (words * 4) as u32);
        };
        match at {
            2 => from(SCATTER_CELLS_ARGS),
            4 => from(SCATTER_TILES_ARGS),
            _ => {
                let groups = match at {
                    0 => self.elements.div_ceil(64),
                    _ => 1,
                };
                rd.compute_list_dispatch(
                    list,
                    groups.min(WORKGROUPS_PER_ROW),
                    groups.div_ceil(WORKGROUPS_PER_ROW),
                    1,
                );
            }
        }
    }

    /// Copies how many workgroups the next pass has to where it is dispatched from.
    pub fn copy_dispatch(&self, rd: &mut Gd<RenderingDevice>) {
        let bytes = (SCATTER_CLEARED.end * 4) as u32;
        rd.buffer_copy(self.work, self.dispatch, 0, 0, bytes);
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        self.texture.set_texture_rd_rid(Rid::Invalid);
        for rid in [self.rows, self.image, self.args, self.work, self.dispatch] {
            rd.free_rid(rid);
        }
    }
}
