//! Culling copies which are places of a block, whatever they are of: chunks of a block
//! first, and then only as many copies as there is room for.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::{
    types::{CopyRow, DataType},
    wgsl::ShaderError,
};
use oneiroi_shaders::{
    BLOCK_CLEARED, BlockArgs, BlockChunks, CLUSTER_COPIES, CLUSTER_WORDS, Sight, block_list_words,
};

use super::{
    DrawStage,
    bound::whole,
    clusters::CopiesKey,
    copies::Copied,
    cull::thin_pixels,
    grids::{Grids, NO_GRIDS, most_looked_at},
    prepare::Preparing,
    uniforms::{BufferRange, UniformSlot},
    view::{BlockKey, BlockWork, Draw, OuterWork},
    work::wrapped,
};
use crate::background::PipelineCache;

/// How many copies of one value a view draws at most, if they are places of a block:
/// where more are seen, they are thinned out earlier. The number is what fits into 8 MiB,
/// with four words for each and the header of the lists. A picture of 2560 by 1440 is
/// covered more than twice by as many copies of the 6 pixels they are thinned out from
/// without that.
pub(super) static MOST_SEEN: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| {
    let bits = std::env::var("ROOM_BITS").map_or(19, |bits| bits.parse().unwrap());
    (1u32 << bits) - 1
});

/// How many times 64 units in outer places a view looks at, of places which are in places
/// themselves: 4 MiB, and as many units as fit into a view many times over.
const MOST_OUTER_SEEN: u32 = 1 << 20;

/// See [`cull_blocks`](oneiroi_shaders::cull_blocks).
#[derive(Clone)]
pub(super) struct BlockPipelines {
    plain: BlockShaders,
    /// For places which are in places themselves. Compiled when a view has some for the
    /// first time, so that nobody else waits for it.
    outer: Arc<OnceLock<BlockShaders>>,
}

/// One of the two versions of the shader.
#[derive(Clone)]
struct BlockShaders {
    layout: wgpu::BindGroupLayout,
    dispatch_layout: wgpu::BindGroupLayout,
    find_layout: wgpu::BindGroupLayout,
    find_clusters: wgpu::ComputePipeline,
    find_chunks: wgpu::ComputePipeline,
    /// What finds the units in the end, `cs_units` or `cs_open`.
    units: wgpu::ComputePipeline,
    outer: Option<OuterShaders>,
    fit: wgpu::ComputePipeline,
    spread: wgpu::ComputePipeline,
    copies: wgpu::ComputePipeline,
    loose: wgpu::ComputePipeline,
    finish: wgpu::ComputePipeline,
}

/// What there is only for places which are in places themselves.
#[derive(Clone)]
struct OuterShaders {
    find_groups: wgpu::ComputePipeline,
    write_rows: wgpu::ComputePipeline,
    outer: wgpu::ComputePipeline,
}

/// What a view needs to cull places of a block, besides its
/// [`Culling`](super::cull::Culling).
pub(super) struct Blocks {
    /// The clusters of the block and of its chunks.
    clusters: wgpu::Buffer,
    /// What `clusters` were found of, with the place of the block in `opened`, and whether that was recorded. A view finds its
    /// own: that is a workgroup for 64 rows of a single block.
    of: Option<(CopiesKey, u32)>,
    found: Arc<AtomicBool>,
    work: wgpu::Buffer,
    /// The rows a view makes for itself of places which are in places themselves.
    opened: Option<wgpu::Buffer>,
    /// The arguments `cs_fit` writes for `cs_spread`, that for `cs_copies`, and `cs_outer`
    /// for `cs_open`.
    dispatches: [Dispatch; 3],
}

/// The arguments of two indirect dispatches, and what the step before writes them by.
#[derive(Clone)]
pub(super) struct Dispatch {
    args: wgpu::Buffer,
    write: wgpu::BindGroup,
}

impl Dispatch {
    fn new(device: &wgpu::Device, pipelines: &BlockShaders) -> Self {
        let args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Block Dispatch"),
            size: 6 * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let write = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Block Dispatch"),
            layout: &pipelines.dispatch_layout,
            entries: &[whole(0, &args)],
        });
        Self { args, write }
    }
}

