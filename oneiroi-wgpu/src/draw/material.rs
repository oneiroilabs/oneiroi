//! Drawing with a material: its pipelines, compiled on another thread
//! while the type is drawn without it, and its constants, read right in
//! the pages they are in.

use std::{collections::HashMap, sync::Arc};

use oneiroi_core::{
    background::Background,
    material::{AlphaMode, Faces, Generated, MaterialSettings, reads_coordinates},
    node::{Drawable, Topology},
    store::Location,
};
use oneiroi_shaders::{
    IMAGE_SLOTS_BINDING, Images as Access, Looks, MATERIAL_BINDING, MATERIAL_PAGE_SLOTS,
    MATERIAL_PAGE_SLOTS_BINDING,
};

use super::{
    DrawStage,
    bound::whole,
    pipelines::{DrawKey, Kind, MaterialJob, MaterialKey, OPAQUE_DEPTH, Pass, Source},
    prepare::Preparing,
};
use crate::images::{ImageId, Images, image_access, page_count};

/// A material many surfaces are drawn with, compiled before any is: see
/// [`DrawStage::compile_materials_in_background`].
#[derive(Clone)]
pub struct SharedMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
    /// How many constants and images it reads: where a shader finds its
    /// images depends on both.
    pub constants: u32,
    pub textures: u32,
}

impl SharedMaterial {
    /// `material`, which was generated with `settings`.
    pub fn new(material: &Generated, settings: MaterialSettings) -> Self {
        Self {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings,
            constants: material.constants.len() as u32,
            textures: material.textures.len() as u32,
        }
    }
}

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
    /// at most four words. The shader reads them right there, when it
    /// draws: a constant which holds something else from one frame to the
    /// next needs nothing but to be there.
    pub constants: &'a [(&'a wgpu::Buffer, Location)],
    /// The images it reads, in the order of its
    /// [textures](oneiroi_core::material::Generated::textures), of
    /// [`DrawStage::images`]. [`ImageId::CHECKER`] stands in for one which
    /// is not loaded yet.
    pub images: &'a [ImageId],
}

pub(super) struct UsedMaterial {
    pub(super) wgsl: Arc<str>,
    pub(super) structure: u64,
    /// See [`reads_coordinates`].
    reads_coordinates: bool,
    pub(super) settings: MaterialSettings,
    pub(super) constants: Vec<(wgpu::Buffer, Location)>,
    pub(super) images: Vec<ImageId>,
}

/// What a pipeline of a material is made from, see [`UsedMaterial`].
pub(super) struct MaterialShape {
    wgsl: Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    constants: u32,
    textures: u32,
    /// What of it each value has of its own.
    looks: Looks,
}

/// The entry of a constant of a material in the table of a view, see
/// [`MATERIAL_BINDING`]: which page it is in, and the word it starts at. The
/// entry of an image has where it is in the array of all images in its first
/// word. Behind them is what each value has of its own, see
/// [`OwnLooks`](super::copies::OwnLooks).
pub(super) type ConstantRef = [u32; 4];

/// Every page constants of materials were read from, in the order they
/// were first, for the array of [`Access::Bindless`] in the group of
/// all materials: it never forgets one, so where a page is in it never changes,
/// and a bind group made before binds the same pages where they were.
/// The executor never drops a page either.
#[derive(Default)]
pub(super) struct Pages {
    pub(super) buffers: Vec<wgpu::Buffer>,
    at: HashMap<wgpu::Buffer, u32>,
    /// How many it has room for.
    pub(super) room: u32,
}

impl Pages {
    /// Where `page` is, added if it is not yet there and there is room.
    fn index(&mut self, page: &wgpu::Buffer) -> Option<u32> {
        if let Some(&at) = self.at.get(page) {
            return Some(at);
        }
        let at = self.buffers.len() as u32;
        if at >= self.room {
            return None;
        }
        self.buffers.push(page.clone());
        self.at.insert(page.clone(), at);
        Some(at)
    }
}

/// What the bind group of the material of a view is made of.
#[derive(PartialEq)]
pub(super) struct MaterialBindKey {
    /// What the view binds without it.
    pub(super) base: super::view::BindKey,
    pub(super) pipeline: MaterialKey,
    /// `None` for the depth of what is no mask, which reads neither
    /// constants nor images.
    pub(super) read: Option<MaterialRead>,
}

