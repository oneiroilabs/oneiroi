//! What is drawn into one view.

use super::{
    DrawStage,
    bound::Bound,
    cull::Culling,
    lod::{LodBuffers, ViewPrepass},
    material::MaterialDraw,
    pipelines::DrawKey,
    scatter::Scattering,
    uniforms::Slice,
};
use crate::mesh::depth_texture;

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
    /// What the LOD prepass sorted, a multi draw of every bucket, which
    /// learn which bucket they are of from `vertices`, see
    /// [`lod_bucket_vertices`].
    Buckets {
        state: wgpu::Buffer,
        vertices: wgpu::Buffer,
    },
}

pub(super) struct Prepared {
    pub(super) key: DrawKey,
    pub(super) bind_group: wgpu::BindGroup,
    /// What it is drawn with instead, if it has a material whose pipeline
    /// is ready.
    pub(super) material: Option<MaterialDraw>,
    /// What it is drawn with if it is drawn in runs, one draw for every
    /// group, see [`DrawStage::use_runs`].
    pub(super) groups: Option<super::runs::Groups>,
    pub(super) draw: Draw,
    /// Compute work handed over right before the draw.
    pub(super) work: Work,
}

/// What a view computes before it is drawn: the culling of instances
/// and the LOD prepass. It is handed over for all views together, once a
/// frame, right before the draw, see [`DrawStage::record_work`].
pub(super) struct Work {
    /// The bind group of the culling and how many instances it goes over.
    pub(super) cull: Option<(wgpu::BindGroup, u32)>,
    /// What makes the copies on points of the view, instead of culling.
    pub(super) scatter: Option<ScatterWork>,
    /// What the LOD prepass of the view binds.
    pub(super) prepass: Option<ViewPrepass>,
    /// Whether the counts of the prepass are copied for the CPU this frame.
    pub(super) count: bool,
    /// How many groups the prepass sorts the patches into.
    pub(super) groups: u32,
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

/// What is drawn into one view.
pub(super) struct View {
    /// Shared with every view of the same size: each pass clears it first.
    pub(super) depth: wgpu::TextureView,
    pub(super) prepared: Option<Prepared>,
    pub(super) cull_bound: Bound<CullKey>,
    /// What it is drawn with without a material.
    pub(super) bound: Bound<BindKey>,
    pub(super) culling: Option<Culling>,
    pub(super) lod: Option<LodBuffers>,
    /// What makes copies on points.
    pub(super) scattering: Option<Scattering>,
    pub(super) scatter_bound: Bound<ScatterKey>,
    /// Where the constants of its materials are, an entry each, see
    /// [`MATERIAL_BINDING`](oneiroi_core::shader::MATERIAL_BINDING), and
    /// what was last written into it.
    pub(super) table: Option<wgpu::Buffer>,
    pub(super) written: Vec<super::material::Entry>,
    pub(super) material_bound: Bound<super::material::MaterialBindKey>,
    /// One for every group of its runs, see [`DrawStage::use_runs`].
    pub(super) groups_bound: Vec<Bound<super::runs::GroupBindKey>>,
    /// The run table, where it was written to: the records, and the word
    /// it starts at.
    pub(super) run_table: Option<(wgpu::Buffer, u64, Vec<u32>)>,
}

/// What a bind group of a view is made of: the pipeline it is for, the
/// page it reads, and where its arguments are.
#[derive(Clone, PartialEq)]
pub(super) struct BindKey {
    pub(super) pipeline: DrawKey,
    pub(super) page: wgpu::Buffer,
    pub(super) args: Slice,
    /// The pages of the rows and of the offsets of instances, and where
    /// the visible ones are.
    pub(super) instanced: Option<(wgpu::Buffer, wgpu::Buffer, Slice, wgpu::Buffer)>,
    /// The records of the prepass, which are made anew with the sorted
    /// list when they grow, and the state, made anew for more groups.
    pub(super) records: Option<(wgpu::Buffer, wgpu::Buffer)>,
}

/// What the bind group of the culling of instances is made of.
#[derive(PartialEq)]
pub(super) struct CullKey {
    /// The page of the rows.
    pub(super) rows: wgpu::Buffer,
    pub(super) args: Slice,
    pub(super) spheres: wgpu::Buffer,
    /// Where the instances which are seen go. The arguments of the draw are
    /// made anew together with it.
    pub(super) visible: wgpu::Buffer,
}

/// What the bind group of the generator of copies on points is made of.
#[derive(PartialEq)]
pub(super) struct ScatterKey {
    /// The page of what the points are spread over.
    pub(super) elements: wgpu::Buffer,
    pub(super) args: Slice,
    pub(super) spheres: wgpu::Buffer,
    pub(super) work: wgpu::Buffer,
    pub(super) rows: wgpu::Buffer,
    /// See [`CullKey::visible`].
    pub(super) visible: wgpu::Buffer,
}

impl View {
    pub(super) fn new(depth: wgpu::TextureView) -> Self {
        Self {
            depth,
            prepared: None,
            cull_bound: Bound::default(),
            bound: Bound::default(),
            culling: None,
            lod: None,
            scattering: None,
            scatter_bound: Bound::default(),
            table: None,
            written: Vec::new(),
            material_bound: Bound::default(),
            groups_bound: Vec::new(),
            run_table: None,
        }
    }
}

impl DrawStage {
    /// A depth buffer of `size`, the same for every view of that size.
    pub(super) fn depth(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        if let Some((_, depth)) = self.depths.iter().find(|(of, _)| *of == size) {
            return depth.clone();
        }
        // Sizes no view has anymore are let go.
        let views = &self.views;
        self.depths.retain(|(of, _)| {
            views.iter().any(|view| {
                let texture = view.depth.texture();
                (texture.width(), texture.height()) == *of
            })
        });
        let depth = depth_texture(device, size);
        self.depths.push((size, depth.clone()));
        depth
    }
}
