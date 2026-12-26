//! The LOD prepass, which picks the detail of every patch.

use std::num::NonZeroU32;

use oneiroi_core::node::Drawable;
use oneiroi_shaders::{
    LOD_DRAW_BATCH_WORDS, LOD_RECORD_WORDS, LOD_VIEWS_WORDS, LodArgs, LodMethod, LodShader,
    MAX_DETAIL_LEVEL, eye_of, mirrors,
};

use super::{
    AutoDetail, DrawStage,
    pipelines::{DrawKey, GridBuffers},
    prepare::{Preparing, ViewMaterials, rows},
    slices::DrawBatches,
    uniforms::{BufferRange, UniformSlot},
    view::Draw,
};
use crate::background::PipelineCache;

/// How many records the LOD prepass has for the pieces of patches which
/// are cut, besides the one every patch has.
pub(super) const LOD_SPLIT_CAPACITY: u32 = 1 << 16;

/// How many patches of references a view looks at at most, if the others can be
/// drawn with a single step.
pub(super) const MOST_LOOKED_AT: u32 = (1 << 20) - LOD_SPLIT_CAPACITY;

/// The least of it a view is left with when many share it: 32 patches cut
/// as far as they can be.
pub(super) const LOD_LEAST_SPLIT: u32 = 32 * LodShader::MAX_SPLIT * LodShader::MAX_SPLIT;

/// The bindings of what the LOD prepass finds, see [`LodShader`]: written
/// by the prepass, read by the draw.
pub(super) fn lod_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
    read_only: bool,
) -> [wgpu::BindGroupLayoutEntry; 3] {
    let storage = wgpu::BufferBindingType::Storage { read_only };
    [buffer(7, storage), buffer(8, storage), buffer(9, storage)]
}

/// The pipelines of the LOD prepass of a type, see [`LodShader`].
#[derive(Clone)]
pub(super) struct Prepass {
    layout: wgpu::BindGroupLayout,
    /// How many views one dispatch goes over at most: the elements of
    /// each binding array, or `None` where there are none and it goes over
    /// one view at a time.
    pub(super) views: Option<u32>,
    pub(super) split_args: wgpu::ComputePipeline,
    pub(super) split: wgpu::ComputePipeline,
    pub(super) split_done: wgpu::ComputePipeline,
    pub(super) look: wgpu::ComputePipeline,
    pub(super) buckets: wgpu::ComputePipeline,
    pub(super) sort: wgpu::ComputePipeline,
}

/// How many views one dispatch of the LOD prepass goes over at most, each
/// with an element of each of the 8 binding arrays. `None` where the
/// device has no binding arrays: then it goes over one at a time.
pub(super) fn prepass_views(device: &wgpu::Device) -> Option<u32> {
    let views = device.limits().max_binding_array_elements_per_shader_stage / 8;
    (device.features().contains(crate::FEATURES) && views > 0).then_some(views.min(32))
}

/// What a surface which picks its own detail has besides its draw.
#[derive(Clone)]
pub(super) struct LodPipelines {
    pub(super) prepass: Prepass,
}

/// What a view needs for the LOD prepass: the records, the sorted list,
/// the state, and where the workgroups which go over the records are
/// copied to.
#[derive(Clone)]
pub(super) struct LodBuffers {
    pub(super) records: wgpu::Buffer,
    order: wgpu::Buffer,
    pub(super) state: wgpu::Buffer,
}

/// What the LOD prepass of a view binds, see [`LodShader`]: the page,
/// which all views of a dispatch share, and an element of each binding
/// array. Those are its [`LodArgs`], for references the page of the rows,
/// the one of the offsets of the groups, the [`ReferenceArgs`](oneiroi_shaders::ReferenceArgs) and where
/// the visible ones are, and then the records, the sorted list and the
/// state.
pub(super) struct ViewPrepass {
    pub(super) page: wgpu::Buffer,
    pub(super) buffers: Vec<BufferRange>,
}

/// The views of a type which go through the LOD prepass together, each
/// step of all of them a single dispatch, and what they share. Kept from
/// one frame to the next while the same views go through it.
pub(super) struct PrepassViews {
    key: DrawKey,
    page: wgpu::Buffer,
    /// What each of the views binds, see [`ViewPrepass`].
    views: Vec<Vec<BufferRange>>,
    pub(super) bind_group: wgpu::BindGroup,
    /// How many workgroups each step takes, [`LOD_VIEWS_WORDS`].
    pub(super) args: wgpu::Buffer,
    /// The same, copied before each step which is dispatched from it: one
    /// buffer can not be written by a dispatch and say how large it is at
    /// the same time.
    pub(super) dispatch: wgpu::Buffer,
}

