//! Binding every page of the store at once.

use std::num::NonZeroU32;

use oneiroi_core::{
    compute::{CALL_WINDOW, Memory, gather},
    store::Location,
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
    /// Stands in for pages which can't be bound.
    nothing: wgpu::Buffer,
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
        let nothing = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi No Page"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        Some(Bindless {
            nothing,
            layout,
            calls,
            pipeline_layout,
            gather,
            max_pages,
            bind_group: None,
        })
    }

    /// Whether a value is somewhere every kernel can reach it.
    pub(super) fn page_reachable(&self, location: &Location) -> bool {
        let Some(bindless) = &self.bindless else {
            return false;
        };
        let there = (location.page as usize) < self.pages.len();
        location.page < bindless.max_pages && (!there || self.whole_page(location.page).is_some())
    }

    /// The bind group of every page.
    pub(super) fn bind_group(&mut self) -> wgpu::BindGroup {
        let bindless = self.bindless.as_ref().expect("only used where it exists");
        if let Some(bind_group) = &bindless.bind_group {
            return bind_group.clone();
        }
        // No kernel reads the pages which are too large, see `page_reachable`, but
        // each of the others is bound at its own index, so something has to stand in for them.
        let count = self.pages.len().min(bindless.max_pages as usize) as u32;
        let pages: Vec<_> = (0..count)
            .map(|page| {
                let page = self.whole_page(page).unwrap_or(&bindless.nothing);
                page.as_entire_buffer_binding()
            })
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Pages"),
            layout: &bindless.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::BufferArray(&pages),
            }],
        });
        let bindless = self.bindless.as_mut().expect("found above");
        bindless.bind_group = Some(bind_group.clone());
        bind_group
    }
}
