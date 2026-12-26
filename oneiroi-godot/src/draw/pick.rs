//! Finding what is under the mouse.

use std::collections::{HashMap, HashSet};

use godot::{
    classes::{RdUniform, RenderingDevice, rendering_device::UniformType},
    prelude::*,
};
use oneiroi::{
    glam::{Mat4, Vec2},
    node::Drawable,
    shaders::{PICK_WORK_WORDS, PIECE_DRAWS, PickArgs, PieceRows, pick_pieces, picked_at},
};

use super::{
    ShownId,
    draw_group::{DrawGroup, Drawn},
    surface::{indirect, storage},
};
use crate::device::{
    pipelines::{self, Pass},
    uniform,
};

/// A point of the picture of a camera, from -1 to 1 with `y` up.
#[derive(Clone, Copy)]
pub(super) struct Point {
    pub clip_from_world: Mat4,
    pub ndc: Vec2,
}

/// The passes for each type, and whether the view makes its references. The editor makes them
/// ahead of the first click, a game never has them.
#[derive(Default)]
pub(super) struct Picker {
    passes: HashMap<(&'static str, bool), Option<[Pass; 2]>>,
    /// Those which are still to come.
    answers: Vec<Gd<OneiroiAnswer>>,
}

/// Waits for what the device found. It is an object of Godot, and not a closure given to the
/// device: that has it until it draws again, or until it is freed when Godot quits. By then
/// this library is gone, and freeing a closure of it crashed.
#[derive(GodotClass)]
#[class(no_init, internal, base=RefCounted)]
struct OneiroiAnswer {
    /// What it is told to, once.
    found: Option<Box<dyn FnOnce(&[u8])>>,
}

#[godot_api]
impl OneiroiAnswer {
    #[func]
    fn come(&mut self, bytes: PackedByteArray) {
        if let Some(found) = self.found.take() {
            found(bytes.as_slice());
        }
    }
}

/// What is dispatched for a group.
struct Dispatched {
    passes: [Pass; 2],
    sets: [Rid; 2],
    work: Rid,
    indirect: Rid,
}

impl Picker {
    fn passes(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        drawable: &Drawable,
        scattered: bool,
    ) -> Option<[Pass; 2]> {
        let name = drawable.ty.name;
        *self.passes.entry((name, scattered)).or_insert_with(|| {
            let rows = match scattered {
                true => PieceRows::View,
                false => PieceRows::Values,
            };
            pick_pieces(drawable, rows)
                .and_then(|wgsl| {
                    pipelines::entries_alone(rd, name, &wgsl, ["cs_pick_args", "cs_pick"])
                })
                .inspect_err(|error| godot_error!("oneiroi: {error}"))
                .ok()
        })
    }

    /// One of `groups` of a type which has no passes yet.
    fn missing(&self, groups: &[DrawGroup]) -> Option<Drawn> {
        let mut drawn = groups.iter().filter_map(DrawGroup::drawn_by_camera);
        drawn.find(|drawn| {
            let known = (drawn.drawable.ty.name, drawn.rows.is_some());
            !self.passes.contains_key(&known)
        })
    }

    pub fn is_ready(&self, groups: &[DrawGroup]) -> bool {
        self.missing(groups).is_none()
    }

    /// Makes the passes for one type of `groups` which has none yet, as each takes long
    /// enough to be felt.
    pub fn get_ready(&mut self, rd: &mut Gd<RenderingDevice>, groups: &[DrawGroup]) {
        if let Some(drawn) = self.missing(groups) {
            self.passes(rd, &drawn.drawable, drawn.rows.is_some());
        }
    }

