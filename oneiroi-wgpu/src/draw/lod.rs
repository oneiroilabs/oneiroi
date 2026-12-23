//! The LOD prepass, which picks the detail of every patch.

use std::num::NonZeroU32;

use oneiroi_core::node::Drawable;

use crate::shader::{
    LOD_BATCH_WORDS, LOD_RECORD_WORDS, LOD_VIEWS_WORDS, LodArgs, LodMethod, LodShader,
    MAX_LOD_LEVEL, eye_of, mirrors,
};

use super::{
    AutoDetail, DrawStage,
    pipelines::{DrawKey, bucket_vertices},
    prepare::{Preparing, ViewMaterials, rows},
    slices::DrawBatches,
    uniforms::{BufferRange, UniformSlot},
    view::Draw,
};
use crate::background::PipelineCache;

/// How many records the LOD prepass has for the pieces of patches which
/// are cut, besides the one every patch has.
pub(super) const LOD_SPLIT_CAPACITY: u32 = 1 << 16;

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
/// array. Those are its [`LodArgs`], for copies the page of the rows,
/// the one of the offsets of the groups, the [`CopyArgs`](crate::shader::CopyArgs) and where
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
            crate::probe(&format!("  {entry}"), || device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((wgsl, entry))),
            }))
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

impl LodBuffers {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            records: Self::storage(device, "Oneiroi Lod Records", 4 * LOD_RECORD_WORDS),
            order: Self::storage(device, "Oneiroi Lod Order", 4),
            state: Self::state(device, 1),
        }
    }

    /// The state of `batches` batches, see [`LOD_BATCH_WORDS`].
    fn state(device: &wgpu::Device, batches: u32) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Lod State"),
            size: 4 * LOD_BATCH_WORDS * u64::from(batches.max(1)),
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

    /// How large the buffer of `records` with a slice table of `table` words
    /// behind them is.
    pub(super) fn record_bytes(records: u32, table: u32) -> u64 {
        4 * (u64::from(records.max(1)) * LOD_RECORD_WORDS + u64::from(table)).next_power_of_two()
    }

    /// Makes the buffers large enough for `records`, the slice table of
    /// `table` words behind them, and the state of `batches` batches.
    pub(super) fn fit(&mut self, device: &wgpu::Device, records: u32, table: u32, batches: u32) {
        let bytes = Self::record_bytes(records, table);
        let records = (records.max(1) as u64).next_power_of_two();
        if self.order.size() < 4 * records || self.records.size() < bytes {
            self.records = Self::storage(device, "Oneiroi Lod Records", bytes);
            self.order = Self::storage(device, "Oneiroi Lod Order", 4 * records);
        }
        if self.state.size() < 4 * LOD_BATCH_WORDS * u64::from(batches.max(1)) {
            self.state = Self::state(device, batches);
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
    /// for where it is. `patches` is how many elements or copies the
    /// prepass goes over, and how many patches those can have.
    pub(super) fn lod_draw(
        &mut self,
        preparing: &Preparing<'_>,
        method: LodMethod,
        auto: AutoDetail,
        materials: &ViewMaterials,
        offset: u32,
        (patches, capacity): (u32, u32),
    ) -> (BufferRange, Draw) {
        let (index, view) = (preparing.index, preparing.view);
        // Room for the pieces of patches which are cut: a patch which has
        // none left stays whole.
        let (split_capacity, max_split) = match preparing.drawable.split {
            true => (self.split_room, LodShader::MAX_SPLIT),
            false => (0, 1),
        };
        let batches = materials.batch_count();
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
            max_level: auto.max_level.min(match method {
                LodMethod::MeshShader => LodShader::MESH_MAX_LEVEL,
                LodMethod::VertexPulling => MAX_LOD_LEVEL,
            }),
            debug: auto.colors as u32,
            patches,
            capacity,
            split_capacity,
            max_split,
            slices: materials.batches.as_ref().map_or(0, DrawBatches::slices),
            batches,
            mirrored: mirrors(view.view_projection) as u32,
            _padding: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Args, &args);

        let slot = &mut self.views[index];
        let buffers = slot
            .lod
            .get_or_insert_with(|| LodBuffers::new(preparing.device));
        let table = match &materials.batches {
            Some(batches) => &batches.table[..],
            None => &[],
        };
        let records = capacity + split_capacity;
        buffers.fit(preparing.device, records, table.len() as u32, batches);
        // The slice table behind the records, written again only when it or
        // where it goes changes.
        if !table.is_empty() {
            let at = u64::from(records) * LOD_RECORD_WORDS;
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
                vertices: self
                    .bucket_vertices
                    .get_or_insert_with(|| bucket_vertices(preparing.device))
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
