//! Materials baked into images on the GPU, see
//! [`oneiroi_core::material::bake_plan`]: drawn once into three images, and
//! then drawn with [`baked_material`](oneiroi_core::material::baked_material),
//! which only reads them.
//!
//! The images of all bakes together stay within a budget of GPU memory.
//! Which materials get the room is decided by what baking saves per byte:
//! a material of many nodes in small images first. The others are drawn
//! live, with a shader of their own.

use std::{collections::HashMap, sync::Arc};

use oneiroi_core::{
    material::{BakeImage, BakePlan},
    shader::{IMAGE_SLOTS_BINDING, LIGHTING_GROUP, MATERIAL_BINDING, SAMPLERS_BINDING, bake},
    store::Handle,
};

use crate::{
    background::Background,
    images::{ImageId, Images},
};

/// How much GPU memory bakes take at most unless the host says otherwise:
/// the images of automatic bakes only, not images read from files.
pub const BAKE_BUDGET: u64 = 256 << 20;

/// How many bytes a constant of a material takes, a `vec4<f32>`.
const CONSTANT_BYTES: u64 = 16;

/// The format of each image of a bake, by [`BakeImage`].
pub fn bake_format(image: BakeImage) -> wgpu::TextureFormat {
    match image {
        BakeImage::Color => wgpu::TextureFormat::Rgba8UnormSrgb,
        BakeImage::Surface => wgpu::TextureFormat::Rgba8Unorm,
        BakeImage::Glow => wgpu::TextureFormat::Rgba16Float,
    }
}

/// A material to bake, as the host has it.
pub struct BakeMaterial<'a> {
    /// What the host tells it apart by: the same material of the same
    /// instance has the same key from frame to frame, and keeps its
    /// images.
    pub key: u64,
    /// See [`Generated::wgsl`](oneiroi_core::material::Generated::wgsl).
    pub wgsl: &'a Arc<str>,
    /// See [`Generated::structure`](oneiroi_core::material::Generated::structure).
    pub structure: u64,
    pub plan: BakePlan,
    /// Where its constants are, in the order it reads them.
    pub constants: &'a [(&'a wgpu::Buffer, Handle)],
    /// The images it reads, in the order it reads them.
    pub images: &'a [ImageId],
}

/// What the shader of a bake is made from: materials of the same
/// structure share it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Job {
    structure: u64,
    wgsl: Arc<str>,
    constants: u32,
    textures: u32,
}

struct Pipelines {
    constants: wgpu::BindGroupLayout,
    /// By [`BakeImage`].
    pipelines: [wgpu::RenderPipeline; 3],
}

/// The images of one bake, and the buffer its constants are copied into.
struct Baked {
    plan: BakePlan,
    /// Made the first time it is baked, by [`BakeImage`].
    images: Option<([wgpu::Texture; 3], [ImageId; 3])>,
    constants: Option<wgpu::Buffer>,
    /// Where in `constants` the period of its tile is, by constant.
    period_at: u32,
}

/// Bakes materials, and keeps what they were baked into.
pub struct Baker {
    budget: u64,
    /// What the bakes that have room take.
    used: u64,
    /// By structure: `None` where it could not be made.
    pipelines: HashMap<u64, Option<Arc<Pipelines>>>,
    background: Option<Background<Job, Result<Pipelines, String>>>,
    samplers: wgpu::BindGroupLayout,
    /// By the key of the host, every bake that has room.
    baked: HashMap<u64, Baked>,
    errors: Vec<String>,
}

impl Baker {
    pub fn new(device: &wgpu::Device) -> Self {
        Self::with_budget(device, BAKE_BUDGET)
    }

