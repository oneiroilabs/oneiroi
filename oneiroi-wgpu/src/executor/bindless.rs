//! Binding every page of the store at once.

use std::num::NonZeroU32;

use oneiroi_core::{
    compute::{CALL_WINDOW, Memory, gather},
    store::Handle,
};

use super::{GpuExecutor, MAX_PAGES};

/// What is needed to run anything at all, if the device can.
pub(super) struct Bindless {
    layout: wgpu::BindGroupLayout,
    /// The calls, through the ring.
    pub(super) calls: wgpu::BindGroup,
    pub(super) pipeline_layout: wgpu::PipelineLayout,
    pub(super) gather: wgpu::ComputePipeline,
    /// How many pages one bind group holds.
    max_pages: u32,
    /// Every page, made again when a page is added.
    pub(super) bind_group: Option<wgpu::BindGroup>,
}

impl GpuExecutor {
    pub(super) fn bindless(device: &wgpu::Device, ring: &wgpu::Buffer) -> Option<Bindless> {
        let max_pages = device
            .limits()
            .max_binding_array_elements_per_shader_stage
            .min(MAX_PAGES);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Pages"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: NonZeroU32::new(max_pages),
            }],
        });
        let calls_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Calls"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let calls = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Calls"),
            layout: &calls_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: ring,
                    offset: 0,
                    size: wgpu::BufferSize::new(CALL_WINDOW as u64 * 4),
                }),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Pages"),
            bind_group_layouts: &[Some(&layout), Some(&calls_layout)],
            immediate_size: 0,
        });
        // Without it nothing runs on the device, since what is taken apart
        // there has to be put together there as well.
        let gather = Self::compute_pipeline(
            device,
            &pipeline_layout,
            None,
            "Oneiroi Gather",
            &gather(Memory::Pages),
            "main",
        )
        .inspect_err(|error| eprintln!("oneiroi: no kernels on this device: {error}"))
        .ok()?;
        Some(Bindless {
            layout,
            calls,
            pipeline_layout,
            gather,
            max_pages,
            bind_group: None,
        })
    }

    /// Whether a value is somewhere every kernel can reach it.
    pub(super) fn page_reachable(&self, handle: &Handle) -> bool {
        let Some(bindless) = &self.bindless else {
            return false;
        };
        let max_bytes = self.limits.max_storage_buffer_binding_size;
        handle.page < bindless.max_pages
            && self
                .pages
                .get(handle.page as usize)
                .is_none_or(|page| page.size() <= max_bytes)
    }

    /// The bind group of every page.
    pub(super) fn bind_group(&mut self) -> wgpu::BindGroup {
        let bindless = self.bindless.as_mut().expect("only used where it exists");
        if let Some(bind_group) = &bindless.bind_group {
            return bind_group.clone();
        }
        let pages: Vec<_> = self
            .pages
            .iter()
            .take(bindless.max_pages as usize)
            .map(|page| page.as_entire_buffer_binding())
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Pages"),
            layout: &bindless.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::BufferArray(&pages),
            }],
        });
        bindless.bind_group = Some(bind_group.clone());
        bind_group
    }
}
