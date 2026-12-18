//! How lit materials are lit: one sun and the light from all around, an
//! environment prefiltered on the GPU once, when it is made. See
//! `lighting.wgsl` in the core for how a material reads it.

mod tonemap;

use std::fmt::Write;

use glam::Vec3;
use oneiroi_core::shader::LightingArgs;

pub use tonemap::{HDR_FORMAT, Tonemapper, tonemapped_at_texel};

/// A clear sky with a sun, the default environment. The sky is light from
/// all around, the sun is light from one direction; both are in physical
/// units, which the exposure brings to what the tonemapper expects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sky {
    /// Towards the sun.
    pub sun_direction: Vec3,
    /// Illuminance of the sun, in lux.
    pub sun_illuminance: f32,
    pub sun_color: Vec3,
    /// Luminance of the sky straight up, in cd/m², per channel.
    pub zenith: Vec3,
    /// Luminance of the sky at the horizon.
    pub horizon: Vec3,
    /// Luminance of the ground, everywhere below the horizon.
    pub ground: Vec3,
    /// Luminance of the sky right around the sun, in its colour, which
    /// fades over a wide circle: `0` for none.
    pub glow: f32,
    /// The exposure, as an EV100: higher is darker. Bevy's default.
    pub ev100: f32,
}

impl Default for Sky {
    fn default() -> Self {
        Self {
            sun_direction: Vec3::new(0.45, 0.75, 0.35).normalize(),
            sun_illuminance: 3000.0,
            sun_color: Vec3::new(1.0, 0.96, 0.9),
            zenith: Vec3::new(140.0, 220.0, 380.0),
            horizon: Vec3::new(380.0, 400.0, 420.0),
            ground: Vec3::new(110.0, 100.0, 90.0),
            glow: 600.0,
            ev100: 9.7,
        }
    }
}

impl Sky {
    /// The same light from everywhere, no sun: what a test of the lighting
    /// can work out by hand. `luminance` is exposed already.
    pub fn uniform(luminance: Vec3) -> Self {
        Self {
            sun_illuminance: 0.0,
            zenith: luminance,
            horizon: luminance,
            ground: luminance,
            glow: 0.0,
            ev100: EV100_UNEXPOSED,
            ..Self::default()
        }
    }

    /// What every value of light is multiplied by before the tonemapper,
    /// the way Bevy does it.
    pub fn exposure(&self) -> f32 {
        1.0 / (2.0f32.powf(self.ev100) * 1.2)
    }

    /// `fn radiance(dir: vec3<f32>) -> vec3<f32>` of this sky, which the
    /// prefiltering and the background read.
    fn radiance_wgsl(&self) -> String {
        let v = |v: Vec3| format!("vec3<f32>({:?}, {:?}, {:?})", v.x, v.y, v.z);
        let sun = self.sun_direction.normalize_or(Vec3::Y);
        let mut wgsl = String::new();
        let _ = writeln!(
            wgsl,
            "fn radiance(dir: vec3<f32>) -> vec3<f32> {{
    let up = dir.y;
    let sky = mix({horizon}, {zenith}, sqrt(saturate(up)));
    let glow = {sun_color} * {glow:?} * pow(saturate(dot(dir, {sun})), 8.0);
    // Softly into the ground, so that the horizon is no edge to alias.
    return mix({ground}, sky + glow, smoothstep(-0.04, 0.0, up));
}}",
            horizon = v(self.horizon),
            zenith = v(self.zenith),
            ground = v(self.ground),
            glow = self.glow,
            sun = v(sun),
            sun_color = v(self.sun_color),
        );
        wgsl
    }
}

/// The EV100 whose exposure is 1: light is drawn as it is.
pub const EV100_UNEXPOSED: f32 = -0.263_034_4;

/// The texels along a side of the largest mip of the glossy cube map.
const GLOSSY_SIZE: u32 = 128;
/// From the size down to 1 texel, each mip for a rougher surface.
const GLOSSY_MIPS: u32 = GLOSSY_SIZE.ilog2() + 1;
/// GGX samples per texel of a mip.
const GLOSSY_SAMPLES: u32 = 256;
/// Directions the spherical harmonics are projected over.
const SH_SAMPLES: u32 = 64 * 256;

/// An environment prefiltered for lighting, and the uniform which goes
/// with it: what group [`LIGHTING_GROUP`](oneiroi_core::shader::LIGHTING_GROUP)
/// of a draw shader with a material binds. Cheap to clone.
#[derive(Clone)]
pub struct Environment {
    sky: Sky,
    args: wgpu::Buffer,
    sh: wgpu::Buffer,
    glossy: wgpu::TextureView,
    sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
}

/// The layout of group [`LIGHTING_GROUP`](oneiroi_core::shader::LIGHTING_GROUP).
/// The same for every device, so pipelines made with one made elsewhere
/// take the bind group of any [`Environment`].
pub fn lighting_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let fragment = wgpu::ShaderStages::FRAGMENT;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Oneiroi Lighting"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: fragment,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: fragment,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: fragment,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::Cube,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: fragment,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

