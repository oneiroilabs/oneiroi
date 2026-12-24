//! One surface as one camera or the sun sees it: what its passes read and write,
//! and what Godot draws of it.

use bytemuck::Pod;
use godot::{
    classes::{
        ArrayMesh, RdUniform, RenderingDevice, RenderingServer, ShaderMaterial, Texture2Drd,
        rendering_device::{StorageBufferUsage, UniformType},
        rendering_server::{MultimeshTransformFormat, ShadowCastingSetting},
    },
    prelude::*,
};
use oneiroi::shaders::{
    CopyArgs, CullArgs, LOD_BUCKETS, LOD_CLEARED, LOD_LOOK_ARGS, LOD_RECORD_WORDS, LOD_SORT_ARGS,
    LOD_SPLIT_ARGS, LOD_STATE_WORDS, LOD_VIEWS_WORDS, LodArgs, LodShader, PIECE_TEXELS,
    PIECE_WIDTH, PIECE_WORK_WORDS, VISIBLE_HEADER, WORKGROUPS_PER_ROW,
};

use super::{passes::Steps, words};
use crate::device::{pipelines::Pass, uniform};

/// How many pieces of patches which are cut there is room for at most.
const MOST_SPLIT: u64 = 1 << 16;

/// How many pieces are drawn at most. Godot reserves a transform for each, 48 bytes
/// nothing reads, and there is no way around that.
const MOST_PIECES: u64 = 1 << 18;

/// How much a surface has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Room {
    /// How many patches there are in all, seen or not.
    pub patches: u32,
    pub split: u32,
    /// How many copies there are, 0 if it is none.
    pub copies: u32,
    pub groups: u32,
}

impl Room {
    pub fn new(patches: u64, splits: bool, copies: u32, groups: u32) -> Self {
        let patches = patches.min(MOST_PIECES);
        let most = u64::from(LodShader::MAX_SPLIT * LodShader::MAX_SPLIT) - 1;
        let split = match splits {
            true => (patches * most).min(MOST_SPLIT),
            false => 0,
        };
        Self {
            patches: patches as u32,
            split: split as u32,
            copies,
            groups,
        }
    }

    fn pieces(&self) -> u32 {
        self.patches + self.split
    }
}

/// What the copies of a surface need besides.
struct Copies {
    cull_args: Rid,
    copy_args: Rid,
    spheres: Rid,
    visible: Rid,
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
    copies: Option<Copies>,
}

/// What binds all of it for each pass. Godot frees it when one of the buffers goes.
struct Bound {
    arena: Rid,
    cull: Option<Rid>,
    /// In the order of [`Steps::all`].
    sets: [Rid; 8],
}

pub(super) struct Surface {
    pub room: Room,
    buffers: Buffers,
    bound: Option<Bound>,
    pieces: Rid,
    texture: Gd<Texture2Drd>,
    multimesh: Rid,
    /// Its place in the world.
    pub instance: Rid,
    commands: Rid,
}

fn storage(rd: &mut Gd<RenderingDevice>, words: u64) -> Rid {
    rd.storage_buffer_create((words.max(4) * 4) as u32)
}

fn indirect(rd: &mut Gd<RenderingDevice>, words: u64) -> Rid {
    rd.storage_buffer_create_ex((words * 4) as u32)
        .usage(StorageBufferUsage::DISPATCH_INDIRECT)
        .done()
}

fn bytes_of<T: Pod>(values: &[T]) -> PackedByteArray {
    PackedByteArray::from(bytemuck::cast_slice::<T, u8>(values))
}

fn write<T: Pod>(rd: &mut Gd<RenderingDevice>, buffer: Rid, values: &[T]) {
    let bytes = bytes_of(values);
    rd.buffer_update(buffer, 0, bytes.len() as u32, &bytes);
}