impl Prepass {
    pub(super) fn new(
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        drawable: &Drawable,
        wgsl: &str,
    ) -> Self {
        let views = prepass_views(device);
        let array = views.and_then(NonZeroU32::new);
        let entry = |binding, read_only, count| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                // Without binding arrays the arguments are uniforms, as in
                // the draw.
                ty: match (binding, array) {
                    (1 | 5, None) => wgpu::BufferBindingType::Uniform,
                    _ => wgpu::BufferBindingType::Storage { read_only },
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count,
        };
        let mut entries = vec![entry(0, true, None), entry(1, true, array)];
        if drawable.ty.prototype.is_some() {
            entries.extend([3, 4, 5, 6].map(|binding| entry(binding, true, array)));
        }
        entries.extend([7, 8, 9].map(|binding| entry(binding, false, array)));
        entries.push(entry(10, false, None));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(drawable.ty.name),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(drawable.ty.name),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(drawable.ty.name),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((wgsl, entry))),
            })
        };
        Self {
            views,
            split_args: pipeline("cs_split_args"),
            split: pipeline("cs_split"),
            split_done: pipeline("cs_split_done"),
            look: pipeline("cs_look"),
            buckets: pipeline("cs_buckets"),
            sort: pipeline("cs_sort"),
            layout,
        }
    }
}

/// How large a buffer can be and still be bound as a whole.
fn most_bytes(limits: &wgpu::Limits) -> u64 {
    limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size)
}

/// How much the LOD prepass of a view has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LodRoom {
    /// See [`LodArgs::patches`].
    patches: u32,
    /// See [`LodArgs::capacity`].
    looked_at: u32,
    /// See [`LodArgs::split_capacity`].
    split: u32,
}

impl LodRoom {
    /// For `patches` in all, whether they are seen or not, and `split` extra
    /// pieces. If they can be drawn with a `single_step`, those which are small
    /// on screen need no record, only a place in the sorted list, and
    /// [`MOST_LOOKED_AT`] records are enough. No buffer gets larger than
    /// `limits` allow, with a slice table of `table` words behind the records:
    /// patches beyond that are left out.
    fn new(patches: u64, split: u32, single_step: bool, table: u32, limits: &wgpu::Limits) -> Self {
        // The highest bit of an entry of the sorted list is taken.
        let words = (most_bytes(limits) / 4).min(1 << 31);
        // The buffer has a power of two of words for the table.
        let table = u64::from(table).next_power_of_two();
        let most_records = words.saturating_sub(table) / LOD_RECORD_WORDS;
        let split = u64::from(split).min(most_records / 2);
        let patches = patches.min(words - split);
        let most_looked_at = match single_step {
            true => u64::from(MOST_LOOKED_AT).min(most_records - split),
            false => most_records - split,
        };
        Self {
            patches: patches as u32,
            looked_at: patches.min(most_looked_at) as u32,
            split: split as u32,
        }
    }

    fn record_words(&self) -> u64 {
        (u64::from(self.looked_at) + u64::from(self.split)) * LOD_RECORD_WORDS
    }

    /// How many entries the sorted list has.
    fn order(&self) -> u64 {
        u64::from(self.patches) + u64::from(self.split)
    }
}

