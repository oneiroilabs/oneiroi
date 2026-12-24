//! Culling copies which are places of a block, like the leaves of a forest: pieces of
//! trees first, and then only as many leaves as there is room for.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::wgsl::ShaderError;
use oneiroi_shaders::{
    CLUSTER_COPIES, CLUSTER_WORDS, Sight, TREE_CLEARED, TreeArgs, TreeChunks, tree_list_words,
};

use super::{
    DrawStage,
    bound::whole,
    clusters::CopiesKey,
    copies::Copied,
    cull::thin_pixels,
    grids::{Grids, NO_GRIDS, most_looked_at},
    prepare::Preparing,
    uniforms::UniformSlot,
    view::{Draw, TreeKey, TreeWork},
    work::wrapped,
};
use crate::background::PipelineCache;

/// How many copies of one value a view draws at most, if they are places of a block:
/// where more are seen, they are thinned out earlier. Four words for each and the
/// header of the lists are 8 MiB.
pub(super) const MOST_SEEN: u32 = (1 << 19) - 1;

/// See [`trees`](oneiroi_shaders::trees).
#[derive(Clone)]
pub(super) struct TreePipelines {
    layout: wgpu::BindGroupLayout,
    dispatch_layout: wgpu::BindGroupLayout,
    find_layout: wgpu::BindGroupLayout,
    find_clusters: wgpu::ComputePipeline,
    find_chunks: wgpu::ComputePipeline,
    units: wgpu::ComputePipeline,
    fit: wgpu::ComputePipeline,
    spread: wgpu::ComputePipeline,
    leaves: wgpu::ComputePipeline,
    finish: wgpu::ComputePipeline,
}

/// What a view needs to cull places of a block, besides its
/// [`Culling`](super::cull::Culling).
pub(super) struct Trees {
    /// The clusters of the block and of its chunks.
    clusters: wgpu::Buffer,
    /// What `clusters` were found of, and whether that was recorded. A view finds its
    /// own: that is a workgroup for 64 leaves of a single tree.
    of: Option<CopiesKey>,
    found: Arc<AtomicBool>,
    work: wgpu::Buffer,
    /// The arguments `cs_fit` writes for `cs_spread`, and that for `cs_leaves`.
    dispatches: [Dispatch; 2],
}

/// The arguments of an indirect dispatch, and what the step before writes them by.
#[derive(Clone)]
pub(super) struct Dispatch {
    args: wgpu::Buffer,
    write: wgpu::BindGroup,
}

impl Dispatch {
    fn new(device: &wgpu::Device, pipelines: &TreePipelines) -> Self {
        let args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Tree Dispatch"),
            size: 3 * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let write = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Tree Dispatch"),
            layout: &pipelines.dispatch_layout,
            entries: &[whole(0, &args)],
        });
        Self { args, write }
    }
}

impl Trees {
    fn new(device: &wgpu::Device, pipelines: &TreePipelines) -> Self {
        Self {
            clusters: Self::storage(device, "Oneiroi Tree Clusters", 1),
            of: None,
            found: Default::default(),
            work: Self::storage(device, "Oneiroi Tree Work", 1),
            dispatches: std::array::from_fn(|_| Dispatch::new(device, pipelines)),
        }
    }

