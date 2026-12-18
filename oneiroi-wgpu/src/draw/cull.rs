//! Finding the instances worth drawing.

use oneiroi_core::shader::{self, CULL_WORDS, CullArgs};

use crate::background::PipelineCache;

/// The pipelines which find the instances worth drawing, see
/// [`shader::cull`]. The same for every type.
#[derive(Clone)]
pub(super) struct CullPipelines {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) cull: wgpu::ComputePipeline,
    pub(super) finish: wgpu::ComputePipeline,
}

/// What a view needs to cull instances: where the visible ones go, the
/// arguments of the draw after it, and the spheres around the shape.
pub(super) struct Culling {
    pub(super) uniform: wgpu::Buffer,
    pub(super) spheres: wgpu::Buffer,
    /// What `spheres` holds, so they are only uploaded when they change.
    pub(super) uploaded: Vec<[f32; 4]>,
    pub(super) visible: wgpu::Buffer,
    pub(super) indirect: wgpu::Buffer,
}

impl CullPipelines {
    pub(super) fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let wgsl = shader::cull().expect("the cull shader is valid, a test checks it");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Cull"),
            source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
        });
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Cull"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(1, wgpu::BufferBindingType::Uniform),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(3, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Cull"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&*wgsl, entry))),
            })
        };
        Self {
            cull: pipeline("cs_cull"),
            finish: pipeline("cs_finish"),
            layout,
        }
    }
}

impl Culling {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Cull Args"),
                size: size_of::<CullArgs>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            spheres: Self::storage(device, "Oneiroi Spheres", 16),
            uploaded: Vec::new(),
            visible: Self::storage(device, "Oneiroi Visible", 4),
            indirect: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Indirect"),
                size: CULL_WORDS * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            }),
        }
    }

    fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    /// Makes the buffers large enough for `rows` instances and `spheres`.
    pub(super) fn fit(&mut self, device: &wgpu::Device, rows: u32, spheres: usize) {
        let visible = 4 * (1 + rows as u64);
        if self.visible.size() < visible {
            self.visible = Self::storage(device, "Oneiroi Visible", visible.next_power_of_two());
        }
        let spheres = 16 * spheres.max(1) as u64;
        if self.spheres.size() < spheres {
            self.spheres = Self::storage(device, "Oneiroi Spheres", spheres.next_power_of_two());
            self.uploaded.clear();
        }
    }
}
