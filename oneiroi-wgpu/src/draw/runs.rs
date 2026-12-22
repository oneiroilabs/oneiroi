//! Runs of one value drawn with materials of their own, in one view.
//!
//! A joined value is drawn as a whole: the LOD prepass finds the run of
//! every patch in a table behind its records, sorts it into the group of
//! the pipeline of its material, and every group is one draw. Materials
//! of the same structure share a pipeline, so they share a group: each
//! pixel reads the constants of its own material, whose entries start
//! where the prepass wrote into its record.

use std::ops::Range;

use oneiroi_core::{
    node::Drawable,
    shader::{Images as Access, LOD_GROUP_WORDS, LOD_MAX_GROUPS, MATERIAL_BINDING},
};

use super::{
    DrawStage,
    bound::Bound,
    material::{
        ENTRY_BYTES, Entry, MaterialRead, UsedMaterial, ViewMaterial, image_slots, page_slots,
    },
    pipelines::{Kind, MaterialKey, Pass},
    view::BindKey,
};
use crate::images::{ImageId, Images, page_count};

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

/// A group of the runs of a view, a draw: the pipeline of its material, or
/// `None` for the type's own, where images are bound with every draw the
/// ones its draw binds, the pages its constants are in, and where its
/// entries start in the table and how many there are. Runs share a group
/// only if they read the same constants from the same place, so that all
/// pixels of a draw read the same: a GPU loads what is the same for all
/// of them once and all at once, and what may differ one after another.
struct Group {
    key: Option<MaterialKey>,
    images: Vec<ImageId>,
    pages: Vec<wgpu::Buffer>,
    entries: Range<u32>,
}

/// How the runs of a view are drawn this frame: the groups and the run
/// table the prepass sorts the patches with.
pub(super) struct Grouping {
    groups: Vec<Group>,
    /// The run table, see [`LOD_RUN_WORDS`](oneiroi_core::shader::LOD_RUN_WORDS).
    pub(super) table: Vec<u32>,
    /// How many runs there are.
    runs: u32,
    /// The entries of the constants of all groups, see
    /// [`MATERIAL_BINDING`], each group's where a binding may start.
    entries: Vec<Entry>,
}

impl Grouping {
    pub(super) fn groups(&self) -> u32 {
        self.groups.len() as u32
    }

    pub(super) fn runs(&self) -> u32 {
        self.runs
    }

    /// Whether any group is drawn with a material.
    pub(super) fn has_material(&self) -> bool {
        self.groups.iter().any(|group| group.key.is_some())
    }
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
}

/// What the bind group of a group is made of.
#[derive(PartialEq)]
pub(super) struct GroupBindKey {
    /// What the view binds without a material.
    base: BindKey,
    pipeline: Option<MaterialKey>,
    read: Option<GroupRead>,
}

/// What a group reads its constants and images from.
#[derive(PartialEq)]
struct GroupRead {
    material: MaterialRead,
    /// The entries of the table which are its own.
    entries: Range<u32>,
}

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
        self.pages.room = page_count(device);
        // Where a binding of the table may start, in entries.
        let align = (device.limits().min_storage_buffer_offset_alignment as usize)
            .div_ceil(ENTRY_BYTES as usize)
            .max(1);
        let all = &mut self.pages;
        let mut grouping = Grouping {
            groups: Vec::new(),
            table: Vec::with_capacity(keys.len() * 2),
            runs: keys.len() as u32,
            entries: Vec::new(),
        };
        let (mut pages, mut entries) = (Vec::new(), Vec::new());
        for (run, key) in self.runs[index].iter().zip(keys) {
            let material = run.material.as_ref();
            // What reads no constants: the type's own pipeline, and the
            // depth every opaque material shares.
            let reads = key.is_some_and(|key| key.reads_material());
            let images = match (access, material) {
                (Access::Slots, Some(material)) if reads => material.images.clone(),
                _ => Vec::new(),
            };
            pages.clear();
            entries.clear();
            let read = match (reads, material) {
                (true, Some(material)) => material.entries(access, all, &mut pages, &mut entries),
                _ => true,
            };
            let found = grouping.groups.iter().position(|group| {
                group.key == key
                    && group.images == images
                    && group.pages == pages
                    && grouping.entries[group.entries.start as usize..group.entries.end as usize]
                        == entries[..]
            });
            let group = match found {
                Some(group) => group,
                // Constants in more pages than a draw binds.
                None if !read => own_group(&mut grouping.groups),
                None if (grouping.groups.len() as u32) < LOD_MAX_GROUPS => {
                    let start = grouping.entries.len().next_multiple_of(align);
                    grouping.entries.resize(start, [0; 4]);
                    grouping.entries.extend_from_slice(&entries);
                    let end = grouping.entries.len();
                    // A binding holds at least one.
                    if end == start {
                        grouping.entries.push([0; 4]);
                    }
                    grouping.groups.push(Group {
                        key,
                        images,
                        pages: pages.clone(),
                        entries: start as u32..end as u32,
                    });
                    grouping.groups.len() - 1
                }
                // More materials than groups: the rest is drawn without
                // its material.
                None => own_group(&mut grouping.groups),
            };
            grouping.table.extend([run.first, group as u32]);
        }
        grouping
    }

    /// The draws of the groups of view `index`, `entries` the bindings it
    /// has without a material and `base` what they were made for. Where
    /// the constants of its runs are is written into its table.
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
        let access = self
            .images
            .get_or_insert_with(|| Images::new(device, queue))
            .access();
        let table = self.write_table(index, device, queue, grouping.entries.clone());
        let images = self.images.as_ref().expect("made above");
        let slot = &mut self.views[index];
        let own = base.pipeline;
        slot.groups_bound
            .resize_with(grouping.groups.len(), Bound::default);
        let mut draws = Vec::with_capacity(grouping.groups.len());
        for ((at, group), bound) in grouping
            .groups
            .iter()
            .enumerate()
            .zip(&mut slot.groups_bound)
        {
            let Group {
                key,
                images: slots,
                pages,
                entries: range,
            } = group;
            let block = at as u64 * LOD_GROUP_WORDS * 4;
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
            let bind_key = GroupBindKey {
                base: base.clone(),
                pipeline: *key,
                read: reads.then(|| GroupRead {
                    material: MaterialRead {
                        table: table.clone(),
                        pages: pages.clone(),
                        images: slots.clone(),
                        version: images.version(),
                    },
                    entries: range.clone(),
                }),
            };
            let bind_group = bound.get(bind_key, &mut self.bind_groups, |_| {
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
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &table,
                            offset: u64::from(range.start) * ENTRY_BYTES,
                            size: wgpu::BufferSize::new(
                                u64::from((range.end - range.start).max(1)) * ENTRY_BYTES,
                            ),
                        }),
                    });
                    if access == Access::Slots {
                        entries.extend(page_slots(pages, &table));
                    }
                    entries.extend(image_slots(images, slots));
                }
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Group"),
                    layout,
                    entries: &entries,
                })
            });
            draws.push(GroupDraw {
                material: *key,
                bind_group,
                block,
            });
        }
        Groups { draws }
    }
}

/// The group of the type's own pipeline among `groups`, made if there is
/// none, or the first if there is no room for it.
fn own_group(groups: &mut Vec<Group>) -> usize {
    match groups.iter().position(|group| group.key.is_none()) {
        Some(group) => group,
        None if (groups.len() as u32) < LOD_MAX_GROUPS => {
            groups.push(Group {
                key: None,
                images: Vec::new(),
                pages: Vec::new(),
                entries: 0..0,
            });
            groups.len() - 1
        }
        None => 0,
    }
}