/// What a material reads its constants and images from.
#[derive(PartialEq)]
pub(super) struct MaterialRead {
    pub(super) table: wgpu::Buffer,
    /// The pages of the constants and the images, only where they are bound
    /// for each draw, see [`Access::Slots`].
    pub(super) pages: Vec<wgpu::Buffer>,
    pub(super) images: Vec<ImageId>,
    /// The version of all images.
    pub(super) version: u64,
}

/// What the bind group of all materials is made of.
#[derive(PartialEq)]
pub(super) struct MaterialsKey {
    /// The version of the images.
    images: u64,
    /// How many pages constants are read from: only ever more.
    pages: usize,
}

impl UsedMaterial {
    pub(super) fn shape(&self) -> MaterialShape {
        MaterialShape {
            wgsl: self.wgsl.clone(),
            structure: self.structure,
            settings: self.settings,
            constants: self.constants.len() as u32,
            textures: self.images.len() as u32,
            looks: Looks::Same,
        }
    }

    /// Fills `self` with `material`, keeping its vectors.
    pub(super) fn set(&mut self, material: &ViewMaterial<'_>) {
        if self.structure != material.structure {
            self.wgsl = material.wgsl.clone();
            self.structure = material.structure;
            self.reads_coordinates = reads_coordinates(material.wgsl);
        }
        self.settings = material.settings;
        self.constants.clear();
        self.constants.extend(
            material
                .constants
                .iter()
                .map(|(buffer, location)| ((*buffer).clone(), *location)),
        );
        self.images.clear();
        self.images.extend_from_slice(material.images);
    }

    pub(super) fn new(material: &ViewMaterial<'_>) -> Self {
        let mut used = Self {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            reads_coordinates: reads_coordinates(material.wgsl),
            settings: material.settings,
            constants: Vec::new(),
            images: Vec::new(),
        };
        used.set(material);
        used
    }

    /// Adds where the constants of `self` are to `table`, and of its
    /// images where images are in an array. The pages its constants are
    /// in go to `all` for [`Access::Bindless`], else to `slots` of a draw,
    /// as long as there is room for them there. Returns whether there was;
    /// if not, adds nothing to `table` and `slots`.
    pub(super) fn constant_refs(
        &self,
        access: Access,
        all: &mut Pages,
        slots: &mut Vec<wgpu::Buffer>,
        table: &mut Vec<ConstantRef>,
    ) -> bool {
        let start = (table.len(), slots.len());
        for (page, location) in &self.constants {
            let at = match access {
                Access::Bindless => all.index(page),
                Access::Slots => match slots.iter().position(|of| of == page) {
                    Some(at) => Some(at as u32),
                    None if slots.len() < MATERIAL_PAGE_SLOTS as usize => {
                        slots.push(page.clone());
                        Some(slots.len() as u32 - 1)
                    }
                    None => None,
                },
            };
            let Some(at) = at else {
                table.truncate(start.0);
                slots.truncate(start.1);
                return false;
            };
            table.push([at, location.offset, 0, 0]);
        }
        if access == Access::Bindless {
            table.extend(self.images.iter().map(|image| [image.index(), 0, 0, 0]));
        }
        true
    }

    /// Whether what is drawn with it has something laid along its surface.
    pub(super) fn laid(used: Option<&Self>) -> bool {
        used.is_some_and(|used| used.reads_coordinates)
    }

    /// Whether the camera may skip what faces away from it.
    pub(super) fn one_sided(used: Option<&Self>) -> bool {
        match used.map(|used| used.settings.faces) {
            None | Some(Faces::Front) => true,
            Some(Faces::Both) => false,
        }
    }
}

/// What a view draws its material with this frame: the key of the
/// pipeline, and the bind group.
pub(super) struct MaterialDraw {
    pub(super) key: MaterialKey,
    pub(super) bind_group: wgpu::BindGroup,
}

