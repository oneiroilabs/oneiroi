//! Slices of one value drawn with materials of their own, in one view.
//!
//! The LOD prepass finds the slice of every patch in a table behind its
//! records and sorts it into the draw batch of that slice, and every draw batch is one
//! draw. Slices share a draw batch if they have the same pipeline, images and
//! values, see [`DrawBatch`].

use std::ops::Range;

use oneiroi_core::node::Drawable;
use oneiroi_shaders::{
    Images as Access, LOD_DRAW_BATCH_WORDS, LOD_MAX_DRAW_BATCHES, MATERIAL_BINDING,
};

use super::{
    DrawStage,
    bound::Bound,
    material::{
        MaterialRead, UsedMaterial, VALUE_REF_BYTES, ValueRef, ViewMaterial, image_slots,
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

/// Slices of a view which are one draw: with the same pipeline (`None` for the
/// one of the type), the images and pages the draw binds, and where its
/// values are in the table.
///
/// The values have to be the same ones, not only alike: what is the same
/// for all pixels of a draw, a GPU loads once, instead of for each of them.
struct DrawBatch {
    key: Option<MaterialKey>,
    images: Vec<ImageId>,
    pages: Vec<wgpu::Buffer>,
    values: Range<u32>,
}

/// How the slices of a view are drawn this frame: the draw batches and the slice
/// table the prepass sorts the patches with.
pub(super) struct DrawBatches {
    draws: Vec<DrawBatch>,
    /// The slice table, see [`LOD_SLICE_WORDS`](oneiroi_shaders::LOD_SLICE_WORDS).
    pub(super) table: Vec<u32>,
    /// How many slices there are.
    slices: u32,
    /// Where the values of all draw batches are, see
    /// [`MATERIAL_BINDING`], each draw batch's where a binding may start.
    values: Vec<ValueRef>,
}

impl DrawBatches {
    pub(super) fn count(&self) -> u32 {
        self.draws.len() as u32
    }

    pub(super) fn slices(&self) -> u32 {
        self.slices
    }

    /// Whether any draw batch is drawn with a material.
    pub(super) fn has_material(&self) -> bool {
        self.draws.iter().any(|batch| batch.key.is_some())
    }
}

/// The draw of a draw batch: the pipeline of its material, or the type's own,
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

/// What the bind group of a draw batch is made of.
#[derive(PartialEq)]
pub(super) struct BatchBindKey {
    /// What the view binds without a material.
    base: BindKey,
    pipeline: Option<MaterialKey>,
    read: Option<BatchRead>,
}

/// What a draw batch reads its values and images from.
#[derive(PartialEq)]
struct BatchRead {
    material: MaterialRead,
    /// Which of the table are its own.
    values: Range<u32>,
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

    /// The draw batches the slices of view `index` are drawn in, in `pass`: one
    /// for every pipeline. A material whose pipeline is not ready is drawn
    /// with the type's own in colour, and not at all in depth, until it is.
    pub(super) fn draw_batches(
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
        // Where a binding of the table may start, in values.
        let align = (device.limits().min_storage_buffer_offset_alignment as usize)
            .div_ceil(VALUE_REF_BYTES as usize)
            .max(1);
        let all = &mut self.pages;
        let mut draw_batches = DrawBatches {
            draws: Vec::new(),
            table: Vec::with_capacity(keys.len() * 2),
            slices: keys.len() as u32,
            values: Vec::new(),
        };
        let (mut pages, mut values) = (Vec::new(), Vec::new());
        for (slice, key) in self.slices[index].iter().zip(keys) {
            let material = slice.material.as_ref();
            // What reads no values: the type's own pipeline, and the
            // depth every opaque material shares.
            let reads = key.is_some_and(|key| key.reads_material());
            let images = match (access, material) {
                (Access::Slots, Some(material)) if reads => material.images.clone(),
                _ => Vec::new(),
            };
            pages.clear();
            values.clear();
            let read = match (reads, material) {
                (true, Some(material)) => material.value_refs(access, all, &mut pages, &mut values),
                _ => true,
            };
            let found = draw_batches.draws.iter().position(|batch| {
                batch.key == key
                    && batch.images == images
                    && batch.pages == pages
                    && draw_batches.values[batch.values.start as usize..batch.values.end as usize]
                        == values[..]
            });
            let batch = match found {
                Some(batch) => batch,
                // Values in more pages than a draw binds.
                None if !read => own_batch(&mut draw_batches.draws),
                None if (draw_batches.draws.len() as u32) < LOD_MAX_DRAW_BATCHES => {
                    let start = draw_batches.values.len().next_multiple_of(align);
                    draw_batches.values.resize(start, [0; 4]);
                    draw_batches.values.extend_from_slice(&values);
                    let end = draw_batches.values.len();
                    // A binding holds at least one.
                    if end == start {
                        draw_batches.values.push([0; 4]);
                    }
                    draw_batches.draws.push(DrawBatch {
                        key,
                        images,
                        pages: pages.clone(),
                        values: start as u32..end as u32,
                    });
                    draw_batches.draws.len() - 1
                }
                // More materials than draw batches: the rest is drawn without
                // its material.
                None => own_batch(&mut draw_batches.draws),
            };
            draw_batches.table.extend([slice.first, batch as u32]);
        }
        draw_batches
    }

    /// The draws of the draw batches of view `index`, `entries` the bindings it
    /// has without a material and `base` what they were made for. Where
    /// the values of its slices are is written into its table.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draws_of_batches(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw_batches: &DrawBatches,
        entries: &[wgpu::BindGroupEntry<'_>],
        base: &BindKey,
        state: &wgpu::Buffer,
    ) -> BatchDraws {
        let access = self
            .images
            .get_or_insert_with(|| Images::new(device, queue))
            .access();
        let table = self.write_table(index, device, queue, draw_batches.values.clone());
        let images = self.images.as_ref().expect("made above");
        let slot = &mut self.views[index];
        let own = base.pipeline;
        slot.batches_bound
            .resize_with(draw_batches.draws.len(), Bound::default);
        let mut draws = Vec::with_capacity(draw_batches.draws.len());
        for ((at, batch), bound) in draw_batches
            .draws
            .iter()
            .enumerate()
            .zip(&mut slot.batches_bound)
        {
            let DrawBatch {
                key,
                images: slots,
                pages,
                values: range,
            } = batch;
            let block = at as u64 * LOD_DRAW_BATCH_WORDS * 4;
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
                    values: range.clone(),
                }),
            };
            let bind_group = bound.get(bind_key, &mut self.bind_groups, |_| {
                let mut entries: Vec<_> = entries
                    .iter()
                    .map(|entry| match entry.binding {
                        // The state of its draw batch, as if it were all.
                        9 => wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: state,
                                offset: block,
                                size: wgpu::BufferSize::new(LOD_DRAW_BATCH_WORDS * 4),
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
                            offset: u64::from(range.start) * VALUE_REF_BYTES,
                            size: wgpu::BufferSize::new(
                                u64::from((range.end - range.start).max(1)) * VALUE_REF_BYTES,
                            ),
                        }),
                    });
                    if access == Access::Slots {
                        entries.extend(page_slots(pages, &table));
                    }
                    entries.extend(image_slots(images, slots));
                }
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Draw Batch"),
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

/// The draw batch of the type's own pipeline among `draw_batches`, made if there is
/// none, or the first if there is no room for it.
fn own_batch(draw_batches: &mut Vec<DrawBatch>) -> usize {
    match draw_batches.iter().position(|batch| batch.key.is_none()) {
        Some(batch) => batch,
        None if (draw_batches.len() as u32) < LOD_MAX_DRAW_BATCHES => {
            draw_batches.push(DrawBatch {
                key: None,
                images: Vec::new(),
                pages: Vec::new(),
                values: 0..0,
            });
            draw_batches.len() - 1
        }
        None => 0,
    }
}