    /// See [`SurfaceStage::pick`](super::SurfaceStage::pick), of those of `seen`.
    pub fn pick(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        groups: &[DrawGroup],
        seen: &HashSet<ShownId>,
        words: Rid,
        point: Point,
        found: impl FnOnce(Option<(ShownId, Vector3)>) + 'static,
    ) {
        let groups: Vec<_> = groups
            .iter()
            .filter(|group| group.shown.iter().any(|(id, _)| seen.contains(id)))
            .filter_map(|group| Some((group, group.drawn_by_camera()?)))
            .collect();
        let shown: Vec<ShownId> = groups
            .iter()
            .flat_map(|(group, _)| group.shown.iter().map(|(id, _)| *id))
            .collect();
        if shown.is_empty() {
            return found(None);
        }
        let hits = storage(rd, shown.len() as u64);
        rd.buffer_clear(hits, 0, (shown.len().max(4) * 4) as u32);
        let mut dispatched = Vec::new();
        let mut buffers = vec![hits];
        let mut first = 0;
        for (group, drawn) in &groups {
            let start = first;
            first += group.shown.len() as u32;
            let Some(passes) = self.passes(rd, &drawn.drawable, drawn.rows.is_some()) else {
                continue;
            };
            let clip = point.clip_from_world * drawn.world;
            let args = PickArgs::new(clip, point.ndc, start, drawn.front, drawn.apart);
            let args = PackedByteArray::from(bytemuck::bytes_of(&args));
            let args = {
                let mut make = rd.uniform_buffer_create_ex(args.len() as u32);
                make = make.data(&args);
                make.done()
            };
            let work = storage(rd, PICK_WORK_WORDS);
            let indirect = indirect(rd, PICK_WORK_WORDS);
            buffers.extend([args, work, indirect]);
            let mut all: Array<Gd<RdUniform>> = array![
                &uniform(UniformType::TEXTURE, 11, drawn.pieces),
                &uniform(UniformType::TEXTURE, 14, words),
                &uniform(UniformType::TEXTURE, 15, drawn.places),
                &uniform(UniformType::UNIFORM_BUFFER, 18, args),
                &uniform(UniformType::STORAGE_BUFFER, 19, hits),
                &uniform(UniformType::STORAGE_BUFFER, 20, work),
                &uniform(UniformType::STORAGE_BUFFER, 21, drawn.draws),
            ];
            if let Some(rows) = drawn.rows {
                all.push(&uniform(UniformType::TEXTURE, 17, rows));
            }
            dispatched.push(Dispatched {
                passes,
                sets: passes.map(|pass| rd.uniform_set_create(&all, pass.shader, 0)),
                work,
                indirect,
            });
        }
        // RDNA Performance Guide: all groups side by side, with one barrier between both.
        let list = rd.compute_list_begin();
        for group in &dispatched {
            rd.compute_list_bind_compute_pipeline(list, group.passes[0].pipeline);
            rd.compute_list_bind_uniform_set(list, group.sets[0], 0);
            rd.compute_list_dispatch(list, 1, 1, 1);
        }
        rd.compute_list_end();
        for group in &dispatched {
            let bytes = (PICK_WORK_WORDS * 4) as u32;
            rd.buffer_copy(group.work, group.indirect, 0, 0, bytes);
        }
        let list = rd.compute_list_begin();
        for group in &dispatched {
            rd.compute_list_bind_compute_pipeline(list, group.passes[1].pipeline);
            rd.compute_list_bind_uniform_set(list, group.sets[1], 0);
            for draw in 0..PIECE_DRAWS {
                set_draw(rd, list, draw);
                rd.compute_list_dispatch_indirect(list, group.indirect, draw * 12);
            }
        }
        rd.compute_list_end();

        let answer = move |bytes: &[u8]| {
            let depths: Vec<f32> = bytemuck::pod_collect_to_vec(bytes);
            let hits = shown.iter().zip(depths).filter(|(_, depth)| *depth > 0.0);
            let closest = hits.max_by(|(_, a), (_, b)| a.total_cmp(b));
            found(closest.map(|(id, depth)| {
                let at = picked_at(point.clip_from_world, point.ndc, depth);
                (*id, Vector3::new(at.x, at.y, at.z))
            }));
        };
        let answer = Gd::from_object(OneiroiAnswer {
            found: Some(Box::new(answer)),
        });
        self.answers.retain(|answer| answer.bind().found.is_some());
        // Godot copies them within this frame, and frees them after the frames which use them.
        rd.buffer_get_data_async(hits, &answer.callable("come"));
        self.answers.push(answer);
        for buffer in buffers {
            rd.free_rid(buffer);
        }
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        for pass in self
            .passes
            .drain()
            .filter_map(|(_, passes)| passes)
            .flatten()
        {
            rd.free_rid(pass.shader);
        }
    }
}

fn set_draw(rd: &mut Gd<RenderingDevice>, list: i64, draw: u32) {
    let words = [draw, 0, 0, 0];
    let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&words));
    rd.compute_list_set_push_constant(list, &bytes, bytes.len() as u32);
}