impl LodBuffers {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            records: Self::storage(device, "Oneiroi Lod Records", 4 * LOD_RECORD_WORDS),
            order: Self::storage(device, "Oneiroi Lod Order", 4),
            state: Self::state(device, 1),
        }
    }

    /// The state of `draw_batches` draw batches, see [`LOD_DRAW_BATCH_WORDS`].
    fn state(device: &wgpu::Device, draw_batches: u32) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Lod State"),
            size: 4 * LOD_DRAW_BATCH_WORDS * u64::from(draw_batches.max(1)),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            // The records take the slice table behind them.
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Makes the buffers large enough for `room`, the slice table of `table`
    /// words behind its records, and the state of `draw_batches` draw batches.
    fn fit(&mut self, device: &wgpu::Device, room: &LodRoom, table: u32, draw_batches: u32) {
        let most = most_bytes(&device.limits());
        // The next power of two, so that something which grows step by step
        // does not need new ones each time.
        let fit = |buffer: &mut wgpu::Buffer, label, words: u64, table: u64| {
            if buffer.size() < 4 * (words + table) {
                let words = words.next_power_of_two() + table.next_power_of_two();
                *buffer = Self::storage(device, label, (4 * words).min(most));
            }
        };
        let table = u64::from(table);
        fit(
            &mut self.records,
            "Oneiroi Lod Records",
            room.record_words(),
            table,
        );
        fit(&mut self.order, "Oneiroi Lod Order", room.order(), 0);
        if self.state.size() < 4 * LOD_DRAW_BATCH_WORDS * u64::from(draw_batches.max(1)) {
            self.state = Self::state(device, draw_batches);
        }
    }

    pub(super) fn buffers(&self) -> [&wgpu::Buffer; 3] {
        [&self.records, &self.order, &self.state]
    }

    pub(super) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        [
            wgpu::BindGroupEntry {
                binding: 7,
                resource: self.records.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: self.order.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: self.state.as_entire_binding(),
            },
        ]
    }
}

impl DrawStage {
    /// Draws elements from `offset` on, each patch as fine as `auto` asks
    /// for where it is. `patches` is how many there are at most, seen or not,
    /// and whether all of them can be drawn with a [single
    /// step](Drawable::single_step).
    pub(super) fn lod_draw(
        &mut self,
        preparing: &Preparing<'_>,
        method: LodMethod,
        auto: AutoDetail,
        materials: &ViewMaterials,
        offset: u32,
        (patches, single_step): (u64, bool),
    ) -> (BufferRange, Draw) {
        let (index, view) = (preparing.index, preparing.view);
        // Room for the pieces of patches which are cut: a patch which has
        // none left stays whole.
        let (split_capacity, max_split) = match preparing.drawable.split {
            true => (self.split_room, LodShader::MAX_SPLIT),
            false => (0, 1),
        };
        let draw_batches = materials.draw_batch_count();
        let table = match &materials.draw_batches {
            Some(draw_batches) => &draw_batches.table[..],
            None => &[],
        };
        let table_words = table.len() as u32;
        let limits = preparing.device.limits();
        let room = LodRoom::new(patches, split_capacity, single_step, table_words, &limits);
        let args = LodArgs {
            view_projection: view.view_projection.to_cols_array_2d(),
            light: view.light.extend(0.0).to_array(),
            color: view.color.extend(1.0).to_array(),
            // A material seen from both sides turns nothing away.
            eye: match materials.one_sided {
                true => eye_of(view.view_projection),
                false => [0.0; 4],
            },
            world: rows(view.world),
            viewport: preparing.viewport(),
            // 0 would ask for more steps than any number.
            error: auto.error.max(1e-3),
            offset,
            max_detail_level: auto.max_detail_level.min(match method {
                LodMethod::MeshShader => LodShader::MESH_MAX_DETAIL_LEVEL,
                LodMethod::VertexPulling => MAX_DETAIL_LEVEL,
            }),
            debug: auto.colors as u32,
            patches: room.patches,
            capacity: room.looked_at,
            split_capacity: room.split,
            max_split,
            slices: materials
                .draw_batches
                .as_ref()
                .map_or(0, DrawBatches::slices),
            draw_batches,
            mirrored: mirrors(view.view_projection) as u32,
            _padding: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Args, &args);

        let slot = &mut self.views[index];
        let buffers = slot
            .lod
            .get_or_insert_with(|| LodBuffers::new(preparing.device));
        buffers.fit(preparing.device, &room, table_words, draw_batches);
        // The slice table behind the records, written again only when it or
        // where it goes changes.
        if !table.is_empty() {
            let at = room.record_words();
            let written = slot
                .slice_table
                .as_ref()
                .is_some_and(|(records, of, words)| {
                    *records == buffers.records && *of == at && words[..] == *table
                });
            if !written {
                let words = bytemuck::cast_slice(table);
                preparing
                    .queue
                    .write_buffer(&buffers.records, at * 4, words);
                slot.slice_table = Some((buffers.records.clone(), at, table.to_vec()));
            }
        }
        let state = buffers.state.clone();
        let draw = match method {
            LodMethod::MeshShader => Draw::Tasks { state },
            LodMethod::VertexPulling => Draw::Buckets {
                state,
                grid: self
                    .grid_buffers
                    .get_or_insert_with(|| GridBuffers::new(preparing.device))
                    .clone(),
            },
        };
        (args, draw)
    }
}