    /// A baker whose bakes take at most `budget` bytes.
    pub fn with_budget(device: &wgpu::Device, budget: u64) -> Self {
        let entries: Vec<_> = (0..oneiroi_core::material::SAMPLERS)
            .map(|sampler_index| wgpu::BindGroupLayoutEntry {
                binding: SAMPLERS_BINDING + sampler_index,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            })
            .collect();
        let samplers = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Bake Samplers"),
            entries: &entries,
        });
        Self {
            budget,
            used: 0,
            pipelines: HashMap::new(),
            background: None,
            samplers,
            baked: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// The bytes the images of all bakes take.
    /// Where the period of the tile of bake `key` is once it is baked:
    /// the one constant a baked material of
    /// [`BakeDomain::Meters`](oneiroi_core::material::BakeDomain::Meters)
    /// reads, see [`baked_material`](oneiroi_core::material::baked_material).
    pub fn period(&self, key: u64) -> Option<(wgpu::Buffer, Handle)> {
        let baked = self.baked.get(&key)?;
        let buffer = baked.constants.clone()?;
        let handle = Handle {
            page: 0,
            offset: baked.period_at * (CONSTANT_BYTES / 4) as u32,
            len: 1,
        };
        Some((buffer, handle))
    }

    /// The bytes the automatic bakes which have room take.
    pub fn used(&self) -> u64 {
        self.used
    }

    /// Whether the shader of bakes of materials of `structure` could not
    /// be made: they are best drawn live.
    pub fn is_broken(&self, structure: u64) -> bool {
        matches!(self.pipelines.get(&structure), Some(None))
    }

    /// What went wrong making the shaders of bakes since the last call.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    /// Makes room for the bakes `wanted`, by their keys, and lets go of all
    /// others: as many as fit into the budget, those which save the most
    /// per byte first, and every one the graph asks for (see
    /// [`BakePlan::forced`]) outside it. Says which got the room. Bakes
    /// which had it and still fit keep their images.
    pub fn admit(&mut self, images: &mut Images, wanted: &[(u64, BakePlan)]) -> Vec<bool> {
        let mut order: Vec<usize> = (0..wanted.len()).collect();
        // Most nodes per byte first; ties by key, the same every frame.
        order.sort_by(|&a, &b| {
            let worth = |(_, plan): &(u64, BakePlan)| plan.cost as f64 / plan.bytes() as f64;
            worth(&wanted[b])
                .total_cmp(&worth(&wanted[a]))
                .then(wanted[a].0.cmp(&wanted[b].0))
        });
        let mut room = vec![false; wanted.len()];
        let mut used = 0;
        for at in order {
            let plan = &wanted[at].1;
            // One the graph asks for has room whatever the budget, and
            // takes none of it.
            if plan.forced {
                room[at] = true;
                continue;
            }
            let bytes = plan.bytes();
            if used + bytes <= self.budget {
                used += bytes;
                room[at] = true;
            }
        }
        let keep: HashMap<u64, BakePlan> = wanted
            .iter()
            .zip(&room)
            .filter(|(_, room)| **room)
            .map(|(wanted, _)| *wanted)
            .collect();
        self.baked.retain(|key, baked| {
            let kept = keep.get(key) == Some(&baked.plan);
            if !kept && let Some((_, ids)) = &baked.images {
                for id in ids {
                    images.remove(*id);
                }
            }
            kept
        });
        for (key, plan) in keep {
            self.baked.entry(key).or_insert(Baked {
                plan,
                images: None,
                constants: None,
                period_at: 0,
            });
        }
        self.used = used;
        room
    }

    /// Bakes `materials`, each of which [`Baker::admit`] gave room, and
    /// says what each is baked into by [`BakeImage`]: `None` while its
    /// shader is being made, if it could not be, or if it has no room.
    /// All of them are drawn in one submission, before anything drawn
    /// after this call.
    pub fn bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &mut Images,
        materials: &[BakeMaterial<'_>],
    ) -> Vec<Option<[ImageId; 3]>> {
        self.receive();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Oneiroi Bake"),
        });
        let mips: [wgpu::RenderPipeline; 3] =
            BakeImage::ALL.map(|image| images.mip_pipeline(device, bake_format(image)));
        let mut done = Vec::with_capacity(materials.len());
        let mut recorded = false;
        for material in materials {
            let Some(pipelines) = self.pipelines_of(device, material) else {
                done.push(None);
                continue;
            };
            if !self.baked.contains_key(&material.key) {
                done.push(None);
                continue;
            }
            let baked = self
                .baked
                .get_mut(&material.key)
                .expect("admitted bakes have images");
            if baked.images.is_none() {
                let textures = BakeImage::ALL.map(|image| {
                    let size = baked.plan.sizes[image as usize].max(1);
                    device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("Oneiroi Bake"),
                        size: wgpu::Extent3d {
                            width: size,
                            height: size,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 32 - size.leading_zeros(),
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: bake_format(image),
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    })
                });
                let ids = textures
                    .each_ref()
                    .map(|texture| images.add_view(texture.create_view(&Default::default())));
                baked.images = Some((textures, ids));
            }
            let (textures, ids) = baked.images.clone().expect("made above");
            // Its constants, and behind them the period of its tile.
            let needed = (material.constants.len() as u64 + 1) * CONSTANT_BYTES;
            let constants = match &baked.constants {
                Some(buffer) if buffer.size() >= needed => buffer.clone(),
                _ => {
                    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Oneiroi Bake Constants"),
                        size: needed.next_power_of_two(),
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_DST
                            | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    });
                    baked.constants = Some(buffer.clone());
                    buffer
                }
            };
            for (at, (page, handle)) in material.constants.iter().enumerate() {
                let size = u64::from(handle.len.min(4)) * 4;
                if size > 0 {
                    encoder.copy_buffer_to_buffer(
                        page,
                        u64::from(handle.offset) * 4,
                        &constants,
                        at as u64 * CONSTANT_BYTES,
                        size,
                    );
                }
            }
            baked.period_at = material.constants.len() as u32;
            queue.write_buffer(
                &constants,
                u64::from(baked.period_at) * CONSTANT_BYTES,
                bytemuck::cast_slice(&[baked.plan.period, 0.0, 0.0, 0.0]),
            );
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: MATERIAL_BINDING,
                resource: constants.as_entire_binding(),
            }];
            entries.extend(material.images.iter().enumerate().map(|(at, id)| {
                wgpu::BindGroupEntry {
                    binding: IMAGE_SLOTS_BINDING + at as u32,
                    resource: wgpu::BindingResource::TextureView(images.view(*id)),
                }
            }));
            let read = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Bake"),
                layout: &pipelines.constants,
                entries: &entries,
            });
            let sampler_entries: Vec<_> = images
                .samplers()
                .iter()
                .enumerate()
                .map(|(sampler_index, sampler)| wgpu::BindGroupEntry {
                    binding: SAMPLERS_BINDING + sampler_index as u32,
                    resource: wgpu::BindingResource::Sampler(sampler),
                })
                .collect();
            let samplers = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Bake Samplers"),
                layout: &self.samplers,
                entries: &sampler_entries,
            });
            for (at, image) in BakeImage::ALL.into_iter().enumerate() {
                let texture = &textures[at];
                let target = texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: 0,
                    mip_level_count: Some(1),
                    ..Default::default()
                });
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Oneiroi Bake"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target,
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
                    pass.set_pipeline(&pipelines.pipelines[at]);
                    pass.set_bind_group(0, &read, &[]);
                    pass.set_bind_group(LIGHTING_GROUP, &samplers, &[]);
                    pass.draw(0..3, 0..1);
                }
                images.record_mips(
                    device,
                    &mut encoder,
                    texture,
                    bake_format(image),
                    texture.mip_level_count(),
                    &mips[at],
                );
            }
            recorded = true;
            done.push(Some(ids));
        }
        if recorded {
            queue.submit([encoder.finish()]);
        }
        done
    }

    /// Waits for the shaders of bakes being made, for tests and tools
    /// which want the bake at once.
    pub fn wait_for_pipelines(&mut self) {
        let Some(mut background) = self.background.take() else {
            return;
        };
        let (pipelines, errors) = (&mut self.pipelines, &mut self.errors);
        background.wait(|job, built| {
            pipelines.insert(
                job.structure,
                built.map(Arc::new).map_err(|error| errors.push(error)).ok(),
            );
        });
    }

    /// Takes the shaders of bakes which are made.
    fn receive(&mut self) {
        let Some(background) = &mut self.background else {
            return;
        };
        let (pipelines, errors) = (&mut self.pipelines, &mut self.errors);
        background.receive(|job, built| {
            pipelines.insert(
                job.structure,
                built.map(Arc::new).map_err(|error| errors.push(error)).ok(),
            );
        });
    }

    /// The shader `material` is baked with, or `None` while it is made on
    /// the thread of bakes, which this starts it on, or if it could not be.
    fn pipelines_of(
        &mut self,
        device: &wgpu::Device,
        material: &BakeMaterial<'_>,
    ) -> Option<Arc<Pipelines>> {
        if let Some(pipelines) = self.pipelines.get(&material.structure) {
            return pipelines.clone();
        }
        let job = Job {
            structure: material.structure,
            wgsl: material.wgsl.clone(),
            constants: material.constants.len() as u32,
            textures: material.images.len() as u32,
        };
        if let Some(background) = &mut self.background {
            if background.is_pending(&job) {
                background.hurry(&job);
                return None;
            }
            match background.push(job) {
                Ok(()) => return None,
                Err(job) => self.spawn(device, job),
            }
        } else {
            self.spawn(device, job);
        }
        None
    }

    /// Makes `job` on a new thread of bakes, once the last one is done.
    fn spawn(&mut self, device: &wgpu::Device, job: Job) {
        self.receive();
        let (device, samplers) = (device.clone(), self.samplers.clone());
        self.background = Some(Background::spawn(
            "oneiroi bakes",
            vec![job],
            move |job| build(&device, &samplers, job),
            || {},
        ));
    }
}

