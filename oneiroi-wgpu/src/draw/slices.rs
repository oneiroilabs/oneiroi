//! Slices of one value drawn with materials of their own, in one view.
//!
//! A joined value is drawn as a whole: the LOD prepass finds the slice of
//! every patch in a table behind its records, sorts it into the batch of
//! the pipeline of its material, and every batch is one draw. Materials
//! of the same structure share a pipeline, so they share a batch: each
//! pixel reads the constants of its own material, whose entries start
//! where the prepass wrote into its record.

use std::ops::Range;

use oneiroi_core::{
    node::Drawable,
    shader::{Images as Access, LOD_BATCH_WORDS, LOD_MAX_BATCHES, MATERIAL_BINDING},
};

use super::{
    DrawStage,
    bound::Bound,
    material::{
        CONSTANT_REF_BYTES, ConstantRef, MaterialRead, UsedMaterial, ViewMaterial, image_slots,
        page_slots,
    },
    pipelines::{Kind, MaterialKey, Pass},
    view::BindKey,
};
use crate::images::{ImageId, Images, page_count};

/// A slice of the patches of a view, see [`DrawStage::use_slices`]: from
/// patch `first` on up to where the next slice starts, drawn with
/// `material`, or with none.
#[derive(Clone, Copy)]
pub struct ViewSlice<'a> {
    pub first: u32,
    pub material: Option<ViewMaterial<'a>>,
}

pub(super) struct UsedSlice {
    first: u32,
    material: Option<UsedMaterial>,
}

/// A batch of the slices of a view, a draw: the pipeline of its material, or
/// `None` for the type's own, where images are bound with every draw the
/// ones its draw binds, the pages its constants are in, and where its
/// entries start in the table and how many there are. Slices share a batch
/// only if they read the same constants from the same place, so that all
/// pixels of a draw read the same: a GPU loads what is the same for all
/// of them once and all at once, and what may differ one after another.
struct DrawBatch {
    key: Option<MaterialKey>,
    images: Vec<ImageId>,
    pages: Vec<wgpu::Buffer>,
    constants: Range<u32>,
}

/// How the slices of a view are drawn this frame: the batches and the slice
/// table the prepass sorts the patches with.
pub(super) struct DrawBatches {
    draws: Vec<DrawBatch>,
    /// The slice table, see [`LOD_SLICE_WORDS`](oneiroi_core::shader::LOD_SLICE_WORDS).
    pub(super) table: Vec<u32>,
    /// How many slices there are.
    slices: u32,
    /// Where the constants of all batches are, see
    /// [`MATERIAL_BINDING`], each batch's where a binding may start.
    constants: Vec<ConstantRef>,
}

impl DrawBatches {
    pub(super) fn count(&self) -> u32 {
        self.draws.len() as u32
    }

    pub(super) fn slices(&self) -> u32 {
        self.slices
    }

    /// Whether any batch is drawn with a material.
    pub(super) fn has_material(&self) -> bool {
        self.draws.iter().any(|batch| batch.key.is_some())
    }
}

/// The draw of a batch: the pipeline of its material, or the type's own,
/// its bind group, and where its state starts, in bytes, which its
/// indirect draw reads.
pub(super) struct BatchDraw {
    pub(super) material: Option<MaterialKey>,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) block: u64,
}

/// What a view draws its slices with this frame.
pub(super) struct BatchDraws {
    pub(super) draws: Vec<BatchDraw>,
}

/// What the bind group of a batch is made of.
#[derive(PartialEq)]
pub(super) struct BatchBindKey {
    /// What the view binds without a material.
    base: BindKey,
    pipeline: Option<MaterialKey>,
    read: Option<BatchRead>,
}

/// What a batch reads its constants and images from.
#[derive(PartialEq)]
struct BatchRead {
    material: MaterialRead,
    /// Which of the table are its own.
    constants: Range<u32>,
}