impl Blocks {
    fn new(device: &wgpu::Device, pipelines: &BlockShaders) -> Self {
        Self {
            clusters: Self::storage(device, "Oneiroi Block Clusters", 1),
            of: None,
            found: Default::default(),
            opened: None,
            work: Self::storage(device, "Oneiroi Block Work", 1),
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

    /// Makes the buffers large enough for `clusters` and a list of `words`.
    fn fit(&mut self, device: &wgpu::Device, clusters: u32, words: u64) {
        let clusters = u64::from(clusters) * CLUSTER_WORDS;
        if self.clusters.size() < clusters * 4 {
            let words = clusters.next_power_of_two();
            self.clusters = Self::storage(device, "Oneiroi Block Clusters", words);
            self.of = None;
        }
        let work = BLOCK_CLEARED + words;
        if self.work.size() < work * 4 {
            // Places are often added a few at a time.
            self.work = Self::storage(device, "Oneiroi Block Work", work + work / 4);
        }
    }
}

impl BlockPipelines {
    pub(super) fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        Self {
            plain: BlockShaders::new(device, cache, false),
            outer: Default::default(),
        }
    }
}

impl BlockShaders {
    /// With `outer` for places which are in places themselves.
    fn new(device: &wgpu::Device, cache: Option<&PipelineCache>, outer: bool) -> Self {
        let module = |wgsl: Result<String, ShaderError>| {
            let wgsl = wgsl.expect("the shader is valid, a test checks it");
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Oneiroi Blocks"),
                source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
            });
            (wgsl, module)
        };
        let blocks = module(oneiroi_shaders::cull_blocks(outer));
        let find_module = module(oneiroi_shaders::block_clusters(outer));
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
            (7, WRITE),
        ];
        let find = [(0, READ), (1, UNIFORM), (2, READ), (6, WRITE), (7, WRITE)];
        let used = |entries: usize| entries - !outer as usize;
        let find_layout = layout("Oneiroi Block Clusters", &find[..used(find.len())]);
        let dispatch_layout = layout("Oneiroi Block Dispatch", &[(0, WRITE)]);
        let layout = layout("Oneiroi Blocks", &all[..used(all.len())]);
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
            find_clusters: pipeline(&find_module, &[Some(&find_layout)], "cs_clusters"),
            find_chunks: pipeline(&find_module, &[Some(&find_layout)], "cs_chunks"),
            units: match outer {
                false => pipeline(&blocks, &[Some(&layout)], "cs_units"),
                true => pipeline(&blocks, &[Some(&layout)], "cs_open"),
            },
            outer: outer.then(|| OuterShaders {
                find_groups: pipeline(&find_module, &[Some(&find_layout)], "cs_groups"),
                write_rows: pipeline(&find_module, &[Some(&find_layout)], "cs_rows"),
                outer: pipeline(&blocks, &with_dispatch, "cs_outer"),
            }),
            fit: pipeline(&blocks, &with_dispatch, "cs_fit"),
            spread: pipeline(&blocks, &with_dispatch, "cs_spread"),
            copies: pipeline(&blocks, &[Some(&layout)], "cs_copies"),
            loose: pipeline(&blocks, &[Some(&layout)], "cs_loose"),
            finish: pipeline(&blocks, &[Some(&layout)], "cs_finish"),
            layout,
            dispatch_layout,
            find_layout,
        }
    }
}

impl BlockPipelines {
    fn of(&self, outer: bool) -> Option<&BlockShaders> {
        match outer {
            false => Some(&self.plain),
            true => self.outer.get(),
        }
    }
}

impl BlockWork {
    /// Finds the clusters, if nothing did before.
    fn record_clusters(&self, pass: &mut wgpu::ComputePass<'_>, shaders: &BlockShaders) {
        let Some((find, found)) = &self.find else {
            return;
        };
        if found.swap(true, Ordering::Relaxed) {
            return;
        }
        pass.set_bind_group(0, find, &[]);
        pass.set_pipeline(&shaders.find_clusters);
        let (x, y) = wrapped(self.clusters, 1);
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(&shaders.find_chunks);
        pass.dispatch_workgroups(self.chunks.div_ceil(64), 1, 1);
        if let (Some(work), Some(outer)) = (&self.outer, &shaders.outer) {
            pass.set_pipeline(&outer.find_groups);
            let (x, y) = wrapped(work.groups, 1);
            pass.dispatch_workgroups(x, y, 1);
            pass.set_pipeline(&outer.write_rows);
            pass.dispatch_workgroups(work.rows.div_ceil(64), 1, 1);
        }
    }