impl PrepassViews {
    pub(super) fn new(
        device: &wgpu::Device,
        prepass: &Prepass,
        key: DrawKey,
        page: &wgpu::Buffer,
        views: &[&ViewPrepass],
    ) -> Self {
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 4 * LOD_VIEWS_WORDS,
                usage,
                mapped_at_creation: false,
            })
        };
        let args = buffer(
            "Oneiroi Lod Views",
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let dispatch = buffer(
            "Oneiroi Lod Dispatch",
            wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
        );
        // The bindings of the arrays, in the order of `ViewPrepass::buffers`.
        let bindings: &[u32] = match views[0].buffers.len() {
            4 => &[1, 7, 8, 9],
            _ => &[1, 3, 4, 5, 6, 7, 8, 9],
        };
        let arrays: Vec<Vec<wgpu::BufferBinding>> = (0..bindings.len())
            .map(|at| {
                views
                    .iter()
                    .map(|view| view.buffers[at].binding())
                    .collect()
            })
            .collect();
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: page.as_entire_binding(),
        }];
        entries.extend(bindings.iter().zip(&arrays).map(|(&binding, array)| {
            wgpu::BindGroupEntry {
                binding,
                resource: match prepass.views {
                    Some(_) => wgpu::BindingResource::BufferArray(array),
                    None => wgpu::BindingResource::Buffer(array[0].clone()),
                },
            }
        }));
        entries.push(wgpu::BindGroupEntry {
            binding: 10,
            resource: args.as_entire_binding(),
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Lod Prepass"),
            layout: &prepass.layout,
            entries: &entries,
        });
        Self {
            key,
            page: page.clone(),
            views: views.iter().map(|view| view.buffers.clone()).collect(),
            bind_group,
            args,
            dispatch,
        }
    }

    pub(super) fn is_for(&self, key: DrawKey, page: &wgpu::Buffer, views: &[&ViewPrepass]) -> bool {
        self.key == key
            && self.page == *page
            && self.views.len() == views.len()
            && self.views.iter().zip(views).all(|(a, b)| *a == b.buffers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How large the buffers for `room` get, in bytes, and what an exact fit takes.
    fn fits(room: &LodRoom, table: u32, limits: &wgpu::Limits) {
        let most = most_bytes(limits);
        assert!(
            4 * (room.record_words() + u64::from(table)) <= most,
            "{room:?}"
        );
        assert!(4 * room.order() <= most, "{room:?}");
    }

    /// Many trees: 672,000 blossoms of 13 patches each. All of them are drawn,
    /// and only some need a record.
    #[test]
    fn small_references_take_a_place_and_no_record() {
        let limits = wgpu::Limits::default();
        let patches = 672_000 * 13;
        let room = LodRoom::new(patches, LOD_SPLIT_CAPACITY, true, 0, &limits);
        assert_eq!(u64::from(room.patches), patches);
        assert_eq!(room.looked_at, MOST_LOOKED_AT);
        fits(&room, 0, &limits);
        // As few as before while there are few.
        let few = LodRoom::new(500, LOD_SPLIT_CAPACITY, true, 0, &limits);
        assert_eq!((few.patches, few.looked_at), (500, 500));
    }

    #[test]
    fn no_buffer_gets_larger_than_the_device_allows() {
        let small = wgpu::Limits {
            max_storage_buffer_binding_size: 1 << 20,
            ..Default::default()
        };
        let buffers = wgpu::Limits {
            max_storage_buffer_binding_size: 1 << 32,
            max_buffer_size: 1 << 24,
            ..Default::default()
        };
        let large = wgpu::Limits {
            max_storage_buffer_binding_size: 1 << 40,
            max_buffer_size: 1 << 40,
            ..Default::default()
        };
        for limits in [small, buffers, wgpu::Limits::default()] {
            for table in [0, 3, 5000] {
                for single_step in [false, true] {
                    for patches in [1, 1 << 20, 1 << 25, u64::MAX] {
                        let split = LOD_SPLIT_CAPACITY;
                        let room = LodRoom::new(patches, split, single_step, table, &limits);
                        assert!(room.looked_at > 0 && room.looked_at <= room.patches);
                        fits(&room, table, &limits);
                    }
                }
            }
        }
        // An entry of the sorted list has a bit less than a word for the patch.
        let most = LodRoom::new(u64::MAX, LOD_SPLIT_CAPACITY, true, 0, &large);
        assert!(most.order() <= 1 << 31);
    }
}