impl Environment {
    /// Prefilters `sky` on the GPU: submitted at once, nothing waits for
    /// it, and whatever draws with it after runs after it.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sky: &Sky) -> Self {
        let glossy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oneiroi Glossy Environment"),
            size: wgpu::Extent3d {
                width: GLOSSY_SIZE,
                height: GLOSSY_SIZE,
                depth_or_array_layers: 6,
            },
            mip_level_count: GLOSSY_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let sh = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Environment SH"),
            size: 9 * 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Self::prefilter(device, queue, sky, &glossy, &sh);

        let args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Lighting Args"),
            size: size_of::<LightingArgs>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glossy = glossy.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Environment"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Lighting"),
            layout: &lighting_layout(device),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: args.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: sh.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&glossy),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let environment = Self {
            sky: *sky,
            args,
            sh,
            glossy,
            sampler,
            bind_group,
        };
        environment.look_from(queue, [0.0, 0.0, 1.0, 0.0]);
        environment
    }

    fn prefilter(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sky: &Sky,
        glossy: &wgpu::Texture,
        sh: &wgpu::Buffer,
    ) {
        let source = format!(
            "{}\n{}",
            sky.radiance_wgsl(),
            include_str!("light/environment.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Prefilter"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Prefilter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Prefilter"),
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
                cache: None,
            })
        };
        let (glossy_pipeline, sh_pipeline) = (pipeline("cs_glossy"), pipeline("cs_sh"));

        // One uniform per mip, and one for the harmonics after them.
        const STRIDE: u64 = 256;
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Prefilter"),
            size: STRIDE * u64::from(GLOSSY_MIPS + 1),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut words = vec![0u32; (STRIDE as usize / 4) * (GLOSSY_MIPS as usize + 1)];
        for mip in 0..=GLOSSY_MIPS {
            let at = mip as usize * STRIDE as usize / 4;
            let (size, samples, roughness) = match mip < GLOSSY_MIPS {
                true => (
                    GLOSSY_SIZE >> mip,
                    GLOSSY_SAMPLES,
                    mip as f32 / (GLOSSY_MIPS - 1) as f32,
                ),
                false => (0, SH_SAMPLES, 0.0),
            };
            words[at..at + 3].copy_from_slice(&[size, samples, roughness.to_bits()]);
        }
        queue.write_buffer(&uniforms, 0, bytemuck::cast_slice(&words));

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Oneiroi Prefilter"),
                timestamp_writes: None,
            });
            for mip in 0..=GLOSSY_MIPS {
                // The harmonics need a texture too: the smallest mip, which
                // they do not write.
                let level = mip.min(GLOSSY_MIPS - 1);
                let view = glossy.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                });
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Prefilter"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &uniforms,
                                offset: u64::from(mip) * STRIDE,
                                size: wgpu::BufferSize::new(16),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: sh.as_entire_binding(),
                        },
                    ],
                });
                pass.set_bind_group(0, &bind_group, &[]);
                if mip < GLOSSY_MIPS {
                    let groups = (GLOSSY_SIZE >> mip).div_ceil(8);
                    pass.set_pipeline(&glossy_pipeline);
                    pass.dispatch_workgroups(groups, groups, 6);
                } else {
                    pass.set_pipeline(&sh_pipeline);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
        }
        queue.submit([encoder.finish()]);
    }

    /// The sky this was made of.
    pub fn sky(&self) -> &Sky {
        &self.sky
    }

    /// Lights what is drawn with it next as seen from `eye`, see
    /// [`eye_of`](oneiroi_core::shader::eye_of).
    pub fn look_from(&self, queue: &wgpu::Queue, eye: [f32; 4]) {
        let sky = &self.sky;
        let exposure = sky.exposure();
        let sun = sky.sun_color * sky.sun_illuminance * exposure;
        let args = LightingArgs {
            eye,
            sun_direction: sky
                .sun_direction
                .normalize_or(Vec3::Y)
                .extend(0.0)
                .to_array(),
            sun: sun.extend(0.0).to_array(),
            environment: exposure,
            mips: GLOSSY_MIPS as f32,
            _padding: [0.0; 2],
        };
        queue.write_buffer(&self.args, 0, bytemuck::bytes_of(&args));
    }

    /// The bind group of group [`LIGHTING_GROUP`](oneiroi_core::shader::LIGHTING_GROUP).
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// The glossy cube map, prefiltered along its mips, and its sampler.
    pub fn glossy(&self) -> (&wgpu::TextureView, &wgpu::Sampler) {
        (&self.glossy, &self.sampler)
    }

    /// The buffer of the 9 spherical harmonics, for tests to read.
    #[doc(hidden)]
    pub fn sh(&self) -> &wgpu::Buffer {
        &self.sh
    }

    /// How many mips the glossy cube map has.
    pub fn mips(&self) -> u32 {
        GLOSSY_MIPS
    }
}