    pub(super) fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.work, 0, Some(BLOCK_CLEARED * 4));
        for dispatch in &self.dispatches {
            encoder.clear_buffer(&dispatch.args, 0, None);
        }
    }

    /// Whether it has anything to do in `step`.
    pub(super) fn has(&self, step: BlockStep) -> bool {
        step != BlockStep::Outer || self.outer.is_some()
    }

    /// Records step `step` of the culling. Each reads what the one before wrote, so all
    /// views go through one of them together in a pass.
    pub(super) fn record(
        &self,
        step: BlockStep,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: &BlockPipelines,
    ) {
        let shaders = pipelines
            .of(self.outer.is_some())
            .expect("made with the work");
        let first = match self.outer {
            None => BlockStep::Units,
            Some(_) => BlockStep::Outer,
        };
        if step == first {
            self.record_clusters(pass, shaders);
        }
        pass.set_bind_group(0, &self.bind_group, &[]);
        let [spread, copies, open] = &self.dispatches;
        match step {
            BlockStep::Outer => {
                let (Some(work), Some(outer)) = (&self.outer, &shaders.outer) else {
                    return;
                };
                pass.set_bind_group(1, &open.write, &[]);
                pass.set_pipeline(&outer.outer);
                let (x, y) = wrapped(work.outer.saturating_mul(work.groups), 64);
                pass.dispatch_workgroups(x, y, 1);
            }
            BlockStep::Units => {
                pass.set_pipeline(&shaders.units);
                match self.outer {
                    Some(_) => pass.dispatch_workgroups_indirect(&open.args, 0),
                    None => {
                        let (x, y) = wrapped(self.units, 64);
                        pass.dispatch_workgroups(x, y, 1);
                    }
                }
            }
            BlockStep::Fit => {
                pass.set_bind_group(1, &spread.write, &[]);
                pass.set_pipeline(&shaders.fit);
                pass.dispatch_workgroups(1, 1, 1);
            }
            BlockStep::Spread => {
                pass.set_bind_group(1, &copies.write, &[]);
                pass.set_pipeline(&shaders.spread);
                pass.dispatch_workgroups_indirect(&spread.args, 0);
            }
            BlockStep::Copies => {
                pass.set_pipeline(&shaders.copies);
                pass.dispatch_workgroups_indirect(&copies.args, 0);
                pass.set_pipeline(&shaders.loose);
                pass.dispatch_workgroups_indirect(&copies.args, 3 * 4);
                if self.finishes {
                    pass.set_pipeline(&shaders.finish);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
        }
    }
}

/// The steps of culling places of a block, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockStep {
    /// Only for places which are in places themselves.
    Outer,
    Units,
    Fit,
    Spread,
    Copies,
}

impl BlockStep {
    pub(super) const ALL: [Self; 5] = [
        Self::Outer,
        Self::Units,
        Self::Fit,
        Self::Spread,
        Self::Copies,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Outer => "Oneiroi Cull Outer",
            Self::Units => "Oneiroi Cull Units",
            Self::Fit => "Oneiroi Cull Fit",
            Self::Spread => "Oneiroi Cull Spread",
            Self::Copies => "Oneiroi Cull Copies",
        }
    }
}

/// How many copies a view keeps room for of a block of `rows` rows in `places` places:
/// at most `most`, but for all where that is less.
pub(super) fn room_for(places: u32, rows: u32, most: u32) -> u32 {
    let chunks = BlockChunks::of(rows);
    let units = u64::from(places) * u64::from(chunks.count);
    // As `cs_fit` counts them if none is thinned out, with some room to spare.
    let all = units * u64::from(chunks.rows) * 20 / 19 + 1;
    all.min(u64::from(most)) as u32
}

/// How many units of `copied` there are, or are listed at most if its places are in places
/// themselves: then it may be far more than a view has copies for.
fn units_listed(copied: &Copied<'_>) -> u32 {
    let block = copied.rows_each;
    let units = (copied.count / block.max(1)).saturating_mul(BlockChunks::of(block).count);
    match copied.outer {
        None => units,
        Some(_) => units.min(copied.room.saturating_mul(2)),
    }
}

/// How many places a view has room for of its own, if those of `copied` are in places
/// themselves. Every one of them has a copy at least.
pub(super) fn opened_places(copied: &Copied<'_>) -> u32 {
    units_listed(copied).min(copied.room)
}

impl DrawStage {
    /// The shaders for places of a block, `outer` if those are in places themselves.
    fn block_shaders(&self, device: &wgpu::Device, outer: bool) -> &BlockShaders {
        let pipelines = &self.cull.as_ref().expect("the view waited for it").blocks;
        match outer {
            false => &pipelines.plain,
            true => (pipelines.outer)
                .get_or_init(|| BlockShaders::new(device, self.source().cache, true)),
        }
    }

