//! How lit materials are lit: one sun and the light from all around, an
//! environment prefiltered on the GPU once, when it is made. See
//! `lighting.wgsl` for how a material reads it.

mod hdr;
mod tonemap;

use std::{
    fmt::Write,
    sync::{Arc, Mutex, MutexGuard},
};

use glam::{Mat4, Vec3};

use oneiroi_wgpu::HostLight;

use crate::shadows::ShadowContent;

pub use hdr::{Equirect, HdrError, read_hdr, to_rgbe};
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

    /// `fn radiance(dir: vec3<f32>, lod: f32) -> vec3<f32>` of this sky,
    /// which the prefiltering reads. It has no texels to blur.
    fn radiance_wgsl(&self) -> String {
        let v = |v: Vec3| format!("vec3<f32>({:?}, {:?}, {:?})", v.x, v.y, v.z);
        let sun = self.sun_direction.normalize_or(Vec3::Y);
        let mut wgsl = String::new();
        let _ = writeln!(
            wgsl,
            "fn radiance(dir: vec3<f32>, lod: f32) -> vec3<f32> {{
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
/// The most light a texel of an image of the light around can hold.
const BRIGHTEST: f32 = 65504.0;
/// From the size down to 1 texel, each mip for a rougher surface.
const GLOSSY_MIPS: u32 = GLOSSY_SIZE.ilog2() + 1;
/// GGX samples per texel of a mip.
const GLOSSY_SAMPLES: u32 = 256;
/// Directions the spherical harmonics are projected over.
const SH_SAMPLES: u32 = 64 * 256;

/// An environment prefiltered for lighting, and the uniform which goes
/// with it: what [`our_light`] binds. Cheap to clone.
#[derive(Clone)]
pub struct Environment {
    /// The sun, and the exposure; for an image, a sun of no light where
    /// its brightest texel is.
    sky: Sky,
    /// How much brighter the light from around is drawn than it is stored,
    /// before the exposure.
    intensity: f32,
    args: wgpu::Buffer,
    /// What `args` was last written with, shared by clones like the
    /// buffer: every view of a frame looks from the same eye, so most
    /// writes would write the same again.
    written: Arc<Mutex<Option<LightingArgs>>>,
    sh: wgpu::Buffer,
    glossy: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// The shadow map of the sun, which [`Renderer`](crate::Renderer)
    /// draws into.
    shadow: wgpu::TextureView,
    /// What `shadow` was drawn from, `None` if it has to be drawn again.
    /// Shared by clones like the map.
    shadow_content: Arc<Mutex<Option<ShadowContent>>>,
    shadow_sampler: wgpu::Sampler,
    /// The same for clones, which share everything above, and different
    /// for every other environment.
    id: u64,
}

/// How a lit material is lit: see `lighting.wgsl`. Light comes in already
/// exposed.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct LightingArgs {
    /// Where the camera is, `w = 1`, or the way back towards it, `w = 0`:
    /// see [`eye_of`](oneiroi_wgpu::shader::eye_of). Never zero.
    eye: [f32; 4],
    /// Towards the sun.
    sun_direction: [f32; 4],
    /// The illuminance of the sun times its colour, exposed.
    sun: [f32; 4],
    /// How much brighter the environment is drawn than it is stored,
    /// exposed.
    environment: f32,
    /// How many mips the glossy cube map has.
    mips: f32,
    /// `1` where the sun casts shadows into the shadow map, `0` where not.
    shadowed: f32,
    /// The size of a texel of the shadow map, in world units.
    shadow_texel: f32,
    /// From the world to the clip space of the shadow map, column-major,
    /// with reversed depth.
    shadow: [[f32; 4]; 4],
}

/// Our light: one sun and an [`Environment`], for a [`DrawStage`] to light
/// materials with. A light made again needs shaders of its own, so stages which
/// [share](oneiroi_wgpu::SharedPipelines) them have to share the light too.
///
/// [`DrawStage`]: oneiroi_wgpu::DrawStage
pub fn our_light(device: &wgpu::Device) -> HostLight {
    HostLight::new(LIGHTING.into(), vec![lighting_layout(device)])
}

const LIGHTING: &str = include_str!("light/lighting.wgsl");

/// The layout of the group [`our_light`] binds, an [`Environment`]: the first of
/// [`HOST_LIGHT_GROUPS`](oneiroi_wgpu::shader::HOST_LIGHT_GROUPS). The same for
/// every device of the same features.
fn lighting_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let fragment = wgpu::ShaderStages::FRAGMENT;
    let entries = [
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
        wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: fragment,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: fragment,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            count: None,
        },
    ];
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Oneiroi Lighting"),
        entries: &entries,
    })
}

