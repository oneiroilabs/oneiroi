//! Culling references which are places of a block, whatever they are of: sections of a block
//! first, and then only as many references as there is room for.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::{
    types::{DataType, ReferenceRow},
    wgsl::ShaderError,
};
use oneiroi_shaders::{
    BLOCK_CLEARED, BlockArgs, BlockSections, CLUSTER_REFERENCES, CLUSTER_WORDS, Grids, LOD_GRIDS,
    MOST_SEEN, NO_GRIDS, OcclusionTest, Sight, block_list_words,
};

use super::{
    DrawStage,
    bound::whole,
    clusters::ReferencesKey,
    cull::thin_pixels,
    grids::most_looked_at,
    occlusion::occlusion_layout,
    prepare::Preparing,
    references::Referenced,
    uniforms::{BufferRange, UniformSlot},
    view::{BlockKey, BlockWork, Draw, OuterWork},
    work::wrapped,
};
use crate::background::PipelineCache;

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
    /// Both, leaving out what is hidden. Compiled when a view does so for the first time.
    occluded: Arc<[OnceLock<BlockShaders>; 2]>,
}

/// One of the versions of the shader.
#[derive(Clone)]
struct BlockShaders {
    layout: wgpu::BindGroupLayout,
    dispatch_layout: wgpu::BindGroupLayout,
    find_layout: wgpu::BindGroupLayout,
    find_clusters: wgpu::ComputePipeline,
    find_sections: wgpu::ComputePipeline,
    /// What finds the units in the end, `cs_units` or `cs_open`.
    units: wgpu::ComputePipeline,
    outer: Option<OuterShaders>,
    fit: wgpu::ComputePipeline,
    spread: wgpu::ComputePipeline,
    references: wgpu::ComputePipeline,
    /// Not for those which leave out what is hidden: these are never drawn with fixed steps.
    finish: Option<wgpu::ComputePipeline>,
}

/// What there is only for places which are in places themselves.
#[derive(Clone)]
struct OuterShaders {
    find_inner: wgpu::ComputePipeline,
    write_rows: wgpu::ComputePipeline,
    outer: wgpu::ComputePipeline,
}

/// What a view needs to cull places of a block, besides its
/// [`Culling`](super::cull::Culling).
pub(super) struct Blocks {
    /// The clusters of the block and of its sections.
    clusters: wgpu::Buffer,
    /// What `clusters` were found of, with the place of the block in `opened`, and whether that was recorded. A view finds its
    /// own: that is a workgroup for 64 rows of a single block.
    of: Option<(ReferencesKey, u32)>,
    found: Arc<AtomicBool>,
    work: wgpu::Buffer,
    /// The rows a view makes for itself of places which are in places themselves.
    opened: Option<wgpu::Buffer>,
    /// The arguments `cs_fit` writes for `cs_spread`, that for `cs_references`, and `cs_outer`
    /// for `cs_open`.
    dispatches: [Dispatch; 3],
}

/// The arguments of an indirect dispatch, and what the step before writes them by.
#[derive(Clone)]
pub(super) struct Dispatch {
    args: wgpu::Buffer,
    write: wgpu::BindGroup,
}

impl Dispatch {
    fn new(device: &wgpu::Device, pipelines: &BlockShaders) -> Self {
        let args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Block Dispatch"),
            size: 3 * 4,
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
            plain: BlockShaders::new(device, cache, false, false),
            outer: Default::default(),
            occluded: Default::default(),
        }
    }
}

