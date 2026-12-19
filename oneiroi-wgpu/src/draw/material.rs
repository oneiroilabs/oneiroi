//! Drawing with a material: its pipelines, compiled on another thread
//! while the type is drawn without it, and its constants, copied from the
//! pages they are in.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::{
    material::{AlphaMode, Faces, MaterialSettings},
    node::{Drawable, Topology},
    shader::{IMAGE_SLOTS_BINDING, Images as Access, MATERIAL_BINDING},
    store::Handle,
};

use super::{
    DrawStage,
    pipelines::{Kind, MaterialJob, MaterialKey, OPAQUE_DEPTH, Pass, Source},
};
use crate::{
    background::Background,
    images::{ImageId, Images, image_access},
    light::{Environment, Sky, SunShadow, lighting_layout},
};

/// The material a view draws its value with, see
/// [`DrawStage::use_material`].
#[derive(Clone, Copy)]
pub struct ViewMaterial<'a> {
    /// What the material computes, `fn material`, see
    /// [`oneiroi_core::material::generate`].
    pub wgsl: &'a Arc<str>,
    /// Which materials share a shader: the same structure is the same
    /// shader, whatever the constants.
    pub structure: u64,
    pub settings: MaterialSettings,
    /// Where every constant the material reads is, in the order it reads
    /// them: the buffer of its page and where in that page it is. Each is
    /// at most four words.
    pub constants: &'a [(&'a wgpu::Buffer, Handle)],
    /// Different whenever a constant may hold something else in the same
    /// place, like a hash of the content keys of the constants: the
    /// constants are copied into the view only when this, where they are
    /// or what they are copied into changes, not every frame.
    pub print: u64,
    /// The images it reads, in the order of its
    /// [textures](oneiroi_core::material::Generated::textures), of
    /// [`DrawStage::images`]. [`ImageId::CHECKER`] stands in for one which
    /// is not loaded yet.
    pub images: &'a [ImageId],
}

pub(super) struct UsedMaterial {
    pub(super) wgsl: Arc<str>,
    pub(super) structure: u64,
    pub(super) settings: MaterialSettings,
    pub(super) constants: Vec<(wgpu::Buffer, Handle)>,
    pub(super) print: u64,
    pub(super) images: Vec<ImageId>,
}

/// What a pipeline of a material is made from, see [`UsedMaterial`].
pub(super) struct MaterialShape {
    wgsl: Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    constants: u32,
    textures: u32,
}

/// What the constants of a view were last copied from and into, see
/// [`ViewMaterial::print`]: its print, where they were, the buffer they
/// went to, and the images and the version of all images behind them.
#[derive(PartialEq)]
pub(super) struct Copied {
    print: u64,
    from: Vec<(wgpu::Buffer, Handle)>,
    to: wgpu::Buffer,
    images: Vec<ImageId>,
    version: u64,
}

impl UsedMaterial {
    pub(super) fn shape(&self) -> MaterialShape {
        MaterialShape {
            wgsl: self.wgsl.clone(),
            structure: self.structure,
            settings: self.settings,
            constants: self.constants.len() as u32,
            textures: self.images.len() as u32,
        }
    }

    /// Fills `self` with `material`, keeping its vectors.
    pub(super) fn set(&mut self, material: &ViewMaterial<'_>) {
        if self.structure != material.structure {
            self.wgsl = material.wgsl.clone();
            self.structure = material.structure;
        }
        self.settings = material.settings;
        self.print = material.print;
        self.constants.clear();
        self.constants.extend(
            material
                .constants
                .iter()
                .map(|(buffer, handle)| ((*buffer).clone(), *handle)),
        );
        self.images.clear();
        self.images.extend_from_slice(material.images);
    }

    pub(super) fn new(material: &ViewMaterial<'_>) -> Self {
        let mut used = Self {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants: Vec::new(),
            print: material.print,
            images: Vec::new(),
        };
        used.set(material);
        used
    }

    /// Whether the camera may skip what faces away from it.
    pub(super) fn one_sided(used: Option<&Self>) -> bool {
        match used.map(|used| used.settings.faces) {
            None | Some(Faces::Front) => true,
            Some(Faces::Both) => false,
        }
    }
}