/// Where the id of the next environment comes from.
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The texels along a side of the shadow map of the sun.
pub const SHADOW_SIZE: u32 = 2048;

/// Where the sun casts shadows from, see [`Environment::look_from`]: what
/// its shadow map sees, and how large one of its texels is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunShadow {
    /// From the world to the clip space of the shadow map, reversed depth.
    pub view_projection: Mat4,
    /// The size of a texel of the shadow map, in world units.
    pub texel: f32,
}

impl SunShadow {
    /// A shadow map of the sun of `sky` which covers the sphere of
    /// `center` and `radius`, all of what is drawn.
    pub fn around(sky: &Sky, center: Vec3, radius: f32) -> Self {
        let radius = radius.max(1e-3);
        let toward = sky.sun_direction.normalize_or(Vec3::Y);
        // Any up which is not along the sun.
        let up = match toward.y.abs() > 0.99 {
            true => Vec3::Z,
            false => Vec3::Y,
        };
        let view = Mat4::look_at_rh(center + toward * radius * 2.0, center, up);
        // Reversed depth: the far end maps to 0, the near one to 1.
        let projection =
            Mat4::orthographic_rh(-radius, radius, -radius, radius, radius * 3.0, radius);
        Self {
            view_projection: projection * view,
            texel: 2.0 * radius / SHADOW_SIZE as f32,
        }
    }
}

