//! Occlusion culling: leaving out references which are hidden behind something else, see
//! [`DrawStage::cull_occluded`].

use std::sync::atomic::{AtomicBool, Ordering};

use oneiroi_shaders::{
    OCCLUSION_STATE_WORDS, OcclusionArgs, OcclusionFrame, OcclusionSight, OcclusionTest,
};

use super::{
    DrawStage,
    bound::whole,
    cull::THIN_REFERENCES,
    prepare::Preparing,
    references::Referenced,
    times::PassKind,
    uniforms::{BufferRange, UniformSlot},
    view::Draw,
};

/// How far apart the versions of the [`OcclusionFrame`] are: offsets are multiples of that on
/// every device.
const FRAME_STRIDE: u64 = 256;

const FRAME_BYTES: u64 = size_of::<OcclusionFrame>() as u64;

const TESTS: [OcclusionTest; 3] = [OcclusionTest::Off, OcclusionTest::Last, OcclusionTest::Now];

/// The depth mips of a stage, and what makes them.
pub(super) struct Occlusion {
    /// What they are made of.
    depth: wgpu::TextureView,
    /// An [`OcclusionFrame`] for each [`OcclusionTest`], of even frames and then of odd ones.
    /// None of them ever changes, so nothing is uploaded and no bind group made anew.
    frames: wgpu::Buffer,
    /// Those of the last frame and of this one, which take turns, a layer each. A texture, as
    /// what culls binds as many storage buffers already as devices have to offer.
    mips: wgpu::TextureView,
    state: wgpu::Buffer,
    dispatches: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    decide_group: wgpu::BindGroup,
    decide: wgpu::ComputePipeline,
    first: wgpu::ComputePipeline,
    rest: wgpu::ComputePipeline,
    /// Whether this frame is an odd one.
    odd: AtomicBool,
}

/// What the bind group of the occlusion culling of a view is made of.
#[derive(PartialEq)]
pub(super) struct OcclusionKey {
    args: BufferRange,
    mips: wgpu::TextureView,
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

fn storage() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: false },
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

fn uniform(has_dynamic_offset: bool) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset,
        min_binding_size: None,
    }
}

fn texture(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

/// What shaders bind in group 2 which cull what is hidden.
pub(super) fn occlusion_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Oneiroi Occlusion"),
        entries: &[
            entry(0, uniform(false)),
            entry(1, uniform(true)),
            entry(
                2,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
            ),
            entry(3, storage()),
        ],
    })
}

