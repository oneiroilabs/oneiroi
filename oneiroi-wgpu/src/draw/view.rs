//! What is drawn into one view.

use std::sync::{Arc, atomic::AtomicBool};

use oneiroi_shaders::OcclusionSight;

use super::{
    blocks::{Blocks, Dispatch},
    bound::Bound,
    clusters::{Clusters, ReferencesKey, UsedClusters},
    cull::Culling,
    lod::{LodBuffers, ViewPrepass},
    material::MaterialDraw,
    occlusion::OcclusionKey,
    pipelines::{DrawKey, GridBuffers},
    references::ReferenceBindings,
    scatter::Scattering,
    uniforms::BufferRange,
};

pub(super) enum Draw {
    Vertices {
        vertices: u32,
        instances: u32,
    },
    /// What the culling found worth drawing.
    Indirect {
        buffer: wgpu::Buffer,
    },
    /// What the LOD prepass sorted, drawn with task shaders.
    Tasks {
        state: wgpu::Buffer,
    },
    /// What the LOD prepass sorted, an indexed multi draw of every bucket.
    Buckets {
        state: wgpu::Buffer,
        grid: GridBuffers,
    },
}

impl Draw {
    /// How many of each reference it draws, if its detail is fixed.
    pub(super) fn vertices(&self) -> u32 {
        match self {
            Self::Vertices { vertices, .. } => *vertices,
            Self::Indirect { .. } | Self::Tasks { .. } | Self::Buckets { .. } => 0,
        }
    }

    /// Whether it reads its arguments from what the culling wrote.
    pub(super) fn is_fixed(&self) -> bool {
        matches!(self, Self::Vertices { .. } | Self::Indirect { .. })
    }
}

pub(super) struct Prepared {
    pub(super) key: DrawKey,
    pub(super) bind_group: wgpu::BindGroup,
    /// What it is drawn with instead, if it has a material whose pipeline
    /// is ready.
    pub(super) material: Option<MaterialDraw>,
    /// What it is drawn with if it is drawn in slices, one draw for every
    /// draw batch, see [`DrawStage::use_slices`](super::DrawStage::use_slices).
    pub(super) draw_batches: Option<super::slices::BatchDraws>,
    pub(super) draw: Draw,
    /// Compute work handed over right before the draw.
    pub(super) work: Work,
}

/// The culling of references.
pub(super) enum CullWork {
    Each(EachWork),
    Blocks(BlockWork),
}

impl CullWork {
    /// What it leaves out what is hidden with, `None` if it does not.
    pub(super) fn occlusion(&self) -> Option<&wgpu::BindGroup> {
        match self {
            Self::Each(each) => each.occlusion.as_ref(),
            Self::Blocks(blocks) => blocks.occlusion.as_ref(),
        }
    }
}

/// The culling of references one by one.
pub(super) struct EachWork {
    pub(super) bind_group: wgpu::BindGroup,
    /// See [`CullWork::occlusion`].
    pub(super) occlusion: Option<wgpu::BindGroup>,
    pub(super) by: CullBy,
    /// How many references it goes over.
    pub(super) references: u32,
    /// Whether the draw reads its arguments from what it finds.
    pub(super) finishes: bool,
}

/// How references are culled one by one.
pub(super) enum CullBy {
    Rows,
    Clusters(UsedClusters),
    Places,
}

/// The culling of references which are places of a block, see
/// [`cull_blocks`](oneiroi_shaders::cull_blocks).
pub(super) struct BlockWork {
    pub(super) bind_group: wgpu::BindGroup,
    /// See [`CullWork::occlusion`].
    pub(super) occlusion: Option<wgpu::BindGroup>,
    /// What finds the clusters, if nothing did when the view was prepared, and whether
    /// that was recorded.
    pub(super) find: Option<(wgpu::BindGroup, Arc<AtomicBool>)>,
    pub(super) work: wgpu::Buffer,
    pub(super) dispatches: [Dispatch; 3],
    pub(super) units: u32,
    /// Of the block.
    pub(super) clusters: u32,
    pub(super) sections: u32,
    /// If its places are in places themselves.
    pub(super) outer: Option<OuterWork>,
    /// See [`EachWork::finishes`].
    pub(super) finishes: bool,
}

/// What a view goes over besides where places are in places themselves.
pub(super) struct OuterWork {
    /// How many outer places there are.
    pub(super) outer: u32,
    /// How many times 64 units are in each.
    pub(super) clusters: u32,
    /// How many rows the block has.
    pub(super) rows: u32,
}

/// What a view computes before it is drawn: the culling of references
/// and the LOD prepass. It is handed over for all views together, once a
/// frame, right before the draw, see [`DrawStage::record_work`](super::DrawStage::record_work).
pub(super) struct Work {
    pub(super) cull: Option<CullWork>,
    /// What makes the references on points of the view, instead of culling.
    pub(super) scatter: Option<ScatterWork>,
    /// What the LOD prepass of the view binds.
    pub(super) prepass: Option<ViewPrepass>,
    /// What the quads of its smallest references are worked out with, if it has any.
    pub(super) quads: Option<wgpu::BindGroup>,
    /// Whether the counts of the prepass are copied for the CPU this frame.
    pub(super) count: bool,
    /// How many draw batches the prepass sorts the patches into.
    pub(super) draw_batches: u32,
}

/// What makes the references on points of a view: the generator of which type
/// of surface, its bind group, over how many elements, and the buffers it
/// clears and copies its arguments out of.
pub(super) struct ScatterWork {
    pub(super) source: &'static str,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) elements: u32,
    pub(super) work: wgpu::Buffer,
    pub(super) dispatch: wgpu::Buffer,
    pub(super) visible: wgpu::Buffer,
}