/// A copy of a constant from its page into the constants of a view, right
/// before the draw: GPU to GPU, so a constant computed on the GPU never
/// comes back to the CPU.
pub(super) struct ConstantCopy {
    pub(super) from: wgpu::Buffer,
    pub(super) from_offset: u64,
    pub(super) to: wgpu::Buffer,
    pub(super) to_offset: u64,
    pub(super) size: u64,
}

/// What a view draws its material with this frame: the key of the
/// pipeline, the bind group, and the copies of the constants.
pub(super) struct MaterialDraw {
    pub(super) key: MaterialKey,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) copies: Vec<ConstantCopy>,
    /// Whether `copies` were recorded. A view prepared again before it
    /// was drawn copies anew: the copies it would skip were never made.
    pub(super) recorded: AtomicBool,
}

impl MaterialDraw {
    /// Whether it had copies to make which were not recorded.
    pub(super) fn copies_pending(&self) -> bool {
        !self.copies.is_empty() && !self.recorded.load(Ordering::Relaxed)
    }
}

/// Bytes of one constant in the buffer of a view, a `vec4<f32>`.
pub(super) const CONSTANT_BYTES: u64 = 16;

impl DrawStage {
    /// Draws the value of view `index` with `material` from the next time
    /// it is prepared on, or without one with `None`. Only a surface has a
    /// material: anything else is drawn as it is.
    ///
    /// The first time a type is drawn with the structure of a material, its
    /// shader is compiled on another thread, and until it is ready the
    /// value is drawn without the material. A material whose shader is
    /// broken is drawn without it as well, and its error is among
    /// [`DrawStage::errors`].
    pub fn use_material(&mut self, index: usize, material: Option<ViewMaterial<'_>>) {
        if self.used.len() <= index {
            self.used.resize_with(index + 1, || None);
        }
        // One material for all of the value: no runs.
        if let Some(runs) = self.runs.get_mut(index) {
            runs.clear();
        }
        let Some(material) = material else {
            self.used[index] = None;
            return;
        };
        // The vectors of the last frame are used again: most frames draw
        // the same material.
        match &mut self.used[index] {
            Some(used) => used.set(&material),
            None => self.used[index] = Some(UsedMaterial::new(&material)),
        }
    }

