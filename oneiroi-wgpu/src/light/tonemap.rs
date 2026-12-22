//! Drawing into exposed light and bringing it to the screen: the sky
//! behind everything, and the tonemapper after it.

use glam::Mat4;

use super::Environment;

/// What is drawn before the tonemapper: light, exposed, unbounded.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The table of Tony McMapface (MIT or Apache 2.0, Tomasz Stachowiak), as
/// a DDS: 48³ texels of RGB9E5 behind a header with the DX10 extension.
const LUT_DDS: &[u8] = include_bytes!("../../assets/tony_mc_mapface.dds");
const LUT_DIMS: u32 = 48;
const DDS_HEADER: usize = 4 + 124 + 20;

/// The mip of the glossy cube map the sky is drawn from: slightly blurred,
/// so that it stays behind what is drawn.
const SKY_LOD: f32 = 1.5;

/// Draws into a target of exposed light, [`HDR_FORMAT`], what is drawn
/// there over the sky, and then brings it to the screen with the
/// tonemapper Bevy uses by default, Tony McMapface.
pub struct Tonemapper {
    lut: wgpu::TextureView,
    sampler: wgpu::Sampler,
    sky_pipeline: wgpu::RenderPipeline,
    sky_layout: wgpu::BindGroupLayout,
    sky_uniform: wgpu::Buffer,
    /// The bind group of the sky, and the environment it was made for.
    sky: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    tonemap_pipeline: wgpu::RenderPipeline,
    tonemap_layout: wgpu::BindGroupLayout,
    /// The target of light, and the bind group which reads it.
    hdr: Option<(wgpu::TextureView, wgpu::BindGroup)>,
}

impl Tonemapper {
    /// One which brings light to a target of `format`.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let lut = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oneiroi Tony McMapface"),
            size: wgpu::Extent3d {
                width: LUT_DIMS,
                height: LUT_DIMS,
                depth_or_array_layers: LUT_DIMS,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgb9e5Ufloat,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            lut.as_image_copy(),
            lut_texels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(LUT_DIMS * 4),
                rows_per_image: Some(LUT_DIMS),
            },
            lut.size(),
        );
        let lut = lut.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Tonemapper"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let texture = |view_dimension, filterable| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension,
            multisampled: false,
        };
        let sampler_ty = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let sky_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Sky"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(1, texture(wgpu::TextureViewDimension::Cube, true)),
                entry(2, sampler_ty),
            ],
        });
        let tonemap_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Tonemapper"),
            entries: &[
                entry(1, texture(wgpu::TextureViewDimension::D3, true)),
                entry(0, texture(wgpu::TextureViewDimension::D2, false)),
                entry(2, sampler_ty),
            ],
        });
        let full = include_str!("full.wgsl");
        let pipeline = |name,
                        layout: &wgpu::BindGroupLayout,
                        wgsl: &str,
                        entry,
                        format: wgpu::TextureFormat| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: wgpu::ShaderSource::Wgsl(format!("{full}\n{wgsl}").into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(name),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_full"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sky_pipeline = pipeline(
            "Oneiroi Sky",
            &sky_layout,
            include_str!("sky.wgsl"),
            "fs_sky",
            HDR_FORMAT,
        );
        let tonemap_pipeline = pipeline(
            "Oneiroi Tonemapper",
            &tonemap_layout,
            include_str!("tonemap.wgsl"),
            "fs_tonemap",
            format,
        );
        let sky_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Sky"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            lut,
            sampler,
            sky_pipeline,
            sky_layout,
            sky_uniform,
            sky: None,
            tonemap_pipeline,
            tonemap_layout,
            hdr: None,
        }
    }

    /// The target of light of `size` to draw into, after the sky and before
    /// the tonemapper. The same one while the size stays.
    pub fn hdr(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        let size = (size.0.max(1), size.1.max(1));
        if let Some((view, _)) = &self.hdr {
            let texture = view.texture();
            if (texture.width(), texture.height()) == size {
                return view.clone();
            }
        }
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Oneiroi Light"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Tonemapper"),
            layout: &self.tonemap_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.lut),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.hdr = Some((view.clone(), bind_group));
        view
    }

    /// Draws the sky of `environment` as seen through `view_projection`
    /// into the target of light from now on.
    pub fn prepare_sky(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        environment: &Environment,
        view_projection: Mat4,
    ) {
        let mut words = [0f32; 20];
        words[..16].copy_from_slice(&view_projection.inverse().to_cols_array());
        words[16..19].copy_from_slice(&environment.exposed().to_array());
        words[19] = SKY_LOD;
        queue.write_buffer(&self.sky_uniform, 0, bytemuck::cast_slice(&words));
        let (glossy, sampler) = environment.glossy();
        if self.sky.as_ref().is_some_and(|(made, _)| made == glossy) {
            return;
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Sky"),
            layout: &self.sky_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.sky_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(glossy),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        self.sky = Some((glossy.clone(), bind_group));
    }

    /// Clears the target of light to the sky, or to black before
    /// [`Tonemapper::prepare_sky`].
    pub fn draw_sky(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some((hdr, _)) = &self.hdr else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Oneiroi Sky"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: hdr,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some((_, bind_group)) = &self.sky {
            pass.set_pipeline(&self.sky_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Brings the target of light into `bounds` (x, y, width, height in
    /// pixels) of `target`, or all of it.
    pub fn resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        let Some((_, bind_group)) = &self.hdr else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Oneiroi Tonemapper"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let texture = target.texture();
        let (width, height) = (texture.width() as f32, texture.height() as f32);
        let (x, y, w, h) = bounds.unwrap_or((0.0, 0.0, width, height));
        let (left, top) = (x.clamp(0.0, width), y.clamp(0.0, height));
        let (right, bottom) = ((x + w).clamp(0.0, width), (y + h).clamp(0.0, height));
        if right - left < 1.0 || bottom - top < 1.0 {
            return;
        }
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.set_scissor_rect(
            left as u32,
            top as u32,
            (right - left) as u32,
            (bottom - top) as u32,
        );
        pass.set_pipeline(&self.tonemap_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The texels of the table, without the header of the DDS.
fn lut_texels() -> &'static [u8] {
    let texels = &LUT_DDS[DDS_HEADER..];
    debug_assert_eq!(&LUT_DDS[..4], b"DDS ");
    assert_eq!(texels.len(), (LUT_DIMS * LUT_DIMS * LUT_DIMS * 4) as usize);
    texels
}

/// What the tonemapper shows for `light`, on the CPU, nearest texel of the
/// table: for tests of the pass.
#[doc(hidden)]
pub fn tonemapped_at_texel(texel: [u32; 3]) -> [f32; 3] {
    let at = ((texel[2] * LUT_DIMS + texel[1]) * LUT_DIMS + texel[0]) as usize * 4;
    let word = u32::from_le_bytes(lut_texels()[at..at + 4].try_into().expect("4 bytes"));
    // RGB9E5: three 9-bit mantissas and a shared 5-bit exponent.
    let exponent = (word >> 27) as i32 - 15 - 9;
    let scale = 2f32.powi(exponent);
    [
        (word & 0x1ff) as f32 * scale,
        ((word >> 9) & 0x1ff) as f32 * scale,
        ((word >> 18) & 0x1ff) as f32 * scale,
    ]
}