impl Surface {
    pub fn new(
        rd: &mut Gd<RenderingDevice>,
        grids: &Gd<ArrayMesh>,
        room: Room,
        scenario: Rid,
        shadows: ShadowCastingSetting,
    ) -> Self {
        let pieces = room.pieces();
        let copies = (room.copies > 0).then(|| Copies {
            cull_args: rd.uniform_buffer_create(size_of::<CullArgs>() as u32),
            copy_args: rd.uniform_buffer_create(size_of::<CopyArgs>() as u32),
            spheres: storage(rd, u64::from(room.groups) * 4),
            visible: storage(rd, VISIBLE_HEADER + 2 * u64::from(room.copies)),
        });
        let buffers = Buffers {
            args: rd.uniform_buffer_create(size_of::<LodArgs>() as u32),
            records: storage(rd, u64::from(pieces) * LOD_RECORD_WORDS),
            order: storage(rd, u64::from(pieces)),
            state: storage(rd, LOD_STATE_WORDS),
            views: storage(rd, LOD_VIEWS_WORDS),
            dispatch: indirect(rd, LOD_VIEWS_WORDS),
            work: storage(rd, PIECE_WORK_WORDS),
            work_dispatch: indirect(rd, 3),
            copies,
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
                MultimeshTransformFormat::TRANSFORM_3D,
            )
            .use_indirect(true)
            .done();
        server.multimesh_set_mesh(multimesh, grids.get_rid());
        let identity = [1f32, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
        let transforms = identity.iter().copied().cycle().take(12 * pieces as usize);
        server.multimesh_set_buffer(multimesh, &transforms.collect());
        let instance = server.instance_create2(multimesh, scenario);
        server.instance_geometry_set_cast_shadows_setting(instance, shadows);
        Self {
            room,
            buffers,
            bound: None,
            pieces: image,
            texture,
            multimesh,
            instance,
            commands: server.multimesh_get_command_buffer_rd_rid(multimesh),
        }
    }

    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    pub fn set_material(&self, material: &Gd<ShaderMaterial>) {
        RenderingServer::singleton()
            .instance_geometry_set_material_override(self.instance, material.get_rid());
    }

    pub fn set_bounds(&self, bounds: Aabb) {
        RenderingServer::singleton().multimesh_set_custom_aabb(self.multimesh, bounds);
    }

    /// Where its copies are, once for each change of what is copied.
    pub fn set_copies(&self, rd: &mut Gd<RenderingDevice>, args: &CopyArgs, spheres: &[[f32; 4]]) {
        if let Some(copies) = &self.buffers.copies {
            write(rd, copies.copy_args, std::slice::from_ref(args));
            write(rd, copies.spheres, spheres);
        }
    }

    /// Where it is seen from, before what finds its pieces is recorded.
    pub fn look(&self, rd: &mut Gd<RenderingDevice>, args: &LodArgs, cull: &CullArgs) {
        let buffers = &self.buffers;
        write(rd, buffers.args, std::slice::from_ref(args));
        if let Some(copies) = &buffers.copies {
            write(rd, copies.cull_args, std::slice::from_ref(cull));
            rd.buffer_clear(copies.visible, 0, (VISIBLE_HEADER * 4) as u32);
        }
        let cleared = LOD_CLEARED.start * 4..LOD_CLEARED.end * 4;
        rd.buffer_clear(
            buffers.state,
            cleared.start as u32,
            (cleared.end - cleared.start) as u32,
        );
        rd.buffer_clear(buffers.views, 0, (LOD_VIEWS_WORDS * 4) as u32);
    }

    pub fn is_bound(&self, arena: Rid) -> bool {
        self.bound
            .as_ref()
            .is_some_and(|bound| bound.arena == arena)
    }

    /// Binds everything, unless it still is.
    pub fn bind(&mut self, rd: &mut Gd<RenderingDevice>, passes: &Steps, cull: &Pass, arena: Rid) {
        if self.is_bound(arena) {
            return;
        }
        let storage = |binding, buffer| uniform(UniformType::STORAGE_BUFFER, binding, buffer);
        let constant = |binding, buffer| uniform(UniformType::UNIFORM_BUFFER, binding, buffer);
        let buffers = &self.buffers;
        let mut all: Array<Gd<RdUniform>> = [
            storage(0, arena),
            constant(1, buffers.args),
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
        let mut culled = None;
        if let Some(copies) = &buffers.copies {
            for uniform in [
                storage(3, arena),
                storage(4, arena),
                constant(5, copies.copy_args),
                storage(6, copies.visible),
            ] {
                all.push(&uniform);
            }
            let uniforms = array![
                &storage(0, arena),
                &constant(1, copies.cull_args),
                &storage(2, copies.spheres),
                &storage(3, copies.visible),
                // Only what draws without a prepass writes something there.
                &storage(4, buffers.work),
            ];
            culled = Some(rd.uniform_set_create(&uniforms, cull.shader, 0));
        }
        self.bound = Some(Bound {
            arena,
            cull: culled,
            sets: passes
                .all()
                .map(|pass| rd.uniform_set_create(&all, pass.shader, 0)),
        });
    }

    fn run(&self, rd: &mut Gd<RenderingDevice>, list: i64, passes: &Steps, at: usize) {
        let bound = self.bound.as_ref().expect("bound before");
        rd.compute_list_bind_compute_pipeline(list, passes.all()[at].pipeline);
        rd.compute_list_bind_uniform_set(list, bound.sets[at], 0);
    }

    /// Records step `step` of [`STEPS`]. All surfaces do the same one side by side,
    /// so there is one barrier for all of them.
    pub fn record(
        &self,
        rd: &mut Gd<RenderingDevice>,
        list: i64,
        passes: &Steps,
        cull: &Pass,
        step: Step,
    ) {
        let buffers = &self.buffers;
        let one = |rd: &mut Gd<RenderingDevice>, at| {
            self.run(rd, list, passes, at);
            rd.compute_list_dispatch(list, 1, 1, 1);
        };
        let views = |rd: &mut Gd<RenderingDevice>, at, words: u64| {
            self.run(rd, list, passes, at);
            rd.compute_list_dispatch_indirect(list, buffers.dispatch, (words * 4) as u32);
        };
        match step {
            Step::Cull => {
                let culled = self.bound.as_ref().and_then(|bound| bound.cull);
                if let Some(set) = culled {
                    rd.compute_list_bind_compute_pipeline(list, cull.pipeline);
                    rd.compute_list_bind_uniform_set(list, set, 0);
                    let groups = self.room.copies.div_ceil(64);
                    rd.compute_list_dispatch(
                        list,
                        groups.min(WORKGROUPS_PER_ROW),
                        groups.div_ceil(WORKGROUPS_PER_ROW),
                        1,
                    );
                }
            }
            Step::SplitArgs => one(rd, 0),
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
            Step::Pieces => (buffers.work, buffers.work_dispatch, LOD_BUCKETS, 3),
            _ => (buffers.views, buffers.dispatch, 0, LOD_VIEWS_WORDS),
        };
        rd.buffer_copy(from, to, (at * 4) as u32, 0, (words * 4) as u32);
    }

    /// How many pieces of each size are drawn. Waits for the device: for checks only.
    #[cfg(feature = "check")]
    pub fn drawn(&self, rd: &mut Gd<RenderingDevice>) -> Vec<u32> {
        let bytes = rd.buffer_get_data(self.commands);
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(bytes.as_slice());
        words.chunks(5).map(|draw| draw[1]).collect()
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        let mut server = RenderingServer::singleton();
        server.free_rid(self.instance);
        server.free_rid(self.multimesh);
        self.texture.set_texture_rd_rid(Rid::Invalid);
        let buffers = &self.buffers;
        let copies = buffers.copies.iter().flat_map(|copies| {
            [
                copies.cull_args,
                copies.copy_args,
                copies.spheres,
                copies.visible,
            ]
        });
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
        ];
        for rid in all.into_iter().chain(copies) {
            rd.free_rid(rid);
        }
    }
}

/// What finds the pieces of surfaces, one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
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
/// has to wait for the copy into it, which is no part of a list.
pub(super) const STEPS: [&[Step]; 4] = [
    &[Step::Cull, Step::SplitArgs],
    &[Step::Split, Step::SplitDone],
    &[Step::Look, Step::Buckets, Step::Sort],
    &[Step::Pieces],
];