    /// The images materials read, made with the [checker](ImageId::CHECKER)
    /// the first time they are asked for: add one, and hand its id to
    /// [`ViewMaterial::images`].
    pub fn images(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> &mut Images {
        self.images
            .get_or_insert_with(|| Images::new(device, queue))
    }

    /// Keeps `images` from now on, in place of the ones it had: like ones
    /// got at another way than the device does best, to test that way.
    /// Materials asked for before keep the way of their time.
    pub fn use_images(&mut self, images: Images) {
        self.images = Some(images);
        self.lighting_bound = None;
    }

    /// How shaders get at images: the way of [`DrawStage::images`] once
    /// there are some, the best of `device` until then.
    pub(super) fn image_access(&self, device: &wgpu::Device) -> Access {
        self.images
            .as_ref()
            .map_or_else(|| image_access(device), Images::access)
    }

    /// Lights materials with `environment` from now on. Until this is
    /// called, they are lit by the default [`Sky`].
    pub fn use_environment(&mut self, environment: Environment) {
        self.environment = Some(environment);
    }

    /// Lets the sun cast shadows with `shadow`, or none with `None`: the
    /// views marked with [`DrawStage::shadow_view`] are drawn into its
    /// shadow map by [`DrawStage::render_all`], before the others.
    pub fn cast_shadows(&mut self, shadow: Option<SunShadow>) {
        self.shadow = shadow;
    }

    /// Marks view `index` as one of the sun's shadow map, or not: it is
    /// then prepared with the [`SunShadow::view_projection`] of
    /// [`DrawStage::cast_shadows`] and its size,
    /// [`SHADOW_SIZE`](crate::light::SHADOW_SIZE), and only its depth is
    /// drawn, into the shadow map. A material which is a mask casts the
    /// shadow of its holes.
    pub fn shadow_view(&mut self, index: usize, shadow: bool) {
        if self.shadow_views.len() <= index {
            self.shadow_views.resize(index + 1, false);
        }
        self.shadow_views[index] = shadow;
    }

    /// How many pipelines of materials there are, in colour and in depth,
    /// broken ones too: for benchmarks.
    pub fn material_pipelines(&self) -> usize {
        self.materials.len()
    }

    pub(super) fn is_shadow_view(&self, index: usize) -> bool {
        self.shadow_views.get(index).copied().unwrap_or(false)
    }

    /// What lit materials are lit with and the sun's shadow map is in,
    /// made with the default [`Sky`] the first time it is needed.
    pub(super) fn lighting(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> &Environment {
        self.environment
            .get_or_insert_with(|| Environment::new(device, queue, &Sky::default()))
    }

    /// [`DrawStage::lighting`], looking from `eye`.
    pub(super) fn environment(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        eye: [f32; 4],
    ) -> &Environment {
        let shadow = self.shadow;
        self.lighting(device, queue).look_from(queue, eye, shadow);
        self.bind_lighting(device, queue)
    }

    /// The bind group of the lighting group, made anew if the environment
    /// or an image changed: what [`DrawStage::lighting_bind_group`] gives.
    pub(super) fn bind_lighting(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> &Environment {
        self.lighting(device, queue);
        self.images(device, queue);
        let (Some(environment), Some(images)) = (&self.environment, &self.images) else {
            unreachable!("both were made above");
        };
        let key = (environment.id(), images.version());
        if self
            .lighting_bound
            .as_ref()
            .is_none_or(|(bound, _)| *bound != key)
        {
            let layout = lighting_layout(device, images.access());
            let [color, depth] = [false, true]
                .map(|depth| images.bind_group(device, &layout, &environment.entries(depth)));
            self.bind_groups += 2;
            self.lighting_bound = Some((key, [color, depth]));
        }
        environment
    }

    /// The bind group of the lighting group, as the last view prepared
    /// with a material made it: for drawing into the shadow map (`depth`),
    /// which it can not read meanwhile, or for drawing what the camera sees.
    pub(super) fn lighting_bind_group(&self, depth: bool) -> Option<&wgpu::BindGroup> {
        self.lighting_bound
            .as_ref()
            .map(|(_, bind_groups)| &bind_groups[usize::from(depth)])
    }

    pub(super) fn used(&self, index: usize) -> Option<&UsedMaterial> {
        self.used.get(index)?.as_ref()
    }

    /// The pipeline of the material of view `index` for `drawable` drawn
    /// with `kind` in `pass`, if it is ready. If it is not, it is compiled
    /// on another thread. The depth of what has no material, or one which
    /// is no mask, is drawn without one.
    pub(super) fn material_pipeline(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        drawable: &Drawable,
        kind: Kind,
        pass: Pass,
    ) -> Option<MaterialKey> {
        let shape = self.used(index).map(UsedMaterial::shape);
        self.material_key(device, drawable, kind, pass, shape)
    }

    /// [`DrawStage::material_pipeline`] of a material of `shape`, or of
    /// none.
    pub(super) fn material_key(
        &mut self,
        device: &wgpu::Device,
        drawable: &Drawable,
        kind: Kind,
        pass: Pass,
        shape: Option<MaterialShape>,
    ) -> Option<MaterialKey> {
        if drawable.topology != Topology::Surface {
            return None;
        }
        let structure = match (pass, &shape) {
            (Pass::Color, None) => return None,
            (Pass::Color, Some(shape)) => shape.structure,
            (Pass::Depth, Some(shape)) => match shape.settings.alpha_mode {
                AlphaMode::Mask => shape.structure,
                AlphaMode::Opaque => OPAQUE_DEPTH,
            },
            (Pass::Depth, None) => OPAQUE_DEPTH,
        };
        let access = self.image_access(device);
        let key = (drawable.ty.name, kind, structure, pass, access);
        if let Some(pipeline) = self.materials.get(&key) {
            return pipeline.as_ref().map(|_| key);
        }
        let job = MaterialJob {
            key,
            drawable: *drawable,
            wgsl: shape
                .as_ref()
                .map_or_else(|| Arc::from(""), |shape| shape.wgsl.clone()),
            settings: shape
                .as_ref()
                .map(|shape| shape.settings)
                .unwrap_or_default(),
            constants: shape.as_ref().map_or(0, |shape| shape.constants),
            textures: shape.as_ref().map_or(0, |shape| shape.textures),
            images: access,
        };
        self.queue_materials(device, vec![job]);
        None
    }

    /// Compiles the pipelines of `materials` for every surface among
    /// `drawables` on another thread, in colour and depth: the ones many
    /// surfaces are drawn with, like the default and the standard
    /// materials, so that none of them waits for its shader. Each is
    /// `(wgsl, structure, settings, textures)`, see [`ViewMaterial`], of a
    /// material which reads no constants and `textures` images, like a
    /// baked one.
    pub fn compile_materials_in_background<'a>(
        &mut self,
        device: &wgpu::Device,
        drawables: impl IntoIterator<Item = &'a Drawable>,
        materials: &[(Arc<str>, u64, MaterialSettings, u32)],
    ) {
        let lod = Kind::Lod(match self.mesh_shaders {
            true => oneiroi_core::shader::LodMethod::MeshShader,
            false => oneiroi_core::shader::LodMethod::VertexPulling,
        });
        let access = self.image_access(device);
        let mut jobs = Vec::new();
        for drawable in drawables {
            if drawable.topology != Topology::Surface || drawable.scatter.is_some() {
                continue;
            }
            for kind in [lod, Kind::Fixed] {
                for (wgsl, structure, settings, textures) in materials {
                    let depth = match settings.alpha_mode {
                        AlphaMode::Mask => *structure,
                        AlphaMode::Opaque => OPAQUE_DEPTH,
                    };
                    for (structure, pass) in [(*structure, Pass::Color), (depth, Pass::Depth)] {
                        let key = (drawable.ty.name, kind, structure, pass, access);
                        if self.materials.contains_key(&key)
                            || jobs.iter().any(|job: &MaterialJob| job.key == key)
                        {
                            continue;
                        }
                        jobs.push(MaterialJob {
                            key,
                            drawable: *drawable,
                            wgsl: wgsl.clone(),
                            settings: *settings,
                            constants: 0,
                            textures: *textures,
                            images: access,
                        });
                    }
                }
            }
        }
        self.queue_materials(device, jobs);
    }

    /// Compiles `jobs` on the thread of materials, started anew if it has
    /// finished.
    fn queue_materials(&mut self, device: &wgpu::Device, jobs: Vec<MaterialJob>) {
        let mut rest = Vec::new();
        for job in jobs {
            match &mut self.material_background {
                Some(background) if background.is_pending(&job) => {}
                Some(background) => {
                    if let Err(job) = background.push(job) {
                        rest.push(job);
                    }
                }
                None => rest.push(job),
            }
        }
        if rest.is_empty() {
            return;
        }
        // Everything the last thread compiled is taken before it is
        // replaced: it is gone, so nothing more comes from it.
        self.receive_materials();
        let (device, format, cache) = (device.clone(), self.format, self.cache.clone());
        let shared = self.shared.clone();
        let saved = self.cache.clone();
        self.material_background = Some(Background::spawn(
            "oneiroi materials",
            rest,
            move |job| {
                let source = Source {
                    format,
                    cache: cache.as_ref(),
                    shared: shared.as_ref(),
                };
                source.material(&device, job)
            },
            move || {
                if let Some(cache) = saved {
                    cache.save_or_warn();
                }
            },
        ));
    }

    /// Takes the pipelines of materials which are ready.
    pub(super) fn receive_materials(&mut self) {
        let Some(background) = &mut self.material_background else {
            return;
        };
        let (materials, errors) = (&mut self.materials, &mut self.errors);
        background.receive(|job, built| {
            materials.insert(job.key, built.map_err(|error| errors.push(error)).ok());
        });
    }

    /// Waits for the pipelines of the materials being compiled.
    pub(super) fn wait_for_materials(&mut self) {
        let Some(mut background) = self.material_background.take() else {
            return;
        };
        let (materials, errors) = (&mut self.materials, &mut self.errors);
        background.wait(|job, built| {
            materials.insert(job.key, built.map_err(|error| errors.push(error)).ok());
        });
    }

    /// The bind group view `index` draws its material with, `entries` the
    /// ones it has without, and the copies of its constants.
    pub(super) fn material_draw(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: MaterialKey,
        entries: &[wgpu::BindGroupEntry<'_>],
        base: &super::view::BindKey,
    ) -> Option<MaterialDraw> {
        let pipeline = self.materials.get(&key)?.as_ref()?;
        let slot = &mut self.views[index];
        // The shared depth of what is no mask reads no constants.
        let used = match key {
            (_, _, OPAQUE_DEPTH, Pass::Depth, _) => {
                let bind_group = match &slot.material_bound {
                    Some(((bound, of, None), bind_group)) if bound == base && *of == key => {
                        bind_group.clone()
                    }
                    _ => {
                        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("Oneiroi Depth"),
                            layout: &pipeline.layout,
                            entries,
                        });
                        self.bind_groups += 1;
                        slot.material_bound = Some(((base.clone(), key, None), bind_group.clone()));
                        bind_group
                    }
                };
                return Some(MaterialDraw {
                    key,
                    bind_group,
                    copies: Vec::new(),
                    recorded: AtomicBool::new(false),
                });
            }
            _ => self.used.get(index)?.as_ref()?,
        };
        let images = self
            .images
            .get_or_insert_with(|| Images::new(device, queue));
        let access = images.access();
        let bindless = match access {
            Access::Bindless => used.images.len() as u64,
            Access::Slots => 0,
        };
        let needed = (used.constants.len() as u64 + bindless).max(1) * CONSTANT_BYTES;
        let constants = match &slot.constants {
            Some(buffer) if buffer.size() >= needed => buffer.clone(),
            _ => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Material Constants"),
                    size: needed.next_power_of_two(),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                slot.constants = Some(buffer.clone());
                buffer
            }
        };
        // Copied once, and again only when something they come from
        // changed: most frames draw the same constants.
        let copied = Copied {
            print: used.print,
            from: used.constants.clone(),
            to: constants.clone(),
            images: used.images.clone(),
            version: images.version(),
        };
        let changed = slot.copied.as_ref() != Some(&copied);
        // Where its images are in the array goes behind its constants, the
        // bits of a `vec4` each.
        if bindless > 0 && changed {
            let at: Vec<[u32; 4]> = used
                .images
                .iter()
                .map(|image| [image.index(), 0, 0, 0])
                .collect();
            queue.write_buffer(
                &constants,
                used.constants.len() as u64 * CONSTANT_BYTES,
                bytemuck::cast_slice(&at),
            );
        }
        let slots: Vec<ImageId> = match access {
            Access::Bindless => Vec::new(),
            Access::Slots => used.images.clone(),
        };
        let bound_key = (
            base.clone(),
            key,
            Some((constants.clone(), slots.clone(), images.version())),
        );
        let bind_group =
            match &slot.material_bound {
                Some((bound, bind_group)) if *bound == bound_key => bind_group.clone(),
                _ => {
                    let mut entries = entries.to_vec();
                    entries.push(wgpu::BindGroupEntry {
                        binding: MATERIAL_BINDING,
                        resource: constants.as_entire_binding(),
                    });
                    entries.extend(slots.iter().enumerate().map(|(at, image)| {
                        wgpu::BindGroupEntry {
                            binding: IMAGE_SLOTS_BINDING + at as u32,
                            resource: wgpu::BindingResource::TextureView(images.view(*image)),
                        }
                    }));
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Oneiroi Material"),
                        layout: &pipeline.layout,
                        entries: &entries,
                    });
                    self.bind_groups += 1;
                    slot.material_bound = Some((bound_key, bind_group.clone()));
                    bind_group
                }
            };
        // Constants next to each other in the same page are copied at once.
        let mut copies: Vec<ConstantCopy> = Vec::new();
        if !changed {
            return Some(MaterialDraw {
                key,
                bind_group,
                copies,
                recorded: AtomicBool::new(false),
            });
        }
        slot.copied = Some(copied);
        for (i, (page, handle)) in used.constants.iter().enumerate() {
            let size = u64::from(handle.len.min(4)) * 4;
            let (from_offset, to_offset) =
                (u64::from(handle.offset) * 4, i as u64 * CONSTANT_BYTES);
            if let Some(last) = copies.last_mut()
                && last.from == *page
                && last.from_offset + last.size == from_offset
                && last.to_offset + last.size == to_offset
            {
                last.size += size;
                continue;
            }
            if size > 0 {
                copies.push(ConstantCopy {
                    from: page.clone(),
                    from_offset,
                    to: constants.clone(),
                    to_offset,
                    size,
                });
            }
        }
        self.constant_copies += copies.len();
        Some(MaterialDraw {
            key,
            bind_group,
            copies,
            recorded: AtomicBool::new(false),
        })
    }
}