impl Environment {
    /// Prefilters `sky` on the GPU. Submitted at once, so what is submitted later
    /// can draw with it.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sky: &Sky) -> Self {
        Self::prefiltered(device, queue, *sky, 1.0, Source::Sky(sky.radiance_wgsl()))
    }

    /// Prefilters an image of the light from all around, `intensity` times
    /// as bright as it is stored, on the GPU: see [`Environment::new`]. The
    /// texels of `image` wrap around the sphere from its top row, straight
    /// up, to its bottom row, straight down, and from its left edge around
    /// the way −z, +x, +z, −x: the middle column is −z.
    ///
    /// An image has its sun in it already, so there is no sun besides: the
    /// direction of its brightest texel is kept as where the sun is, for
    /// what needs one, like shadows.
    pub fn from_equirect(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &Equirect,
        intensity: f32,
    ) -> Self {
        let brightest = image
            .texels
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| luminance(**a).total_cmp(&luminance(**b)))
            .map_or(0, |(index, _)| index);
        let (x, y) = (
            brightest as u32 % image.width,
            brightest as u32 / image.width,
        );
        let sky = Sky {
            sun_direction: equirect_direction(
                (x as f32 + 0.5) / image.width as f32,
                (y as f32 + 0.5) / image.height as f32,
            ),
            sun_illuminance: 0.0,
            ..Sky::default()
        };
        let texture = upload_equirect(device, queue, image);
        Self::prefiltered(device, queue, sky, intensity, Source::Equirect(texture))
    }

    fn prefiltered(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sky: Sky,
        intensity: f32,
        source: Source,
    ) -> Self {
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
        Self::prefilter(device, queue, &source, &glossy, &sh);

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
        let shadow = crate::mesh::depth_texture_for(
            device,
            (SHADOW_SIZE, SHADOW_SIZE),
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::GreaterEqual),
            ..Default::default()
        });
        let environment = Self {
            sky,
            intensity,
            args,
            written: Arc::new(Mutex::new(None)),
            sh,
            glossy,
            sampler,
            shadow,
            shadow_content: Arc::new(Mutex::new(None)),
            shadow_sampler,
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        };
        environment.look_from(queue, [0.0, 0.0, 1.0, 0.0], None);
        environment
    }

    fn prefilter(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &Source,
        glossy: &wgpu::Texture,
        sh: &wgpu::Buffer,
    ) {
        // A source without texels still binds some, which it never reads.
        let (radiance, texture) = match source {
            Source::Sky(radiance) => (radiance.as_str(), placeholder(device)),
            Source::Equirect(texture) => (EQUIRECT_RADIANCE, texture.clone()),
        };
        let texel_solid_angle = match source {
            Source::Sky(_) => 0.0,
            Source::Equirect(texture) => {
                4.0 * std::f32::consts::PI / (texture.width() * texture.height()) as f32
            }
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Prefilter"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{radiance}\n{}", include_str!("light/environment.wgsl")).into(),
            ),
        });
        let source_view = texture.create_view(&Default::default());
        let source_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Environment Source"),
            address_mode_u: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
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
            words[at..at + 4].copy_from_slice(&[
                size,
                samples,
                roughness.to_bits(),
                texel_solid_angle.to_bits(),
            ]);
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
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&source_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::Sampler(&source_sampler),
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

    /// The sky this was made of: for an image, its exposure and where its
    /// sun is.
    pub fn sky(&self) -> &Sky {
        &self.sky
    }

    /// How much brighter the light from around is drawn than it is stored,
    /// exposed.
    pub fn exposed(&self) -> f32 {
        self.intensity * self.sky.exposure()
    }

    /// How much brighter the light from around is drawn than it is stored.
    pub fn intensity(&self) -> f32 {
        self.intensity
    }

    /// Draws the light from around `intensity` times as bright as it is
    /// stored from now on, see [`Environment::from_equirect`]. Nothing is
    /// prefiltered again for it.
    pub fn set_intensity(&mut self, intensity: f32) {
        self.intensity = intensity;
    }

    /// Lights what is drawn with it next as seen from `eye`, see
    /// [`eye_of`](oneiroi_wgpu::shader::eye_of), in the shadows the sun
    /// casts into [`Environment::shadow_map`] from `shadow`, if any.
    pub fn look_from(&self, queue: &wgpu::Queue, eye: [f32; 4], shadow: Option<SunShadow>) {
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
            environment: self.exposed(),
            mips: GLOSSY_MIPS as f32,
            shadowed: f32::from(u8::from(shadow.is_some())),
            shadow_texel: shadow.map_or(0.0, |shadow| shadow.texel),
            shadow: shadow
                .map_or(Mat4::IDENTITY, |shadow| shadow.view_projection)
                .to_cols_array_2d(),
        };
        let mut written = self.written.lock().expect("never poisoned");
        if *written != Some(args) {
            queue.write_buffer(&self.args, 0, bytemuck::bytes_of(&args));
            *written = Some(args);
        }
    }

    /// The shadow map of the sun, [`SHADOW_SIZE`] square, reversed depth.
    pub fn shadow_map(&self) -> &wgpu::TextureView {
        &self.shadow
    }

    /// What [`Environment::shadow_map`] was drawn from.
    pub(crate) fn shadow_content(&self) -> MutexGuard<'_, Option<ShadowContent>> {
        self.shadow_content.lock().expect("never poisoned")
    }

    /// What [`our_light`] is lit by, to be bound to the first of
    /// [`HOST_LIGHT_GROUPS`](oneiroi_wgpu::shader::HOST_LIGHT_GROUPS).
    pub fn bind_group(&self, device: &wgpu::Device) -> wgpu::BindGroup {
        let entries = self.entries();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Lighting"),
            layout: &lighting_layout(device),
            entries: &entries,
        })
    }

    fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 6] {
        [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: self.args.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: self.sh.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&self.glossy),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&self.shadow),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
            },
        ]
    }

    /// The same for clones and different for every other environment.
    pub(crate) fn id(&self) -> u64 {
        self.id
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

/// What an environment is prefiltered from.
enum Source {
    /// `fn radiance` of a [`Sky`].
    Sky(String),
    /// An image of [`Environment::from_equirect`], with all of its mips.
    Equirect(wgpu::Texture),
}

/// `fn radiance` of an image wrapped around the sphere, see
/// [`Environment::from_equirect`].
const EQUIRECT_RADIANCE: &str = "
fn radiance(dir: vec3<f32>, lod: f32) -> vec3<f32> {
    let uv = vec2<f32>(
        0.5 + atan2(dir.x, -dir.z) / (2.0 * 3.14159265),
        acos(clamp(dir.y, -1.0, 1.0)) / 3.14159265,
    );
    return textureSampleLevel(source, source_sampler, uv, lod).rgb;
}
";

/// The direction `(u, v)` of an image of [`Environment::from_equirect`]
/// looks along, the inverse of `EQUIRECT_RADIANCE`.
fn equirect_direction(u: f32, v: f32) -> Vec3 {
    let (phi, theta) = ((u - 0.5) * std::f32::consts::TAU, v * std::f32::consts::PI);
    Vec3::new(
        theta.sin() * phi.sin(),
        theta.cos(),
        -theta.sin() * phi.cos(),
    )
}

fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// A texture to bind where nothing reads one.
fn placeholder(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Oneiroi Placeholder"),
        size: wgpu::Extent3d::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// Uploads `image` with all of its mips, each made on the GPU from the one
/// before by averaging 2×2 texels.
fn upload_equirect(device: &wgpu::Device, queue: &wgpu::Queue, image: &Equirect) -> wgpu::Texture {
    let mips = image.width.max(image.height).ilog2() + 1;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Oneiroi Environment Image"),
        size: wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let texels: Vec<[u16; 4]> = image
        .texels
        .iter()
        .map(|&[r, g, b]| {
            // A sun can be brighter than half floats go: infinite light
            // would spread over everything it is blurred into.
            [r, g, b, 1.0].map(|channel| half::f16::from_f32(channel.min(BRIGHTEST)).to_bits())
        })
        .collect();
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(image.width * 8),
            rows_per_image: None,
        },
        texture.size(),
    );

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Oneiroi Downsample"),
        source: wgpu::ShaderSource::Wgsl(DOWNSAMPLE.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("Oneiroi Downsample"),
        layout: None,
        module: &module,
        entry_point: Some("cs_downsample"),
        compilation_options: Default::default(),
        cache: None,
    });
    let layout = pipeline.get_bind_group_layout(0);
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for mip in 1..mips {
            let view = |level, usage| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    usage: Some(usage),
                    ..Default::default()
                })
            };
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Downsample"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view(
                            mip - 1,
                            wgpu::TextureUsages::TEXTURE_BINDING,
                        )),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view(
                            mip,
                            wgpu::TextureUsages::STORAGE_BINDING,
                        )),
                    },
                ],
            });
            pass.set_bind_group(0, &bind_group, &[]);
            let (width, height) = ((image.width >> mip).max(1), (image.height >> mip).max(1));
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
    }
    queue.submit([encoder.finish()]);
    texture
}

