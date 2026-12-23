//! Recording the dispatches of all levels, and handing them over as one compute
//! list.

use godot::{
    classes::{RdUniform, rendering_device::UniformType},
    prelude::*,
};
use oneiroi::{compute::ArenaDispatch, device::Runs};

use super::{GodotExecutor, pipelines::Pass};

struct Dispatch {
    pass: Pass,
    /// The word its calls start at.
    calls: u32,
    groups: (u32, u32),
    /// Whether what comes after reads what this step made.
    barrier: bool,
}

/// What was recorded and not handed over yet.
#[derive(Default)]
pub(super) struct Recorded {
    dispatches: Vec<Dispatch>,
    /// The calls of all of them, one after the other.
    calls: Vec<u32>,
    /// Where the calls go on the device.
    buffer: Option<Rid>,
    buffer_words: usize,
    /// The arena and the calls, bound for every pipeline alike.
    bindings: Option<Rid>,
}

impl Recorded {
    pub fn is_empty(&self) -> bool {
        self.dispatches.is_empty()
    }

    pub fn buffer(&self) -> Rid {
        self.buffer.unwrap_or(Rid::Invalid)
    }

    /// A buffer was made again. Godot freed what bound the old one with it.
    pub fn forget_bindings(&mut self) {
        self.bindings = None;
    }
}

impl GodotExecutor {
    fn pass_of(&self, runs: Runs) -> Pass {
        let pass = match runs {
            Runs::Kernel { node, pass } => self.pipelines[node.id]
                .as_ref()
                .and_then(|pipeline| pipeline.passes[pass]),
            Runs::Gather => self.gather.as_ref().and_then(|gather| gather.passes[0]),
        };
        pass.expect("only what is ready is planned")
    }

    /// Takes what the level dispatches, in the order of its steps.
    pub(super) fn record_level(&mut self) {
        if self.plan.level.is_empty() {
            return;
        }
        let start = self.plan.phases.start();
        let mut level = std::mem::take(&mut self.plan.level);
        for step in level.steps() {
            for dispatch in step {
                let range = dispatch.calls.start as usize..dispatch.calls.end as usize;
                let calls = &level.calls()[range];
                let at = self.recorded.calls.len();
                self.recorded.calls.extend_from_slice(calls);
                let calls = &mut self.recorded.calls[at..];
                // The kernels want the word a page starts at.
                let place = |page: &mut u32| {
                    let start = self.arena.start(*page);
                    *page = start.expect("only what is reachable is planned");
                };
                match dispatch.runs {
                    // Triples of page, offset and length.
                    Runs::Kernel { .. } => calls.iter_mut().step_by(3).for_each(place),
                    // Page, offset and length, page and offset, and how a word is moved.
                    Runs::Gather => calls
                        .as_chunks_mut::<7>()
                        .0
                        .iter_mut()
                        .flat_map(|call| call.iter_mut().step_by(3).take(2))
                        .for_each(place),
                }
                self.recorded.dispatches.push(Dispatch {
                    pass: self.pass_of(dispatch.runs),
                    calls: at as u32,
                    groups: dispatch.groups,
                    barrier: false,
                });
            }
            // The next step, or the next level, reads what this one made.
            if let Some(last) = self.recorded.dispatches.last_mut() {
                last.barrier = true;
            }
        }
        level.clear();
        self.plan.level = level;
        self.plan.phases.since("record", start);
    }

    /// Hands over all work which was recorded, as one compute list.
    pub(super) fn hand_over(&mut self) {
        // Joins wait for the work after them.
        self.record_level();
        if self.recorded.is_empty() {
            return;
        }
        let start = self.plan.phases.start();
        let bindings = self.upload_calls();
        let mut dispatches = std::mem::take(&mut self.recorded.dispatches);
        let last = dispatches.len() - 1;
        let rd = &mut self.rd;
        let list = rd.compute_list_begin();
        let mut immediates = PackedByteArray::new();
        immediates.resize(size_of::<ArenaDispatch>());
        let mut bound = Rid::Invalid;
        for (index, dispatch) in dispatches.iter().enumerate() {
            if bound != dispatch.pass.pipeline {
                bound = dispatch.pass.pipeline;
                rd.compute_list_bind_compute_pipeline(list, bound);
                rd.compute_list_bind_uniform_set(list, bindings, 0);
            }
            let call = ArenaDispatch {
                calls: dispatch.calls,
                _padding: [0; 3],
            };
            immediates
                .as_mut_slice()
                .copy_from_slice(bytemuck::bytes_of(&call));
            rd.compute_list_set_push_constant(list, &immediates, immediates.len() as u32);
            let (x, y) = dispatch.groups;
            rd.compute_list_dispatch(list, x, y, 1);
            // RDNA Performance Guide: one barrier for all which has to wait, never
            // one for each dispatch.
            if dispatch.barrier && index < last {
                rd.compute_list_add_barrier(list);
            }
        }
        rd.compute_list_end();
        self.plan.stats.dispatches += dispatches.len();
        self.plan.stats.passes += 1;
        dispatches.clear();
        self.recorded.dispatches = dispatches;
        self.recorded.calls.clear();
        if self.local {
            self.rd.submit();
            self.rd.sync();
        }
        self.plan.stats.submits += 1;
        self.plan.phases.since("submit", start);
    }

    /// Brings the calls over, and returns what binds them and the arena.
    fn upload_calls(&mut self) -> Rid {
        let recorded = &mut self.recorded;
        let words = recorded.calls.len();
        if recorded.buffer_words < words {
            let room = words.next_power_of_two().max(1 << 14);
            let new = self.rd.storage_buffer_create((room * 4) as u32);
            if let Some(old) = recorded.buffer.replace(new) {
                self.rd.free_rid(old);
            }
            recorded.buffer_words = room;
            recorded.forget_bindings();
            self.plan.stats.buffers += 1;
        }
        let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&recorded.calls));
        let calls = recorded.buffer();
        self.rd.buffer_update(calls, 0, bytes.len() as u32, &bytes);
        *recorded.bindings.get_or_insert_with(|| {
            let uniforms = [self.arena.buffer(), calls];
            let uniforms = uniforms.into_iter().enumerate().map(|(binding, buffer)| {
                let mut uniform = RdUniform::new_gd();
                uniform.set_uniform_type(UniformType::STORAGE_BUFFER);
                uniform.set_binding(binding as i32);
                uniform.add_id(buffer);
                uniform
            });
            let uniforms: Array<Gd<RdUniform>> = uniforms.collect();
            let gather = self.gather.as_ref().and_then(|gather| gather.passes[0]);
            // Bound the same for every shader, so any will do.
            let shader = gather.expect("nothing runs without it").shader;
            self.rd.uniform_set_create(&uniforms, shader, 0)
        })
    }
}
