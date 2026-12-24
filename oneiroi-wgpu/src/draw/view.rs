//! What is drawn into one view.

use std::sync::Arc;

use super::{
    bound::Bound,
    clusters::{Clusters, CopiesKey, UsedClusters},
    copies::CopyBindings,
    cull::Culling,
    lod::{LodBuffers, ViewPrepass},
    material::MaterialDraw,
    pipelines::{DrawKey, GridBuffers},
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

pub(super) struct Prepared {
    pub(super) key: DrawKey,
    pub(super) bind_group: wgpu::BindGroup,
    /// What it is drawn with instead, if it has a material whose pipeline
    /// is ready.
    pub(super) material: Option<MaterialDraw>,
    /// What it is drawn with if it is drawn in slices, one draw for every
    /// batch, see [`DrawStage::use_slices`](super::DrawStage::use_slices).
    pub(super) batches: Option<super::slices::BatchDraws>,
    pub(super) draw: Draw,
    /// Compute work handed over right before the draw.
    pub(super) work: Work,
}

/// The culling of copies.
pub(super) struct CullWork {
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) clusters: Option<UsedClusters>,
    /// How many copies it goes over.
    pub(super) copies: u32,
    /// Whether they are [placed](oneiroi_core::node::Drawable::placed).
    pub(super) placed: bool,
}

/// What a view computes before it is drawn: the culling of copies
/// and the LOD prepass. It is handed over for all views together, once a
/// frame, right before the draw, see [`DrawStage::record_work`](super::DrawStage::record_work).
pub(super) struct Work {
    pub(super) cull: Option<CullWork>,
    /// What makes the copies on points of the view, instead of culling.
    pub(super) scatter: Option<ScatterWork>,
    /// What the LOD prepass of the view binds.
    pub(super) prepass: Option<ViewPrepass>,
    /// Whether the counts of the prepass are copied for the CPU this frame.
    pub(super) count: bool,
    /// How many batches the prepass sorts the patches into.
    pub(super) batches: u32,
}

/// What makes the copies on points of a view: the generator of which type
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

/// The copies a view showed last, and their clusters once it has any.
pub(super) struct ViewClusters {
    pub(super) key: CopiesKey,
    pub(super) clusters: Option<Arc<Clusters>>,
}

/// What is drawn into one view.
pub(super) struct View {
    pub(super) prepared: Option<Prepared>,
    /// Whether it was prepared while shaders were still compiled.
    pub(super) lacks_shader: bool,
    pub(super) cull_bound: Bound<CullKey>,
    /// What it is drawn with without a material.
    pub(super) bound: Bound<BindKey>,
    pub(super) culling: Option<Culling>,
    pub(super) clusters: Option<ViewClusters>,
    pub(super) lod: Option<LodBuffers>,
    /// What makes copies on points.
    pub(super) scattering: Option<Scattering>,
    pub(super) scatter_bound: Bound<ScatterKey>,
    /// Where the constants of its materials are, an entry each, see
    /// [`MATERIAL_BINDING`](oneiroi_shaders::MATERIAL_BINDING), and
    /// what was last written into it.
    pub(super) table: Option<wgpu::Buffer>,
    pub(super) written: Vec<super::material::ConstantRef>,
    pub(super) material_bound: Bound<super::material::MaterialBindKey>,
    /// One for every batch of its slices, see [`DrawStage::use_slices`](super::DrawStage::use_slices).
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
    pub(super) copy_bindings: Option<CopyBindings>,
    /// The records of the prepass, which are made anew with the sorted
    /// list when they grow, and the state, made anew for more batches.
    pub(super) records: Option<(wgpu::Buffer, wgpu::Buffer)>,
}

/// What the bind group of the culling of copies is made of.
#[derive(PartialEq)]
pub(super) struct CullKey {
    /// The page of the rows.
    pub(super) rows: wgpu::Buffer,
    /// Where the places are, if there are any.
    pub(super) table: wgpu::Buffer,
    pub(super) args: BufferRange,
    pub(super) spheres: wgpu::Buffer,
    /// Where the copies which are seen go. The arguments of the draw are
    /// made anew together with it.
    pub(super) visible: wgpu::Buffer,
    /// A stand-in if there are none.
    pub(super) clusters: wgpu::Buffer,
}

/// What the bind group of the generator of copies on points is made of.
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
    pub(super) fn new() -> Self {
        Self {
            prepared: None,
            lacks_shader: false,
            cull_bound: Bound::default(),
            bound: Bound::default(),
            culling: None,
            clusters: None,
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