/// One mip of an image from the one before it: each texel the average of
/// the 2×2 it covers. At the edge of an odd size the last texel counts
/// twice.
const DOWNSAMPLE: &str = "
@group(0) @binding(0) var larger: texture_2d<f32>;
@group(0) @binding(1) var smaller: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(smaller);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let last = textureDimensions(larger) - 1u;
    var sum = vec4<f32>(0.0);
    for (var dy = 0u; dy < 2u; dy++) {
        for (var dx = 0u; dx < 2u; dx++) {
            sum += textureLoad(larger, min(id.xy * 2u + vec2<u32>(dx, dy), last), 0);
        }
    }
    textureStore(smaller, id.xy, sum / 4.0);
}
";

#[cfg(test)]
mod tests {
    use wgpu::naga;

    use super::*;

    /// A field added on one side only, or in another order, would shift all
    /// that is behind it without any error: the bytes are only copied.
    #[test]
    fn arguments_are_laid_out_as_the_shader_reads_them() {
        let module = naga::front::wgsl::parse_str(LIGHTING).unwrap();
        let mut types = module.types.iter().map(|(_, ty)| ty);
        let ty = types.find(|ty| ty.name.as_deref() == Some("LightingArgs"));
        let naga::TypeInner::Struct { members, span } = &ty.unwrap().inner else {
            panic!("it is a struct");
        };
        let members: Vec<_> = members
            .iter()
            .map(|member| (member.name.as_deref().unwrap(), member.offset as usize))
            .collect();
        macro_rules! fields {
            ($($field:ident),+) => {{
                // Does not compile where a field is missing.
                let LightingArgs { $($field: _),+ } = bytemuck::Zeroable::zeroed();
                [$((stringify!($field), std::mem::offset_of!(LightingArgs, $field))),+]
            }};
        }
        assert_eq!(
            members,
            fields!(
                eye,
                sun_direction,
                sun,
                environment,
                mips,
                shadowed,
                shadow_texel,
                shadow
            )
        );
        assert_eq!(size_of::<LightingArgs>(), *span as usize);
    }
}
