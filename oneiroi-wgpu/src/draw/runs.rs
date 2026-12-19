//! Runs of one value drawn with materials of their own, in one view.
//!
//! A joined value is drawn as a whole: the LOD prepass finds the run of
//! every patch in a table behind its records, sorts it into the group of
//! the pipeline of its material, and every group is one draw. Materials
//! of the same structure share a pipeline, so they share a group: each
//! pixel reads the constants of its own material, which start where the
//! prepass wrote into its record.

use std::sync::atomic::{AtomicBool, Ordering};

use oneiroi_core::{
    node::Drawable,
    shader::{
        IMAGE_SLOTS_BINDING, Images as Access, LOD_GROUP_WORDS, LOD_MAX_GROUPS, MATERIAL_BINDING,
    },
    store::Handle,
};

use super::{
    DrawStage,
    material::{CONSTANT_BYTES, ConstantCopy, UsedMaterial, ViewMaterial},
    pipelines::{Kind, MaterialKey, OPAQUE_DEPTH, Pass},
    view::BindKey,
};
use crate::images::{ImageId, Images};

/// A run of the patches of a view, see [`DrawStage::use_runs`]: from
/// patch `first` on up to where the next run starts, drawn with
/// `material`, or with none.
#[derive(Clone, Copy)]
pub struct ViewRun<'a> {
    pub first: u32,
    pub material: Option<ViewMaterial<'a>>,
}

pub(super) struct UsedRun {
    first: u32,
    material: Option<UsedMaterial>,
}

/// How the runs of a view are drawn this frame: the groups and the run
/// table the prepass sorts the patches with.
pub(super) struct Grouping {
    /// For every group, the pipeline of its material, or `None` for the
    /// type's own, and where images are bound with every draw, the ones
    /// its draw binds.
    groups: Vec<(Option<MaterialKey>, Vec<ImageId>)>,
    /// The run table, see [`LOD_RUN_WORDS`](oneiroi_core::shader::LOD_RUN_WORDS).
    pub(super) table: Vec<u32>,
    /// Where the constants of every run start, in `vec4`s, and how many
    /// there are in all.
    bases: Vec<u64>,
    constants: u64,
}

impl Grouping {
    pub(super) fn groups(&self) -> u32 {
        self.groups.len() as u32
    }

    pub(super) fn runs(&self) -> u32 {
        self.bases.len() as u32
    }

    /// Whether any group is drawn with a material.
    pub(super) fn has_material(&self) -> bool {
        self.groups.iter().any(|(key, _)| key.is_some())
    }
}

/// What the constants of the runs of a view were last copied from and
/// into: for every run its print, where they were and its images, the
/// buffer they went to, and the version of all images.
#[derive(PartialEq)]
pub(super) struct RunsCopied {
    runs: Vec<(u64, Vec<(wgpu::Buffer, Handle)>, Vec<ImageId>)>,
    bases: Vec<u64>,
    to: wgpu::Buffer,
    version: u64,
}

/// The draw of a group: the pipeline of its material, or the type's own,
/// its bind group, and where its state starts, in bytes, which its
/// indirect draw reads.
pub(super) struct GroupDraw {
    pub(super) material: Option<MaterialKey>,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) block: u64,
}

/// What a view draws its runs with this frame.
pub(super) struct Groups {
    pub(super) draws: Vec<GroupDraw>,
    pub(super) copies: Vec<ConstantCopy>,
    /// Whether `copies` were recorded, see
    /// [`MaterialDraw::recorded`](super::material::MaterialDraw::recorded).
    pub(super) recorded: AtomicBool,
}

impl Groups {
    pub(super) fn copies_pending(&self) -> bool {
        !self.copies.is_empty() && !self.recorded.load(Ordering::Relaxed)
    }
}

/// What a bind group of a group was made for: the bind group of the view
/// without a material, the pipeline, the constants, the images it binds
/// and their version, and the group.
type GroupBindKey = (
    BindKey,
    Option<MaterialKey>,
    Option<wgpu::Buffer>,
    Vec<ImageId>,
    u64,
    u32,
);

/// The bind groups of the groups of a view of the last frame.
pub(super) type GroupsBound = Vec<(GroupBindKey, wgpu::BindGroup)>;