/// The pipelines of `job`, or what the device said when it refused them.
fn build(
    device: &wgpu::Device,
    samplers: &wgpu::BindGroupLayout,
    job: &Job,
) -> Result<Pipelines, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let source = bake(&job.wgsl, job.constants, job.textures);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Oneiroi Bake"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let fragment = wgpu::ShaderStages::FRAGMENT;
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: MATERIAL_BINDING,
        visibility: fragment,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];
    entries.extend((0..job.textures).map(|at| wgpu::BindGroupLayoutEntry {
        binding: IMAGE_SLOTS_BINDING + at,
        visibility: fragment,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }));
    let constants = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Oneiroi Bake"),
        entries: &entries,
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Oneiroi Bake"),
        bind_group_layouts: &[Some(&constants), Some(samplers)],
        immediate_size: 0,
    });
    let pipelines = BakeImage::ALL.map(|image| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Oneiroi Bake"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_bake"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(image.entry_point()),
                targets: &[Some(wgpu::ColorTargetState {
                    format: bake_format(image),
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        })
    });
    let errors = [
        pollster::block_on(validation.pop()),
        pollster::block_on(internal.pop()),
    ];
    match errors.into_iter().flatten().next() {
        Some(error) => Err(error.to_string()),
        None => Ok(Pipelines {
            constants,
            pipelines,
        }),
    }
}