impl BlockShaders {
    /// With `outer` for places which are in places themselves, with `occlusion` to leave out
    /// what is hidden.
    fn new(
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        outer: bool,
        occlusion: bool,
    ) -> Self {
        let module = |wgsl: Result<String, ShaderError>| {
            let wgsl = wgsl.expect("the shader is valid, a test checks it");
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Oneiroi Blocks"),
                source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
            });
            (wgsl, module)
        };
        let blocks = module(oneiroi_shaders::cull_blocks(outer, occlusion));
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
        // Only `cs_finish` writes the arguments of a draw. Without them there is room for what
        // tells whether something is hidden: many devices have 8 storage buffers for a shader.
        let mut all = all[..used(all.len())].to_vec();
        all.retain(|(binding, _)| *binding != 4 || !occlusion);
        let layout = layout("Oneiroi Blocks", &all);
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
        let tests = occlusion.then(|| occlusion_layout(device));
        // What looks at what may be hidden.
        let looks = [Some(&layout), None, tests.as_ref()];
        let looks = &looks[..if occlusion { 3 } else { 1 }];
        let looks_with_dispatch = [Some(&layout), Some(&dispatch_layout), tests.as_ref()];
        let looks_with_dispatch = &looks_with_dispatch[..if occlusion { 3 } else { 2 }];
        Self {
            find_clusters: pipeline(&find_module, &[Some(&find_layout)], "cs_clusters"),
            find_sections: pipeline(&find_module, &[Some(&find_layout)], "cs_sections"),
            units: match outer {
                false => pipeline(&blocks, looks, "cs_units"),
                true => pipeline(&blocks, looks, "cs_open"),
            },
            outer: outer.then(|| OuterShaders {
                find_inner: pipeline(&find_module, &[Some(&find_layout)], "cs_inner"),
                write_rows: pipeline(&find_module, &[Some(&find_layout)], "cs_rows"),
                outer: pipeline(&blocks, looks_with_dispatch, "cs_outer"),
            }),
            fit: pipeline(&blocks, &with_dispatch, "cs_fit"),
            spread: pipeline(&blocks, &with_dispatch, "cs_spread"),
            references: pipeline(&blocks, looks, "cs_references"),
            finish: (!occlusion).then(|| pipeline(&blocks, &[Some(&layout)], "cs_finish")),
            layout,
            dispatch_layout,
            find_layout,
        }
    }
}