    /// Makes room for the rows a view makes of `copied`, whose places are in places
    /// themselves, and returns where those are.
    pub(super) fn fit_opened(
        &mut self,
        preparing: &Preparing<'_>,
        copied: &Copied<'_>,
    ) -> BufferRange {
        let device = preparing.device;
        if self.views[preparing.index].blocks.is_none() {
            let blocks = Blocks::new(device, self.block_shaders(device, true));
            self.views[preparing.index].blocks = Some(blocks);
        }
        let blocks = self.views[preparing.index].blocks.as_mut();
        let blocks = blocks.expect("made right before");
        let rows = u64::from(opened_places(copied)) + u64::from(copied.rows_each);
        let size = rows * u64::from(CopyRow::INFO.words) * 4;
        let opened = match blocks.opened.take() {
            Some(opened) if opened.size() >= size => opened,
            _ => {
                // The rows of the block go there with the clusters.
                blocks.of = None;
                Blocks::storage(device, "Oneiroi Opened Places", size / 4)
            }
        };
        BufferRange::whole(blocks.opened.insert(opened))
    }

    /// What finds the ones worth drawing among `copied`, which are places of a block, for
    /// `draw`.
    pub(super) fn block_work(
        &mut self,
        preparing: &Preparing<'_>,
        copied: &Copied<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
    ) -> BlockWork {
        let index = preparing.index;
        let device = preparing.device;
        let block = copied.rows_each;
        let chunks = BlockChunks::of(block);
        let units = units_listed(copied);
        let clusters = block.div_ceil(CLUSTER_COPIES);
        let mut words = block_list_words(units, copied.room);
        let outer = copied.outer.map(|outer| {
            let inner_units = outer.inner.saturating_mul(chunks.count);
            let groups = inner_units.div_ceil(64);
            let work = OuterWork {
                outer: outer.count,
                groups,
                rows: block,
            };
            let room = outer.count.saturating_mul(groups).min(MOST_OUTER_SEEN);
            let list = words as u32;
            words += u64::from(room);
            (work, inner_units, room, list)
        });
        let opened_at = opened_places(copied);
        let args = BlockArgs {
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
            outer_offset: copied.outer.map_or(0, |outer| outer.offset),
            outer: copied.outer.map_or(0, |outer| outer.count),
            inner: copied.outer.map_or(0, |outer| outer.inner),
            inner_units: outer.as_ref().map_or(0, |&(_, units, ..)| units),
            inner_groups: outer.as_ref().map_or(0, |(work, ..)| work.groups),
            outer_list: outer.as_ref().map_or(0, |&(.., list)| list),
            outer_room: outer.as_ref().map_or(0, |&(.., room, _)| room),
            opened: opened_at,
            _padding: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let pipelines = self.block_shaders(device, outer.is_some()).clone();
        let pipelines = &pipelines;
        let slot = &mut self.views[index];
        let culling = slot.culling.as_ref().expect("made with the copies");
        let blocks = slot
            .blocks
            .get_or_insert_with(|| Blocks::new(device, pipelines));
        let groups = outer.as_ref().map_or(0, |(work, ..)| work.groups);
        blocks.fit(device, clusters + chunks.count + groups, words);
        let opened = outer.as_ref().and(blocks.opened.clone());
        let of = copied.key.map(|key| (key, opened_at));
        if of.is_none() || blocks.of != of {
            blocks.of = of;
            blocks.found = Default::default();
        }
        let find = (!blocks.found.load(Ordering::Relaxed)).then(|| {
            let mut entries = vec![
                copied.rows.0.entry(0),
                args.entry(1),
                whole(2, &culling.spheres),
                whole(6, &blocks.clusters),
            ];
            entries.extend(opened.as_ref().map(|opened| whole(7, opened)));
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Block Clusters"),
                layout: &pipelines.find_layout,
                entries: &entries,
            });
            (bind_group, blocks.found.clone())
        });
        let key = BlockKey {
            rows: copied.rows.0.clone(),
            args,
            spheres: culling.spheres.clone(),
            visible: culling.visible.clone(),
            work: blocks.work.clone(),
            clusters: blocks.clusters.clone(),
            opened,
        };
        let bind_group = slot.blocks_bound.get(key, &mut self.bind_groups, |key| {
            let mut entries = vec![
                key.rows.entry(0),
                key.args.entry(1),
                whole(2, &key.spheres),
                whole(3, &key.visible),
                whole(4, &culling.indirect),
                whole(5, &key.work),
                whole(6, &key.clusters),
            ];
            entries.extend(key.opened.as_ref().map(|opened| whole(7, opened)));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Blocks"),
                layout: &pipelines.layout,
                entries: &entries,
            })
        });
        BlockWork {
            bind_group,
            find,
            work: blocks.work.clone(),
            dispatches: blocks.dispatches.clone(),
            units,
            clusters,
            chunks: chunks.count,
            outer: outer.map(|(work, ..)| work),
            finishes: draw.is_fixed(),
        }
    }
}