impl Occlusion {
    fn new(device: &wgpu::Device, depth: &wgpu::TextureView) -> Self {
        let drawn = depth.texture();
        let size = [drawn.width(), drawn.height()];
        let frames = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Occlusion Frames"),
            size: FRAME_STRIDE * 2 * TESTS.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        for odd in [false, true] {
            for test in TESTS {
                let at = u64::from(Self::offset_of(test, odd));
                let frame = OcclusionFrame::new(size, test, odd);
                let mut mapped = frames
                    .get_mapped_range_mut(at..at + FRAME_BYTES)
                    .expect("mapped at creation");
                mapped.copy_from_slice(bytemuck::bytes_of(&frame));
            }
        }
        frames.unmap();
        let buffer = |label, words: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: words * 4,
                usage: wgpu::BufferUsages::STORAGE | usage,
                mapped_at_creation: false,
            })
        };
        let [width, height] = OcclusionFrame::texture_size(size);
        let mips = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oneiroi Depth Mips"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mips = mips.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let none = wgpu::BufferUsages::empty();
        let state = buffer("Oneiroi Occlusion State", OCCLUSION_STATE_WORDS, none);
        let indirect = wgpu::BufferUsages::INDIRECT;
        let dispatches = buffer("Oneiroi Depth Mips Dispatches", 6, indirect);

        let wgsl = oneiroi_shaders::depth_mips().expect("the shader is valid, a test checks it");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Depth Mips"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Depth Mips"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                ),
                entry(2, uniform(true)),
                entry(
                    3,
                    wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::ReadWrite,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                    },
                ),
            ],
        });
        let decide_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Depth Mips Decide"),
            entries: &[entry(0, storage()), entry(1, storage())],
        });
        let pipeline = |layouts: &[Option<&wgpu::BindGroupLayout>], entry| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Depth Mips"),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Depth Mips"),
            layout: &layout,
            entries: &[
                texture(0, depth),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                Self::frame(&frames).entry(2),
                texture(3, &mips),
            ],
        });
        let decide_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Depth Mips Decide"),
            layout: &decide_layout,
            entries: &[whole(0, &state), whole(1, &dispatches)],
        });
        Self {
            depth: depth.clone(),
            decide: pipeline(&[Some(&layout), Some(&decide_layout)], "cs_decide"),
            first: pipeline(&[Some(&layout)], "cs_first"),
            rest: pipeline(&[Some(&layout)], "cs_rest"),
            frames,
            mips,
            state,
            dispatches,
            bind_group,
            decide_group,
            odd: AtomicBool::new(false),
        }
    }

    /// One of the versions, whose place is given when it is bound.
    fn frame(frames: &wgpu::Buffer) -> BufferRange {
        BufferRange {
            buffer: frames.clone(),
            offset: 0,
            size: wgpu::BufferSize::new(FRAME_BYTES),
        }
    }

    fn offset_of(test: OcclusionTest, odd: bool) -> u32 {
        (odd as u32 * TESTS.len() as u32 + test as u32) * FRAME_STRIDE as u32
    }

    /// Begins a frame which culls twice.
    pub(super) fn begin(&self) {
        self.odd.fetch_not(Ordering::Relaxed);
    }

    /// Where the [`OcclusionFrame`] of `test` is in this frame.
    pub(super) fn offset(&self, test: OcclusionTest) -> u32 {
        Self::offset_of(test, self.odd.load(Ordering::Relaxed))
    }

    /// Makes the depth mips of what was drawn by now, if that pays.
    pub(super) fn record_mips(&self, stage: &DrawStage, encoder: &mut wgpu::CommandEncoder) {
        const LABEL: &str = "Oneiroi Depth Mips";
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(LABEL),
            timestamp_writes: stage.compute_times(PassKind::Cull, LABEL),
        });
        pass.set_bind_group(0, &self.bind_group, &[self.offset(OcclusionTest::Now)]);
        pass.set_bind_group(1, &self.decide_group, &[]);
        pass.set_pipeline(&self.decide);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_bind_group(1, None, &[]);
        pass.set_pipeline(&self.first);
        pass.dispatch_workgroups_indirect(&self.dispatches, 0);
        pass.set_pipeline(&self.rest);
        pass.dispatch_workgroups_indirect(&self.dispatches, 12);
    }
}

impl DrawStage {
    /// Leaves out references which are hidden behind what is drawn into `depth`, a depth
    /// buffer of `Depth32Float` with one sample which can be bound as a texture. `None` draws
    /// them all.
    ///
    /// Whoever draws does that twice then: [`DrawStage::record_first`] and
    /// [`DrawStage::draw_in`] leave out what was hidden in the last frame, and
    /// [`DrawStage::record_again`] and [`DrawStage::draw_again_in`] draw what of that
    /// is not any more. All of `depth` has to be what is drawn into.
    pub fn cull_occluded(&mut self, device: &wgpu::Device, depth: Option<&wgpu::TextureView>) {
        match (depth, &self.occlusion) {
            (None, _) => self.occlusion = None,
            (Some(depth), Some(occlusion)) if occlusion.depth == *depth => {}
            (Some(depth), _) => self.occlusion = Some(Occlusion::new(device, depth)),
        }
    }

    /// What the view binds to leave out what is hidden of `referenced`, `None` if it
    /// draws all.
    pub(super) fn occlusion_bound(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
        draw: &Draw,
    ) -> Option<wgpu::BindGroup> {
        let index = preparing.index;
        // Fewer take less time than all that tells which are hidden. With fixed steps there is
        // one buffer more, which some devices have no room for, and that is seldom drawn.
        let few = referenced.count < THIN_REFERENCES;
        if few || self.is_shadow_view(index) || draw.is_fixed() {
            return None;
        }
        self.occlusion.as_ref()?;
        let now = OcclusionSight::of(preparing.view.view_projection);
        let last = self.views[index].sight.replace(now).unwrap_or(now);
        let args = self.set_args(index, UniformSlot::Occlusion, &OcclusionArgs { last, now });
        let occlusion = self.occlusion.as_ref()?;
        let key = OcclusionKey {
            args,
            mips: occlusion.mips.clone(),
        };
        let slot = &mut self.views[index];
        let made = &mut self.bind_groups;
        Some(slot.occlusion_bound.get(key, made, |key| {
            let device = preparing.device;
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Occlusion"),
                layout: &occlusion_layout(device),
                entries: &[
                    key.args.entry(0),
                    Occlusion::frame(&occlusion.frames).entry(1),
                    texture(2, &key.mips),
                    whole(3, &occlusion.state),
                ],
            })
        }))
    }
}

const _: () = assert!(FRAME_BYTES <= FRAME_STRIDE);