/// The bindings of the pages of the constants of the materials of a draw
/// in its bind group, for [`Access::Slots`]: `filler` where there are
/// fewer `pages` than slots.
pub(super) fn page_slots<'a>(
    pages: &'a [wgpu::Buffer],
    filler: &'a wgpu::Buffer,
) -> impl Iterator<Item = wgpu::BindGroupEntry<'a>> {
    (0..MATERIAL_PAGE_SLOTS).map(move |slot| wgpu::BindGroupEntry {
        binding: MATERIAL_PAGE_SLOTS_BINDING + slot,
        resource: pages
            .get(slot as usize)
            .unwrap_or(filler)
            .as_entire_binding(),
    })
}

/// The bindings of the images `ids` a draw reads, for [`Access::Slots`].
pub(super) fn image_slots<'a>(
    images: &'a Images,
    ids: &'a [ImageId],
) -> impl Iterator<Item = wgpu::BindGroupEntry<'a>> {
    ids.iter().zip(0..).map(|(id, slot)| wgpu::BindGroupEntry {
        binding: IMAGE_SLOTS_BINDING + slot,
        resource: wgpu::BindingResource::TextureView(images.view(*id)),
    })
}

/// Bytes of one entry in the table of a view.
pub(super) const CONSTANT_REF_BYTES: u64 = 16;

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
        // One material for all of the value: no slices.
        if let Some(slices) = self.slices.get_mut(index) {
            slices.clear();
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

    /// A number which changes with every image which is added, replaced or
    /// dropped: with what masks have holes where.
    pub fn images_version(&self) -> u64 {
        self.images.as_ref().map_or(0, Images::version)
    }

    /// Uses `images` instead of the ones it had, to test another way of binding
    /// them than the one best for the device. Materials set earlier keep theirs.
    pub fn use_images(&mut self, images: Images) {
        self.images = Some(images);
        self.materials_bound = None;
    }

    /// How shaders get at images: the way of [`DrawStage::images`] once
    /// there are some, the best of `device` until then.
    pub(super) fn image_access(&self, device: &wgpu::Device) -> Access {
        self.images
            .as_ref()
            .map_or_else(|| image_access(device), Images::access)
    }

    /// Marks view `index` as one of a shadow map, or not: only its depth is
    /// drawn then, by [`DrawStage::draw_depth_in`], and it is prepared as the
    /// light sees it. A material which is a mask casts the shadow of its holes.
    pub fn shadow_view(&mut self, index: usize, shadow: bool) {
        if self.shadow_views.len() <= index {
            self.shadow_views.resize(index + 1, false);
        }
        self.shadow_views[index] = shadow;
    }

    /// Whether a [shadow view](DrawStage::shadow_view) was prepared while
    /// shaders were still compiled: what casts its shadow may be missing there,
    /// or be coarser than it will be.
    pub fn shadows_lack_shaders(&self) -> bool {
        let mut views = self.views.iter().enumerate();
        views.any(|(index, view)| view.lacks_shader && self.is_shadow_view(index))
    }

    /// How many pipelines of materials there are, in colour and in depth,
    /// broken ones too: for benchmarks.
    pub fn material_pipelines(&self) -> usize {
        self.materials.len()
    }

    /// Whether view `index` is one of a shadow map.
    pub fn is_shadow_view(&self, index: usize) -> bool {
        self.shadow_views.get(index).copied().unwrap_or(false)
    }

    /// Makes the bind group of all materials anew if an image or a page of
    /// constants was added: what [`DrawStage::materials_bind_group`] gives.
    pub(super) fn bind_materials(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let images = self
            .images
            .get_or_insert_with(|| Images::new(device, queue));
        let key = MaterialsKey {
            images: images.version(),
            pages: self.pages.buffers.len(),
        };
        if self
            .materials_bound
            .as_ref()
            .is_some_and(|(bound, _)| *bound == key)
        {
            return;
        }
        let pages = self.pages.buffers.iter();
        let mut pages: Vec<_> = pages.map(wgpu::Buffer::as_entire_buffer_binding).collect();
        // An array is of one at least: nothing stands in while no constant was
        // read.
        let nothing;
        if pages.is_empty() {
            nothing = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi No Page"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            pages.push(nothing.as_entire_buffer_binding());
        }
        let bind_group = images.bind_group(device, &pages);
        self.bind_groups += 1;
        self.materials_bound = Some((key, bind_group));
    }

    /// The bind group of all materials, as the last view prepared with one
    /// made it.
    pub(super) fn materials_bind_group(&self) -> Option<&wgpu::BindGroup> {
        let (_, bind_group) = self.materials_bound.as_ref()?;
        Some(bind_group)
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
        preparing: &Preparing<'_>,
        kind: Kind,
        pass: Pass,
    ) -> Option<MaterialKey> {
        let shape = self.used(preparing.index).map(|used| MaterialShape {
            looks: preparing.looks.kind(),
            ..used.shape()
        });
        self.material_key(preparing.device, &preparing.drawable, kind, pass, shape)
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
        let key = MaterialKey {
            draw: DrawKey::new(drawable, kind),
            structure,
            pass,
            images: access,
            looks: match &shape {
                Some(shape) if structure != OPAQUE_DEPTH => shape.looks,
                _ => Looks::Same,
            },
            host: self.host_id(pass),
        };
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
            host: self.host.clone().filter(|_| pass == Pass::Color),
        };
        self.queue_materials(device, vec![job.clone()]);
        // It is on screen, so it goes before the ones which are only
        // compiled in case they are needed.
        if let Some(background) = &self.material_background {
            background.hurry(&job);
        }
        None
    }

    /// Whether surfaces of `drawable` can be drawn with `material` right away, where
    /// each value has `looks` of its own: into a picture, or into a shadow map. What is
    /// missing for that is compiled on another thread, so ask again in a later frame.
    pub fn is_material_ready(
        &mut self,
        device: &wgpu::Device,
        drawable: &Drawable,
        material: &SharedMaterial,
        looks: Looks,
        shadow: bool,
    ) -> bool {
        let lod = Kind::Lod(self.lod_method(drawable.drawn().ty.prototype.is_some()));
        let pass = match shadow {
            true => Pass::Depth,
            false => Pass::Color,
        };
        let shape = MaterialShape {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants: material.constants,
            textures: material.textures,
            looks,
        };
        let key = self.material_key(device, drawable, lod, pass, Some(shape));
        key.is_some()
    }

    /// What lights `pass`, see [`MaterialKey::host`].
    fn host_id(&self, pass: Pass) -> u64 {
        match (pass, &self.host) {
            (Pass::Color, Some(host)) => host.id(),
            (Pass::Color, None) | (Pass::Depth, _) => 0,
        }
    }

    /// Compiles the pipelines of `materials` for every surface among
    /// `drawables` on another thread, in colour and depth: the ones many
    /// surfaces are drawn with, like the default and the standard
    /// materials, so that none of them waits for its shader.
    pub fn compile_materials_in_background<'a>(
        &mut self,
        device: &wgpu::Device,
        drawables: impl IntoIterator<Item = &'a Drawable>,
        materials: &[SharedMaterial],
    ) {
        let access = self.image_access(device);
        let mut jobs = Vec::new();
        for drawable in drawables {
            if drawable.topology != Topology::Surface || drawable.scatter.is_some() {
                continue;
            }
            let lod = Kind::Lod(self.lod_method(drawable.ty.prototype.is_some()));
            for kind in [lod, Kind::Fixed] {
                for material in materials {
                    let depth = match material.settings.alpha_mode {
                        AlphaMode::Mask => material.structure,
                        AlphaMode::Opaque => OPAQUE_DEPTH,
                    };
                    for (structure, pass) in
                        [(material.structure, Pass::Color), (depth, Pass::Depth)]
                    {
                        // Fixed steps only stand in, without colours, see
                        // `DrawStage::material_pass`.
                        if (kind, pass) == (Kind::Fixed, Pass::Color) {
                            continue;
                        }
                        let key = MaterialKey {
                            draw: DrawKey::new(drawable, kind),
                            structure,
                            pass,
                            images: access,
                            looks: Looks::Same,
                            host: self.host_id(pass),
                        };
                        if self.materials.contains_key(&key)
                            || jobs.iter().any(|job: &MaterialJob| job.key == key)
                        {
                            continue;
                        }
                        jobs.push(MaterialJob {
                            key,
                            drawable: *drawable,
                            wgsl: material.wgsl.clone(),
                            settings: material.settings,
                            // A shader finds its images behind them.
                            constants: material.constants,
                            textures: material.textures,
                            images: access,
                            host: self.host.clone().filter(|_| pass == Pass::Color),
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
        let (device, target, cache) = (device.clone(), self.target, self.cache.clone());
        let shared = self.shared.clone();
        let saved = self.cache.clone();
        self.material_background = Some(Background::spawn(
            "oneiroi materials",
            rest,
            move |job| {
                let source = Source {
                    target,
                    cache: cache.as_ref(),
                    shared: shared.as_ref(),
                };
                source.material(&device, job)
            },
            self.woken(),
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
        preparing: &Preparing<'_>,
        key: MaterialKey,
        entries: &[wgpu::BindGroupEntry<'_>],
        base: &super::view::BindKey,
    ) -> Option<MaterialDraw> {
        let Preparing {
            index,
            device,
            queue,
            looks,
            ..
        } = *preparing;
        let pipeline = self.materials.get(&key)?.as_ref()?;
        let slot = &mut self.views[index];
        // The shared depth of what is no mask reads no constants.
        if !key.reads_material() {
            let bound_key = MaterialBindKey {
                base: base.clone(),
                pipeline: key,
                read: None,
            };
            let made = &mut self.bind_groups;
            let bind_group = slot.material_bound.get(bound_key, made, |_| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Depth"),
                    layout: &pipeline.layout,
                    entries,
                })
            });
            return Some(MaterialDraw { key, bind_group });
        }
        let used = self.used.get(index)?.as_ref()?;
        let access = self
            .images
            .get_or_insert_with(|| Images::new(device, queue))
            .access();
        let mut pages = Vec::new();
        let mut table = Vec::with_capacity(used.constants.len() + used.images.len());
        self.pages.room = page_count(device);
        // Constants in more pages than a draw binds: drawn the way the
        // type is, until they move.
        if !used.constant_refs(access, &mut self.pages, &mut pages, &mut table) {
            return None;
        }
        let shared: Vec<u32> = used.constants.iter().map(|(_, at)| at.offset).collect();
        looks.write(&shared, used.images.len(), &mut table);
        let images = self.images.as_ref().expect("made above");
        let slots: Vec<ImageId> = match access {
            Access::Bindless => Vec::new(),
            Access::Slots => used.images.clone(),
        };
        let version = images.version();
        let table = self.write_table(index, device, queue, table);
        let images = self.images.as_ref().expect("made above");
        let layout = &self.materials.get(&key)?.as_ref()?.layout;
        let slot = &mut self.views[index];
        let bound_key = MaterialBindKey {
            base: base.clone(),
            pipeline: key,
            read: Some(MaterialRead {
                table: table.clone(),
                pages,
                images: slots,
                version,
            }),
        };
        let made = &mut self.bind_groups;
        let bind_group = slot.material_bound.get(bound_key, made, |key| {
            let read = key.read.as_ref().expect("set right above");
            let mut entries = entries.to_vec();
            entries.push(whole(MATERIAL_BINDING, &table));
            if access == Access::Slots {
                entries.extend(page_slots(&read.pages, &table));
            }
            entries.extend(image_slots(images, &read.images));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Material"),
                layout,
                entries: &entries,
            })
        });
        Some(MaterialDraw { key, bind_group })
    }

    /// The table of view `index`, with `table` in it: written only if it
    /// holds something else, most frames it holds the same.
    pub(super) fn write_table(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        table: Vec<ConstantRef>,
    ) -> wgpu::Buffer {
        let slot = &mut self.views[index];
        let needed = (table.len() as u64).max(1) * CONSTANT_REF_BYTES;
        let buffer = match &slot.table {
            Some(buffer) if buffer.size() >= needed => buffer.clone(),
            _ => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi Material Table"),
                    size: needed.next_power_of_two(),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                slot.table = Some(buffer.clone());
                slot.written.clear();
                buffer
            }
        };
        if slot.written != table {
            if !table.is_empty() {
                queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&table));
                self.table_writes += 1;
            }
            slot.written = table;
        }
        buffer
    }
}