impl BlockPipelines {
    fn of(&self, outer: bool, occlusion: bool) -> Option<&BlockShaders> {
        match (outer, occlusion) {
            (false, false) => Some(&self.plain),
            (true, false) => self.outer.get(),
            (outer, true) => self.occluded[outer as usize].get(),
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
        pass.set_pipeline(&shaders.find_sections);
        pass.dispatch_workgroups(self.sections.div_ceil(64), 1, 1);
        if let (Some(work), Some(outer)) = (&self.outer, &shaders.outer) {
            pass.set_pipeline(&outer.find_inner);
            let (x, y) = wrapped(work.clusters, 1);
            pass.dispatch_workgroups(x, y, 1);
            pass.set_pipeline(&outer.write_rows);
            pass.dispatch_workgroups(work.rows.div_ceil(64), 1, 1);
        }
    }

    pub(super) fn clear(&self, encoder: &mut wgpu::CommandEncoder, test: OcclusionTest) {
        // The second culling of a frame thins out no less than the first one.
        let kept = match test {
            OcclusionTest::Off | OcclusionTest::Last => 0,
            OcclusionTest::Now => 2,
        };
        encoder.clear_buffer(&self.work, kept * 4, Some((BLOCK_CLEARED - kept) * 4));
        for dispatch in &self.dispatches {
            encoder.clear_buffer(&dispatch.args, 0, None);
        }
    }

    /// Whether it has anything to do in `step`.
    pub(super) fn has(&self, step: BlockStep) -> bool {
        step != BlockStep::Outer || self.outer.is_some()
    }

    /// Records step `step` of the culling. Each reads what the one before wrote, so all
    /// views go through one of them together in a pass. `frame` is where the
    /// [`OcclusionFrame`](oneiroi_shaders::OcclusionFrame) is.
    pub(super) fn record(
        &self,
        step: BlockStep,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: &BlockPipelines,
        frame: u32,
    ) {
        let shaders = pipelines
            .of(self.outer.is_some(), self.occlusion.is_some())
            .expect("made with the work");
        let first = match self.outer {
            None => BlockStep::Units,
            Some(_) => BlockStep::Outer,
        };
        if step == first {
            self.record_clusters(pass, shaders);
        }
        pass.set_bind_group(0, &self.bind_group, &[]);
        if let Some(occlusion) = &self.occlusion {
            pass.set_bind_group(2, occlusion, &[frame]);
        }
        let [spread, references, open] = &self.dispatches;
        match step {
            BlockStep::Outer => {
                let (Some(work), Some(outer)) = (&self.outer, &shaders.outer) else {
                    return;
                };
                pass.set_bind_group(1, &open.write, &[]);
                pass.set_pipeline(&outer.outer);
                let (x, y) = wrapped(work.outer.saturating_mul(work.clusters), 64);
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
                pass.set_bind_group(1, &references.write, &[]);
                pass.set_pipeline(&shaders.spread);
                pass.dispatch_workgroups_indirect(&spread.args, 0);
            }
            BlockStep::References => {
                pass.set_pipeline(&shaders.references);
                pass.dispatch_workgroups_indirect(&references.args, 0);
                if let Some(finish) = shaders.finish.as_ref().filter(|_| self.finishes) {
                    pass.set_pipeline(finish);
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
    References,
}

impl BlockStep {
    pub(super) const ALL: [Self; 5] = [
        Self::Outer,
        Self::Units,
        Self::Fit,
        Self::Spread,
        Self::References,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Outer => "Oneiroi Cull Outer",
            Self::Units => "Oneiroi Cull Units",
            Self::Fit => "Oneiroi Cull Fit",
            Self::Spread => "Oneiroi Cull Spread",
            Self::References => "Oneiroi Cull References",
        }
    }
}

/// How many units of `referenced` there are, or are listed at most if its places are in places
/// themselves: then it may be far more than a view has references for. No more than
/// [`MOST_SEEN`], which all take time while only those with small references are thinned out.
fn units_listed(referenced: &Referenced<'_>) -> u32 {
    let block = referenced.rows_each;
    let units = (referenced.count / block.max(1)).saturating_mul(BlockSections::of(block).count);
    match referenced.outer {
        None => units,
        Some(_) => units.min(referenced.room.saturating_mul(2)).min(MOST_SEEN),
    }
}

/// How many places a view has room for of its own, if those of `referenced` are in places
/// themselves. Every one of them has a reference at least.
pub(super) fn opened_places(referenced: &Referenced<'_>) -> u32 {
    units_listed(referenced).min(referenced.room)
}

impl DrawStage {
    /// The shaders for places of a block, `outer` if those are in places themselves.
    /// With `occlusion` those which leave out what is hidden.
    fn block_shaders(&self, device: &wgpu::Device, outer: bool, occlusion: bool) -> &BlockShaders {
        let pipelines = &self.cull.as_ref().expect("the view waited for it").blocks;
        let make = || BlockShaders::new(device, self.source().cache, outer, occlusion);
        match (outer, occlusion) {
            (false, false) => &pipelines.plain,
            (true, false) => pipelines.outer.get_or_init(make),
            (outer, true) => pipelines.occluded[outer as usize].get_or_init(make),
        }
    }

    /// Makes room for the rows a view makes of `referenced`, whose places are in places
    /// themselves, and returns where those are.
    pub(super) fn fit_opened(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
    ) -> BufferRange {
        let device = preparing.device;
        if self.views[preparing.index].blocks.is_none() {
            let blocks = Blocks::new(
                device,
                self.block_shaders(device, true, self.occlusion.is_some()),
            );
            self.views[preparing.index].blocks = Some(blocks);
        }
        let blocks = self.views[preparing.index].blocks.as_mut();
        let blocks = blocks.expect("made right before");
        let rows = u64::from(opened_places(referenced)) + u64::from(referenced.rows_each);
        let size = rows * u64::from(ReferenceRow::INFO.words) * 4;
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

    /// What finds the ones worth drawing among `referenced`, which are places of a block, for
    /// `draw`.
    pub(super) fn block_work(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
        occlusion: Option<wgpu::BindGroup>,
    ) -> BlockWork {
        let index = preparing.index;
        let device = preparing.device;
        let block = referenced.rows_each;
        let sections = BlockSections::of(block);
        let units = units_listed(referenced);
        let clusters = block.div_ceil(CLUSTER_REFERENCES);
        let mut words = block_list_words(units, referenced.room);
        let outer = referenced.outer.map(|outer| {
            let inner_units = outer.inner.saturating_mul(sections.count);
            let inner_clusters = inner_units.div_ceil(64);
            let work = OuterWork {
                outer: outer.count,
                clusters: inner_clusters,
                rows: block,
            };
            let room = outer
                .count
                .saturating_mul(inner_clusters)
                .min(MOST_OUTER_SEEN);
            let list = words as u32;
            words += u64::from(room);
            (work, inner_units, room, list)
        });
        let opened_at = opened_places(referenced);
        let args = BlockArgs {
            view_projection: preparing.view.view_projection.to_cols_array_2d(),
            sight: Sight::of(preparing.view.view_projection),
            grid_scales: grids.map_or(NO_GRIDS, Grids::scales),
            most_looked_at: most_looked_at(referenced, grids),
            finest_list: LOD_GRIDS as u32,
            viewport: preparing.viewport(),
            min_pixels: referenced.min_pixels,
            thin_pixels: thin_pixels(preparing, referenced),
            rows_offset: referenced.rows.1,
            rows: block,
            places_offset: referenced.places_offset,
            room: referenced.room,
            slots: referenced.slots,
            vertices: draw.vertices(),
            units,
            clusters,
            sections,
            outer_offset: referenced.outer.map_or(0, |outer| outer.offset),
            outer: referenced.outer.map_or(0, |outer| outer.count),
            inner: referenced.outer.map_or(0, |outer| outer.inner),
            inner_units: outer.as_ref().map_or(0, |&(_, units, ..)| units),
            inner_clusters: outer.as_ref().map_or(0, |(work, ..)| work.clusters),
            outer_list: outer.as_ref().map_or(0, |&(.., list)| list),
            outer_room: outer.as_ref().map_or(0, |&(.., room, _)| room),
            opened: opened_at,
            opened_at: 0,
            _padding: 0,
            _rest: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let pipelines = self
            .block_shaders(device, outer.is_some(), occlusion.is_some())
            .clone();
        let pipelines = &pipelines;
        let slot = &mut self.views[index];
        let culling = slot.culling.as_ref().expect("made with the references");
        let blocks = slot
            .blocks
            .get_or_insert_with(|| Blocks::new(device, pipelines));
        let inner_clusters = outer.as_ref().map_or(0, |(work, ..)| work.clusters);
        blocks.fit(device, clusters + sections.count + inner_clusters, words);
        let opened = outer.as_ref().and(blocks.opened.clone());
        let of = referenced.key.map(|key| (key, opened_at));
        if of.is_none() || blocks.of != of {
            blocks.of = of;
            blocks.found = Default::default();
        }
        let find = (!blocks.found.load(Ordering::Relaxed)).then(|| {
            let mut entries = vec![
                referenced.rows.0.entry(0),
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
            rows: referenced.rows.0.clone(),
            args,
            spheres: culling.spheres.clone(),
            visible: culling.visible.clone(),
            work: blocks.work.clone(),
            clusters: blocks.clusters.clone(),
            opened,
            occlusion: occlusion.is_some(),
        };
        let bind_group = slot.blocks_bound.get(key, &mut self.bind_groups, |key| {
            let mut entries = vec![
                key.rows.entry(0),
                key.args.entry(1),
                whole(2, &key.spheres),
                whole(3, &key.visible),
                whole(5, &key.work),
                whole(6, &key.clusters),
            ];
            entries.extend(key.opened.as_ref().map(|opened| whole(7, opened)));
            if !key.occlusion {
                entries.push(whole(4, &culling.indirect));
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Blocks"),
                layout: &pipelines.layout,
                entries: &entries,
            })
        });
        BlockWork {
            bind_group,
            occlusion,
            find,
            work: blocks.work.clone(),
            dispatches: blocks.dispatches.clone(),
            units,
            clusters,
            sections: sections.count,
            outer: outer.map(|(work, ..)| work),
            finishes: draw.is_fixed(),
        }
    }
}