impl DrawStage {
    /// Draws the value of view `index` in slices from the next time it is
    /// prepared on: `slices` ordered by where they start, the first at patch
    /// 0, each with a material of its own or with none. A value which
    /// picks its own detail is drawn in one draw for every pipeline its
    /// materials have, however many slices there are; anything else is
    /// drawn without materials.
    pub fn use_slices(&mut self, index: usize, slices: &[ViewSlice<'_>]) {
        if let [slice] = slices {
            self.use_material(index, slice.material);
            return;
        }
        self.use_material(index, None);
        if self.slices.len() <= index {
            self.slices.resize_with(index + 1, Vec::new);
        }
        // The vectors of the last frame are used again: most frames draw
        // the same slices.
        let used = &mut self.slices[index];
        used.truncate(slices.len());
        for (at, slice) in slices.iter().enumerate() {
            if at == used.len() {
                used.push(UsedSlice {
                    first: slice.first,
                    material: None,
                });
            }
            let used = &mut used[at];
            used.first = slice.first;
            match (&mut used.material, &slice.material) {
                (Some(used), Some(material)) => used.set(material),
                (kept, material) => *kept = material.as_ref().map(UsedMaterial::new),
            }
        }
    }

    /// Whether view `index` is drawn in slices.
    pub(super) fn has_slices(&self, index: usize) -> bool {
        self.slices
            .get(index)
            .is_some_and(|slices| slices.len() > 1)
    }

    /// Whether the camera may skip what faces away from it in view
    /// `index`, drawn in slices: only if every slice may.
    pub(super) fn slices_one_sided(&self, index: usize) -> bool {
        self.slices[index]
            .iter()
            .all(|slice| UsedMaterial::one_sided(slice.material.as_ref()))
    }

    /// The batches the slices of view `index` are drawn in, in `pass`: one
    /// for every pipeline. A material whose pipeline is not ready is drawn
    /// with the type's own in colour, and not at all in depth, until it is.
    pub(super) fn batches(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        drawable: &Drawable,
        kind: Kind,
        pass: Pass,
    ) -> DrawBatches {
        let shapes: Vec<_> = self.slices[index]
            .iter()
            .map(|slice| slice.material.as_ref().map(UsedMaterial::shape))
            .collect();
        let keys: Vec<_> = shapes
            .into_iter()
            .map(|shape| self.material_key(device, drawable, kind, pass, shape))
            .collect();
        let access = self.image_access(device);
        self.pages.room = page_count(device);
        // Where a binding of the table may start, in constants.
        let align = (device.limits().min_storage_buffer_offset_alignment as usize)
            .div_ceil(CONSTANT_REF_BYTES as usize)
            .max(1);
        let all = &mut self.pages;
        let mut batches = DrawBatches {
            draws: Vec::new(),
            table: Vec::with_capacity(keys.len() * 2),
            slices: keys.len() as u32,
            constants: Vec::new(),
        };
        let (mut pages, mut constants) = (Vec::new(), Vec::new());
        for (slice, key) in self.slices[index].iter().zip(keys) {
            let material = slice.material.as_ref();
            // What reads no constants: the type's own pipeline, and the
            // depth every opaque material shares.
            let reads = key.is_some_and(|key| key.reads_material());
            let images = match (access, material) {
                (Access::Slots, Some(material)) if reads => material.images.clone(),
                _ => Vec::new(),
            };
            pages.clear();
            constants.clear();
            let read = match (reads, material) {
                (true, Some(material)) => {
                    material.constant_refs(access, all, &mut pages, &mut constants)
                }
                _ => true,
            };
            let found = batches.draws.iter().position(|batch| {
                batch.key == key
                    && batch.images == images
                    && batch.pages == pages
                    && batches.constants
                        [batch.constants.start as usize..batch.constants.end as usize]
                        == constants[..]
            });
            let batch = match found {
                Some(batch) => batch,
                // Constants in more pages than a draw binds.
                None if !read => own_batch(&mut batches.draws),
                None if (batches.draws.len() as u32) < LOD_MAX_BATCHES => {
                    let start = batches.constants.len().next_multiple_of(align);
                    batches.constants.resize(start, [0; 4]);
                    batches.constants.extend_from_slice(&constants);
                    let end = batches.constants.len();
                    // A binding holds at least one.
                    if end == start {
                        batches.constants.push([0; 4]);
                    }
                    batches.draws.push(DrawBatch {
                        key,
                        images,
                        pages: pages.clone(),
                        constants: start as u32..end as u32,
                    });
                    batches.draws.len() - 1
                }
                // More materials than batches: the rest is drawn without
                // its material.
                None => own_batch(&mut batches.draws),
            };
            batches.table.extend([slice.first, batch as u32]);
        }
        batches
    }

    /// The draws of the batches of view `index`, `entries` the bindings it
    /// has without a material and `base` what they were made for. Where
    /// the constants of its slices are is written into its table.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn batch_draws(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batches: &DrawBatches,
        entries: &[wgpu::BindGroupEntry<'_>],
        base: &BindKey,
        state: &wgpu::Buffer,
    ) -> BatchDraws {
        let access = self
            .images
            .get_or_insert_with(|| Images::new(device, queue))
            .access();
        let table = self.write_table(index, device, queue, batches.constants.clone());
        let images = self.images.as_ref().expect("made above");
        let slot = &mut self.views[index];
        let own = base.pipeline;
        slot.batches_bound
            .resize_with(batches.draws.len(), Bound::default);
        let mut draws = Vec::with_capacity(batches.draws.len());
        for ((at, batch), bound) in batches
            .draws
            .iter()
            .enumerate()
            .zip(&mut slot.batches_bound)
        {
            let DrawBatch {
                key,
                images: slots,
                pages,
                constants: range,
            } = batch;
            let block = at as u64 * LOD_BATCH_WORDS * 4;
            let reads = key.is_some_and(|key| key.reads_material());
            let layout = match key {
                Some(key) => match self.materials.get(key) {
                    Some(Some(pipeline)) => &pipeline.layout,
                    _ => continue,
                },
                None => match self.pipelines.get(&own) {
                    Some(Some(pipeline)) => &pipeline.layout,
                    _ => continue,
                },
            };
            let bind_key = BatchBindKey {
                base: base.clone(),
                pipeline: *key,
                read: reads.then(|| BatchRead {
                    material: MaterialRead {
                        table: table.clone(),
                        pages: pages.clone(),
                        images: slots.clone(),
                        version: images.version(),
                    },
                    constants: range.clone(),
                }),
            };
            let bind_group = bound.get(bind_key, &mut self.bind_groups, |_| {
                let mut entries: Vec<_> = entries
                    .iter()
                    .map(|entry| match entry.binding {
                        // The state of its batch, as if it were all.
                        9 => wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: state,
                                offset: block,
                                size: wgpu::BufferSize::new(LOD_BATCH_WORDS * 4),
                            }),
                        },
                        _ => entry.clone(),
                    })
                    .collect();
                if reads {
                    entries.push(wgpu::BindGroupEntry {
                        binding: MATERIAL_BINDING,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &table,
                            offset: u64::from(range.start) * CONSTANT_REF_BYTES,
                            size: wgpu::BufferSize::new(
                                u64::from((range.end - range.start).max(1)) * CONSTANT_REF_BYTES,
                            ),
                        }),
                    });
                    if access == Access::Slots {
                        entries.extend(page_slots(pages, &table));
                    }
                    entries.extend(image_slots(images, slots));
                }
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Batch"),
                    layout,
                    entries: &entries,
                })
            });
            draws.push(BatchDraw {
                material: *key,
                bind_group,
                block,
            });
        }
        BatchDraws { draws }
    }
}

/// The batch of the type's own pipeline among `batches`, made if there is
/// none, or the first if there is no room for it.
fn own_batch(batches: &mut Vec<DrawBatch>) -> usize {
    match batches.iter().position(|batch| batch.key.is_none()) {
        Some(batch) => batch,
        None if (batches.len() as u32) < LOD_MAX_BATCHES => {
            batches.push(DrawBatch {
                key: None,
                images: Vec::new(),
                pages: Vec::new(),
                constants: 0..0,
            });
            batches.len() - 1
        }
        None => 0,
    }
}