    fn storage(device: &wgpu::Device, label: &str, words: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: words * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn fit(&mut self, device: &wgpu::Device, clusters: u32, units: u32, room: u32) {
        let clusters = u64::from(clusters) * CLUSTER_WORDS;
        if self.clusters.size() < clusters * 4 {
            let words = clusters.next_power_of_two();
            self.clusters = Self::storage(device, "Oneiroi Tree Clusters", words);
            self.of = None;
        }
        let work = TREE_CLEARED + tree_list_words(units, room);
        if self.work.size() < work * 4 {
            // Places are often added a few at a time.
            self.work = Self::storage(device, "Oneiroi Tree Work", work + work / 4);
        }
    }
}

impl TreePipelines {
    pub(super) fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let module = |wgsl: Result<String, ShaderError>| {
            let wgsl = wgsl.expect("the shader is valid, a test checks it");
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Oneiroi Trees"),
                source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
            });
            (wgsl, module)
        };
        let trees = module(oneiroi_shaders::trees());
        let find = module(oneiroi_shaders::tree_clusters());
        let layout = |label, entries: &[(u32, wgpu::BufferBindingType)]| {
            let entries: Vec<_> = entries
                .iter()
                .map(|&(binding, ty)| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        const READ: wgpu::BufferBindingType = wgpu::BufferBindingType::Storage { read_only: true };
        const WRITE: wgpu::BufferBindingType =
            wgpu::BufferBindingType::Storage { read_only: false };
        const UNIFORM: wgpu::BufferBindingType = wgpu::BufferBindingType::Uniform;
        let all = [
            (0, READ),
            (1, UNIFORM),
            (2, READ),
            (3, WRITE),
            (4, WRITE),
            (5, WRITE),
            (6, READ),
        ];
        let find_layout = layout(
            "Oneiroi Tree Clusters",
            &[(0, READ), (1, UNIFORM), (2, READ), (6, WRITE)],
        );
        let dispatch_layout = layout("Oneiroi Tree Dispatch", &[(0, WRITE)]);
        let layout = layout("Oneiroi Trees", &all);
        let pipeline = |(wgsl, module): &(String, wgpu::ShaderModule),
                        layouts: &[Option<&wgpu::BindGroupLayout>],
                        entry| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&**wgsl, entry))),
            })
        };
        let with_dispatch = [Some(&layout), Some(&dispatch_layout)];
        Self {
            find_clusters: pipeline(&find, &[Some(&find_layout)], "cs_clusters"),
            find_chunks: pipeline(&find, &[Some(&find_layout)], "cs_chunks"),
            units: pipeline(&trees, &[Some(&layout)], "cs_units"),
            fit: pipeline(&trees, &with_dispatch, "cs_fit"),
            spread: pipeline(&trees, &with_dispatch, "cs_spread"),
            leaves: pipeline(&trees, &[Some(&layout)], "cs_leaves"),
            finish: pipeline(&trees, &[Some(&layout)], "cs_finish"),
            layout,
            dispatch_layout,
            find_layout,
        }
    }
}

impl TreeWork {
    /// Finds the clusters, if nothing did before.
    pub(super) fn record_clusters(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: &TreePipelines,
    ) {
        let Some((find, found)) = &self.find else {
            return;
        };
        if found.swap(true, Ordering::Relaxed) {
            return;
        }
        pass.set_bind_group(0, find, &[]);
        pass.set_pipeline(&pipelines.find_clusters);
        let (x, y) = wrapped(self.clusters, 1);
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(&pipelines.find_chunks);
        pass.dispatch_workgroups(self.chunks.div_ceil(64), 1, 1);
    }

    pub(super) fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.work, 0, Some(TREE_CLEARED * 4));
        for dispatch in &self.dispatches {
            encoder.clear_buffer(&dispatch.args, 0, None);
        }
    }

    /// Records step `step` of the culling. Each reads what the one before wrote, so all
    /// views go through one of them together in a pass.
    pub(super) fn record(
        &self,
        step: TreeStep,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: &TreePipelines,
    ) {
        pass.set_bind_group(0, &self.bind_group, &[]);
        let [spread, leaves] = &self.dispatches;
        match step {
            TreeStep::Units => {
                pass.set_pipeline(&pipelines.units);
                let (x, y) = wrapped(self.units, 64);
                pass.dispatch_workgroups(x, y, 1);
            }
            TreeStep::Fit => {
                pass.set_bind_group(1, &spread.write, &[]);
                pass.set_pipeline(&pipelines.fit);
                pass.dispatch_workgroups(1, 1, 1);
            }
            TreeStep::Spread => {
                pass.set_bind_group(1, &leaves.write, &[]);
                pass.set_pipeline(&pipelines.spread);
                pass.dispatch_workgroups_indirect(&spread.args, 0);
            }
            TreeStep::Leaves => {
                pass.set_pipeline(&pipelines.leaves);
                pass.dispatch_workgroups_indirect(&leaves.args, 0);
                if self.finishes {
                    pass.set_pipeline(&pipelines.finish);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
        }
    }
}

/// The steps of culling places of a block, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TreeStep {
    Units,
    Fit,
    Spread,
    Leaves,
}