/// The references a view showed last, and their clusters once it has any.
pub(super) struct ViewClusters {
    pub(super) key: ReferencesKey,
    pub(super) clusters: Option<Arc<Clusters>>,
}

/// What is drawn into one view.
pub(super) struct View {
    pub(super) prepared: Option<Prepared>,
    /// Whether it was prepared while shaders were still compiled.
    pub(super) lacks_shader: bool,
    pub(super) cull_bound: Bound<CullKey>,
    pub(super) occlusion_bound: Bound<OcclusionKey>,
    /// Where it is counted how many triangles are hidden, once that was asked.
    pub(super) hidden: Option<wgpu::Buffer>,
    /// Where it was seen from in the last even frame which made depth mips, and in the last
    /// odd one.
    pub(super) sights: [Option<OcclusionSight>; 2],
    /// What it is drawn with without a material.
    pub(super) bound: Bound<BindKey>,
    pub(super) culling: Option<Culling>,
    pub(super) clusters: Option<ViewClusters>,
    pub(super) blocks: Option<Blocks>,
    pub(super) blocks_bound: Bound<BlockKey>,
    /// See [`Work::quads`].
    pub(super) quads_bound: Bound<ReferenceBindings>,
    pub(super) lod: Option<LodBuffers>,
    /// What makes references on points.
    pub(super) scattering: Option<Scattering>,
    pub(super) scatter_bound: Bound<ScatterKey>,
    /// Where the constants of its materials are, an entry each, see
    /// [`MATERIAL_BINDING`](oneiroi_shaders::MATERIAL_BINDING), and
    /// what was last written into it.
    pub(super) table: Option<wgpu::Buffer>,
    pub(super) written: Vec<super::material::ValueRef>,
    pub(super) material_bound: Bound<super::material::MaterialBindKey>,
    /// One for every draw batch of its slices, see [`DrawStage::use_slices`](super::DrawStage::use_slices).
    pub(super) batches_bound: Vec<Bound<super::slices::BatchBindKey>>,
    /// The slice table, where it was written to: the records, and the word
    /// it starts at.
    pub(super) slice_table: Option<(wgpu::Buffer, u64, Vec<u32>)>,
}

/// What a bind group of a view is made of: the pipeline it is for, the
/// page it reads, and where its arguments are.
#[derive(Clone, PartialEq)]
pub(super) struct BindKey {
    pub(super) pipeline: DrawKey,
    pub(super) page: wgpu::Buffer,
    pub(super) args: BufferRange,
    pub(super) reference_bindings: Option<ReferenceBindings>,
    /// The records of the prepass, which are made anew with the sorted
    /// list when they grow, and the state, made anew for more draw batches.
    pub(super) records: Option<(wgpu::Buffer, wgpu::Buffer)>,
}

/// What the bind group of the culling of references is made of.
#[derive(PartialEq)]
pub(super) struct CullKey {
    /// The rows, or the page they are in.
    pub(super) rows: BufferRange,
    /// Where the places are, if there are any.
    pub(super) table: wgpu::Buffer,
    pub(super) args: BufferRange,
    pub(super) spheres: wgpu::Buffer,
    /// Where the references which are seen go. The arguments of the draw are
    /// made anew together with it.
    pub(super) visible: wgpu::Buffer,
}

/// What the bind group of the culling of places of a block is made of.
#[derive(PartialEq)]
pub(super) struct BlockKey {
    pub(super) rows: BufferRange,
    pub(super) args: BufferRange,
    pub(super) spheres: wgpu::Buffer,
    /// See [`CullKey::visible`].
    pub(super) visible: wgpu::Buffer,
    pub(super) work: wgpu::Buffer,
    pub(super) clusters: wgpu::Buffer,
    /// The rows the view makes, if the places are in places themselves.
    pub(super) opened: Option<wgpu::Buffer>,
    /// Whether it is for the shaders which leave out what is hidden.
    pub(super) occlusion: bool,
}

/// What the bind group of the generator of references on points is made of.
#[derive(PartialEq)]
pub(super) struct ScatterKey {
    /// The page of what the points are spread over.
    pub(super) elements: wgpu::Buffer,
    pub(super) args: BufferRange,
    pub(super) spheres: wgpu::Buffer,
    pub(super) work: wgpu::Buffer,
    pub(super) rows: wgpu::Buffer,
    /// See [`CullKey::visible`].
    pub(super) visible: wgpu::Buffer,
}

impl View {
    /// Whether it is drawn a second time for what was hidden in the last frame.
    pub(super) fn culls_occluded(&self) -> bool {
        let work = self.prepared.as_ref().map(|prepared| &prepared.work);
        work.and_then(|work| work.cull.as_ref()?.occlusion())
            .is_some()
    }

    pub(super) fn new() -> Self {
        Self {
            prepared: None,
            lacks_shader: false,
            cull_bound: Bound::default(),
            occlusion_bound: Bound::default(),
            hidden: None,
            sights: [None; 2],
            bound: Bound::default(),
            culling: None,
            clusters: None,
            blocks: None,
            blocks_bound: Bound::default(),
            quads_bound: Bound::default(),
            lod: None,
            scattering: None,
            scatter_bound: Bound::default(),
            table: None,
            written: Vec::new(),
            material_bound: Bound::default(),
            batches_bound: Vec::new(),
            slice_table: None,
        }
    }
}
