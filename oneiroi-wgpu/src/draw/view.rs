//! What is drawn into one view.

use oneiroi_core::shader::{DrawArgs, InstanceArgs, LodArgs};

use super::{
    DrawStage,
    cull::Culling,
    lod::{LodBuffers, ViewPrepass},
    material::MaterialDraw,
    pipelines::{Kind, MaterialKey},
    scatter::Scattering,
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
    pub(super) key: (&'static str, Kind),
    pub(super) bind_group: wgpu::BindGroup,
    /// What it is drawn with instead, if it has a material whose pipeline
    /// is ready.
    pub(super) material: Option<MaterialDraw>,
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
    pub(super) uniform: wgpu::Buffer,
    pub(super) lod_uniform: wgpu::Buffer,
    /// Shared with every view of the same size: each pass clears it first.
    pub(super) depth: wgpu::TextureView,
    pub(super) prepared: Option<Prepared>,
    /// The bind group of the culling of the last frame, and the buffers
    /// it was made for: the page of the rows, the spheres and where the
    /// visible ones go.
    pub(super) cull_bound: Option<([wgpu::Buffer; 3], wgpu::BindGroup)>,
    /// The bind group of the last frame, and what it was made for. Pages
    /// and uniforms stay, so it can almost always be used again.
    pub(super) bound: Option<(BindKey, wgpu::BindGroup)>,
    pub(super) instance_uniform: wgpu::Buffer,
    pub(super) culling: Option<Culling>,
    pub(super) lod: Option<LodBuffers>,
    /// What makes copies on points, and the bind group of it of the last
    /// frame with what it was made for.
    pub(super) scattering: Option<Scattering>,
    pub(super) scatter_bound: Option<([wgpu::Buffer; 5], wgpu::BindGroup)>,
    /// The constants of the material, a `vec4<f32>` each.
    pub(super) constants: Option<wgpu::Buffer>,
    /// What was last copied into `constants`.
    pub(super) copied: Option<super::material::Copied>,
    /// The bind group of the material of the last frame, and what it was
    /// made for: its constants, if it reads any, and the images it binds
    /// with them, of a version of all images.
    pub(super) material_bound: Option<(
        (
            BindKey,
            MaterialKey,
            Option<(wgpu::Buffer, Vec<crate::images::ImageId>, u64)>,
        ),
        wgpu::BindGroup,
    )>,
}

/// What a bind group of a view is made of: the pipeline it is for, the
/// page it reads, and which of the two uniforms.
#[derive(Clone, PartialEq)]
pub(super) struct BindKey {
    pub(super) pipeline: (&'static str, Kind),
    pub(super) page: wgpu::Buffer,
    pub(super) lod: bool,
    /// The pages of the rows and of the offsets of instances, and where
    /// the visible ones are.
    pub(super) instanced: Option<(wgpu::Buffer, wgpu::Buffer, wgpu::Buffer)>,
    /// The records of the prepass, which are made anew with the sorted
    /// list when they grow.
    pub(super) records: Option<wgpu::Buffer>,
}

impl View {
    pub(super) fn new(device: &wgpu::Device, depth: wgpu::TextureView) -> Self {
        // The LOD prepass reads the uniforms as storage buffers, out of a
        // binding array of all views, see [`LodShader`].
        let uniform = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            uniform: uniform("Oneiroi Draw Args", size_of::<DrawArgs>() as u64),
            lod_uniform: uniform("Oneiroi Lod Args", size_of::<LodArgs>() as u64),
            instance_uniform: uniform("Oneiroi Instance Args", size_of::<InstanceArgs>() as u64),
            depth,
            prepared: None,
            cull_bound: None,
            bound: None,
            culling: None,
            lod: None,
            scattering: None,
            scatter_bound: None,
            constants: None,
            copied: None,
            material_bound: None,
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