impl TreeStep {
    pub(super) const ALL: [Self; 4] = [Self::Units, Self::Fit, Self::Spread, Self::Leaves];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Units => "Oneiroi Cull Trees",
            Self::Fit => "Oneiroi Cull Fit",
            Self::Spread => "Oneiroi Cull Spread",
            Self::Leaves => "Oneiroi Cull Leaves",
        }
    }
}

/// How many copies a view keeps room for of a block of `rows` rows in `places` places:
/// at most `most`, but for all where that is less.
pub(super) fn room_for(places: u32, rows: u32, most: u32) -> u32 {
    let chunks = TreeChunks::of(rows);
    let units = u64::from(places) * u64::from(chunks.count);
    // As `cs_fit` counts them if none is thinned out, with some room to spare.
    let all = units * u64::from(chunks.rows + 1) * 20 / 19 + 1;
    all.min(u64::from(most)) as u32
}

impl DrawStage {
    /// What finds the ones worth drawing among `copied`, which are places of a block, for
    /// `draw`.
    pub(super) fn tree_work(
        &mut self,
        preparing: &Preparing<'_>,
        copied: &Copied<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
    ) -> TreeWork {
        let index = preparing.index;
        let device = preparing.device;
        let block = copied.rows_each;
        let chunks = TreeChunks::of(block);
        let units = copied.count / block.max(1) * chunks.count;
        let clusters = block.div_ceil(CLUSTER_COPIES);
        let args = TreeArgs {
            view_projection: preparing.view.view_projection.to_cols_array_2d(),
            sight: Sight::of(preparing.view.view_projection),
            grid_scales: grids.map_or(NO_GRIDS, Grids::scales),
            most_looked_at: most_looked_at(copied, grids),
            viewport: preparing.viewport(),
            min_pixels: copied.min_pixels,
            thin_pixels: thin_pixels(preparing, copied),
            rows_offset: copied.rows.1,
            rows: block,
            places_offset: copied.places_offset,
            room: copied.room,
            slots: copied.slots,
            vertices: draw.vertices(),
            units,
            clusters,
            chunks,
            _padding: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let pipelines = &self.cull.as_ref().expect("the view waited for it").trees;
        let slot = &mut self.views[index];
        let culling = slot.culling.as_ref().expect("made with the copies");
        let trees = slot
            .trees
            .get_or_insert_with(|| Trees::new(device, pipelines));
        trees.fit(device, clusters + chunks.count, units, copied.room);
        if copied.key.is_none() || trees.of != copied.key {
            trees.of = copied.key;
            trees.found = Default::default();
        }
        let find = (!trees.found.load(Ordering::Relaxed)).then(|| {
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Tree Clusters"),
                layout: &pipelines.find_layout,
                entries: &[
                    copied.rows.0.entry(0),
                    args.entry(1),
                    whole(2, &culling.spheres),
                    whole(6, &trees.clusters),
                ],
            });
            (bind_group, trees.found.clone())
        });
        let key = TreeKey {
            rows: copied.rows.0.clone(),
            args,
            spheres: culling.spheres.clone(),
            visible: culling.visible.clone(),
            work: trees.work.clone(),
            clusters: trees.clusters.clone(),
        };
        let bind_group = slot.trees_bound.get(key, &mut self.bind_groups, |key| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Trees"),
                layout: &pipelines.layout,
                entries: &[
                    key.rows.entry(0),
                    key.args.entry(1),
                    whole(2, &key.spheres),
                    whole(3, &key.visible),
                    whole(4, &culling.indirect),
                    whole(5, &key.work),
                    whole(6, &key.clusters),
                ],
            })
        });
        TreeWork {
            bind_group,
            find,
            work: trees.work.clone(),
            dispatches: trees.dispatches.clone(),
            units,
            clusters,
            chunks: chunks.count,
            finishes: draw.is_fixed(),
        }
    }
}