impl DrawStage {
    /// Draws the value of view `index` in runs from the next time it is
    /// prepared on: `runs` ordered by where they start, the first at patch
    /// 0, each with a material of its own or with none. A value which
    /// picks its own detail is drawn in one draw for every pipeline its
    /// materials have, however many runs there are; anything else is
    /// drawn without materials.
    pub fn use_runs(&mut self, index: usize, runs: &[ViewRun<'_>]) {
        if let [run] = runs {
            self.use_material(index, run.material);
            return;
        }
        self.use_material(index, None);
        if self.runs.len() <= index {
            self.runs.resize_with(index + 1, Vec::new);
        }
        // The vectors of the last frame are used again: most frames draw
        // the same runs.
        let used = &mut self.runs[index];
        used.truncate(runs.len());
        for (at, run) in runs.iter().enumerate() {
            if at == used.len() {
                used.push(UsedRun {
                    first: run.first,
                    material: None,
                });
            }
            let used = &mut used[at];
            used.first = run.first;
            match (&mut used.material, &run.material) {
                (Some(used), Some(material)) => used.set(material),
                (kept, material) => *kept = material.as_ref().map(UsedMaterial::new),
            }
        }
    }

    /// Whether view `index` is drawn in runs.
    pub(super) fn has_runs(&self, index: usize) -> bool {
        self.runs.get(index).is_some_and(|runs| runs.len() > 1)
    }

    /// Whether the camera may skip what faces away from it in view
    /// `index`, drawn in runs: only if every run may.
    pub(super) fn runs_one_sided(&self, index: usize) -> bool {
        self.runs[index]
            .iter()
            .all(|run| UsedMaterial::one_sided(run.material.as_ref()))
    }

    /// The groups the runs of view `index` are drawn in, in `pass`: one
    /// for every pipeline. A material whose pipeline is not ready is drawn
    /// with the type's own in colour, and not at all in depth, until it is.
    pub(super) fn grouping(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        drawable: &Drawable,
        kind: Kind,
        pass: Pass,
    ) -> Grouping {
        let shapes: Vec<_> = self.runs[index]
            .iter()
            .map(|run| run.material.as_ref().map(UsedMaterial::shape))
            .collect();
        let keys: Vec<_> = shapes
            .into_iter()
            .map(|shape| self.material_key(device, drawable, kind, pass, shape))
            .collect();
        let access = self.image_access(device);
        let mut grouping = Grouping {
            groups: Vec::new(),
            table: Vec::with_capacity(keys.len() * 3),
            bases: Vec::with_capacity(keys.len()),
            constants: 0,
        };
        for (run, key) in self.runs[index].iter().zip(keys) {
            let material = run.material.as_ref();
            let images = match (access, material) {
                (Access::Slots, Some(material)) if key.is_some_and(|key| key.2 != OPAQUE_DEPTH) => {
                    material.images.clone()
                }
                _ => Vec::new(),
            };
            let group = match grouping
                .groups
                .iter()
                .position(|(of, bound)| *of == key && *bound == images)
            {
                Some(group) => group,
                // More pipelines than groups: the rest is drawn without
                // its material.
                None if grouping.groups.len() as u32 == LOD_MAX_GROUPS => grouping
                    .groups
                    .iter()
                    .position(|(of, _)| of.is_none())
                    .unwrap_or(0),
                None => {
                    grouping.groups.push((key, images));
                    grouping.groups.len() - 1
                }
            };
            let base = grouping.constants;
            grouping
                .table
                .extend([run.first, group as u32, base as u32]);
            grouping.bases.push(base);
            if let Some(material) = material {
                let bindless = match access {
                    Access::Bindless => material.images.len() as u64,
                    Access::Slots => 0,
                };
                grouping.constants += material.constants.len() as u64 + bindless;
            }
        }
        grouping
    }

    /// The draws of the groups of view `index`, `entries` the bindings it
    /// has without a material, `base` what they were made for, and the
    /// copies of the constants of its runs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn group_draws(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        grouping: &Grouping,
        entries: &[wgpu::BindGroupEntry<'_>],
        base: &BindKey,
        state: &wgpu::Buffer,
    ) -> Groups {
        let images = self
            .images
            .get_or_insert_with(|| Images::new(device, queue));
        let access = images.access();
        let runs = &self.runs[index];
        let slot = &mut self.views[index];
        let needed = grouping.constants.max(1) * CONSTANT_BYTES;
        let constants = match &slot.constants {
            Some(buffer) if buffer.size() >= needed => buffer.clone(),
            _ => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Material Constants"),
                    size: needed.next_power_of_two(),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                slot.constants = Some(buffer.clone());
                buffer
            }
        };

        // Copied once, and again only when something they come from
        // changed: most frames draw the same constants.
        let copied = RunsCopied {
            runs: runs
                .iter()
                .map(|run| match &run.material {
                    Some(used) => (used.print, used.constants.clone(), used.images.clone()),
                    None => (0, Vec::new(), Vec::new()),
                })
                .collect(),
            bases: grouping.bases.clone(),
            to: constants.clone(),
            version: images.version(),
        };
        let mut copies: Vec<ConstantCopy> = Vec::new();
        if slot.runs_copied.as_ref() != Some(&copied) {
            for (run, base) in runs.iter().zip(&grouping.bases) {
                let Some(used) = &run.material else {
                    continue;
                };
                let start = base * CONSTANT_BYTES;
                // Where its images are in the array goes behind its
                // constants, the bits of a `vec4` each.
                if access == Access::Bindless && !used.images.is_empty() {
                    let at: Vec<[u32; 4]> = used
                        .images
                        .iter()
                        .map(|image| [image.index(), 0, 0, 0])
                        .collect();
                    queue.write_buffer(
                        &constants,
                        start + used.constants.len() as u64 * CONSTANT_BYTES,
                        bytemuck::cast_slice(&at),
                    );
                }
                // Constants next to each other in the same page are copied
                // at once.
                for (i, (page, handle)) in used.constants.iter().enumerate() {
                    let size = u64::from(handle.len.min(4)) * 4;
                    let (from_offset, to_offset) = (
                        u64::from(handle.offset) * 4,
                        start + i as u64 * CONSTANT_BYTES,
                    );
                    if let Some(last) = copies.last_mut()
                        && last.from == *page
                        && last.from_offset + last.size == from_offset
                        && last.to_offset + last.size == to_offset
                    {
                        last.size += size;
                        continue;
                    }
                    if size > 0 {
                        copies.push(ConstantCopy {
                            from: page.clone(),
                            from_offset,
                            to: constants.clone(),
                            to_offset,
                            size,
                        });
                    }
                }
            }
            slot.runs_copied = Some(copied);
            self.constant_copies += copies.len();
        }

        let own = base.pipeline;
        let mut bound = std::mem::take(&mut slot.groups_bound);
        let mut kept = Vec::with_capacity(grouping.groups.len());
        let mut draws = Vec::with_capacity(grouping.groups.len());
        for (group, (key, slots)) in grouping.groups.iter().enumerate() {
            let block = group as u64 * LOD_GROUP_WORDS * 4;
            // What reads no constants: the type's own pipeline, and the
            // depth every opaque material shares.
            let reads = key.is_some_and(|key| key.2 != OPAQUE_DEPTH);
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
            let bind_key: GroupBindKey = (
                base.clone(),
                *key,
                reads.then(|| constants.clone()),
                slots.clone(),
                images.version(),
                group as u32,
            );
            let bind_group = match bound.iter().position(|(of, _)| *of == bind_key) {
                Some(at) => bound.swap_remove(at).1,
                None => {
                    let mut entries: Vec<_> = entries
                        .iter()
                        .map(|entry| match entry.binding {
                            // The state of its group, as if it were all.
                            9 => wgpu::BindGroupEntry {
                                binding: 9,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: state,
                                    offset: block,
                                    size: wgpu::BufferSize::new(LOD_GROUP_WORDS * 4),
                                }),
                            },
                            _ => entry.clone(),
                        })
                        .collect();
                    if reads {
                        entries.push(wgpu::BindGroupEntry {
                            binding: MATERIAL_BINDING,
                            resource: constants.as_entire_binding(),
                        });
                        entries.extend(slots.iter().enumerate().map(|(at, image)| {
                            wgpu::BindGroupEntry {
                                binding: IMAGE_SLOTS_BINDING + at as u32,
                                resource: wgpu::BindingResource::TextureView(images.view(*image)),
                            }
                        }));
                    }
                    self.bind_groups += 1;
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Oneiroi Group"),
                        layout,
                        entries: &entries,
                    })
                }
            };
            kept.push((bind_key, bind_group.clone()));
            draws.push(GroupDraw {
                material: *key,
                bind_group,
                block,
            });
        }
        slot.groups_bound = kept;
        Groups {
            draws,
            copies,
            recorded: AtomicBool::new(false),
        }
    }
}
