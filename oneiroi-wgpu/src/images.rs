//! The images materials read: kept on the GPU with their mips, each by an
//! [`ImageId`] which stays the same while it lives, and decoded from files
//! on a thread of their own so that loading one never holds up a frame.

use std::{
    path::PathBuf,
    sync::{
        Mutex,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, SystemTime},
};

use oneiroi_core::{
    material::{ColorSpace, SAMPLERS, TextureFilter, TextureWrap, sampler_of},
    shader::{IMAGES_BINDING, Images as Access, MATERIAL_PAGES_BINDING, SAMPLERS_BINDING},
};

/// Pixels of an image, four bytes each (red, green, blue, alpha), row by
/// row from the top, and how their colours are to be read.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub color: ColorSpace,
}

/// The endings of the files [`Image::decode`] reads.
pub const IMAGE_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

impl Image {
    /// What stands in for an image which is not there (yet): squares of
    /// magenta and grey, which nobody mistakes for the image.
    pub fn checker() -> Self {
        const SIDE: u32 = 8;
        let pixels = (0..SIDE * SIDE)
            .flat_map(|at| match (at % SIDE + at / SIDE) % 2 {
                0 => [255, 0, 255, 255],
                _ => [64, 64, 64, 255],
            })
            .collect();
        Self {
            width: SIDE,
            height: SIDE,
            pixels,
            color: ColorSpace::Srgb,
        }
    }

    /// The image of the bytes of a file of a common format, like PNG or
    /// JPEG.
    pub fn decode(bytes: &[u8], color: ColorSpace) -> Result<Self, String> {
        let decoded = image::load_from_memory(bytes).map_err(|error| error.to_string())?;
        let rgba = decoded.into_rgba8();
        Ok(Self {
            width: rgba.width(),
            height: rgba.height(),
            pixels: rgba.into_raw(),
            color,
        })
    }

    fn format(&self) -> wgpu::TextureFormat {
        match self.color {
            ColorSpace::Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            ColorSpace::Linear => wgpu::TextureFormat::Rgba8Unorm,
        }
    }
}

/// Which image of [`Images`] something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageId(u32);

impl ImageId {
    /// The [checker](Image::checker), which is always there.
    pub const CHECKER: Self = Self(0);

    /// Where it is in the array of a shader with [`Access::Bindless`].
    pub fn index(self) -> u32 {
        self.0
    }
}

/// At most how many images a device with binding arrays of textures
/// keeps in the array of every draw with a material.
pub const MAX_IMAGES: u32 = 1 << 14;

/// What a device needs to keep all images of materials in one array, and
/// the pages of their constants in another: ask for them where the adapter
/// has them. Without, images and pages are bound with every draw.
pub const IMAGE_FEATURES: wgpu::Features = wgpu::Features::TEXTURE_BINDING_ARRAY
    .union(wgpu::Features::BUFFER_BINDING_ARRAY)
    .union(wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY)
    .union(wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY)
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);

/// How the shaders of `device` get at the images of materials and the
/// pages of their constants: in arrays if it has binding arrays of
/// textures and buffers, else bound with every draw.
pub fn image_access(device: &wgpu::Device) -> Access {
    match device.features().contains(IMAGE_FEATURES) && image_count(device) > 0 {
        true => Access::Bindless,
        false => Access::Slots,
    }
}

/// At most how many pages constants of materials are read from a device
/// with binding arrays keeps in the array of every draw with a material:
/// as many as the executor has.
pub const MAX_MATERIAL_PAGES: u32 = crate::MAX_PAGES;

/// How many images the array has room for on `device`.
fn image_count(device: &wgpu::Device) -> u32 {
    // The array shares the limit with the pages of constants and the few
    // other textures of a stage.
    let limit = device.limits().max_binding_array_elements_per_shader_stage;
    MAX_IMAGES.min(limit.saturating_sub(16 + page_count(device)))
}

/// How many pages the array of pages of constants has room for on
/// `device`.
pub(crate) fn page_count(device: &wgpu::Device) -> u32 {
    let limit = device.limits().max_binding_array_elements_per_shader_stage;
    MAX_MATERIAL_PAGES.min(limit / 4)
}

/// The entries of the lighting group for the images of materials on
/// `device`: a sampler for every way an image is read, and the array of
/// images and the array of pages of constants for [`Access::Bindless`].
pub(crate) fn image_layout_entries(
    device: &wgpu::Device,
    access: Access,
) -> Vec<wgpu::BindGroupLayoutEntry> {
    let fragment = wgpu::ShaderStages::FRAGMENT;
    let mut entries: Vec<_> = (0..SAMPLERS)
        .map(|sampler_index| wgpu::BindGroupLayoutEntry {
            binding: SAMPLERS_BINDING + sampler_index,
            visibility: fragment,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        })
        .collect();
    if access == Access::Bindless {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: IMAGES_BINDING,
            visibility: fragment,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: std::num::NonZeroU32::new(image_count(device)),
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: MATERIAL_PAGES_BINDING,
            visibility: fragment,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: std::num::NonZeroU32::new(page_count(device)),
        });
    }
    entries
}

/// Every image materials read, on the GPU.
pub struct Images {
    access: Access,
    /// By [`ImageId`]: the checker where an image was removed.
    views: Vec<wgpu::TextureView>,
    /// Ids of removed images, to be given out again.
    free: Vec<u32>,
    samplers: Vec<wgpu::Sampler>,
    /// Counts up whenever an image changes, so that what binds them all
    /// knows when to bind them again.
    version: u64,
    mips: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    mip_sampler: wgpu::Sampler,
}

impl Images {
    /// The images of `device`, got at the best way it has.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self::with_access(device, queue, image_access(device))
    }

    /// The images of `device`, got at by `access`, which it has to be able
    /// to: [`Access::Slots`] it always can.
    pub fn with_access(device: &wgpu::Device, queue: &wgpu::Queue, access: Access) -> Self {
        let samplers = (0..SAMPLERS)
            .map(|sampler_index| {
                let (wrap, filter) = sampler_of(sampler_index);
                let address_mode = match wrap {
                    TextureWrap::Repeat => wgpu::AddressMode::Repeat,
                    TextureWrap::Clamp => wgpu::AddressMode::ClampToEdge,
                };
                let (filter, mipmap) = match filter {
                    TextureFilter::Linear => {
                        (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear)
                    }
                    TextureFilter::Nearest => {
                        (wgpu::FilterMode::Nearest, wgpu::MipmapFilterMode::Nearest)
                    }
                };
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Oneiroi Image"),
                    address_mode_u: address_mode,
                    address_mode_v: address_mode,
                    address_mode_w: address_mode,
                    mag_filter: filter,
                    min_filter: filter,
                    mipmap_filter: mipmap,
                    anisotropy_clamp: match filter {
                        wgpu::FilterMode::Linear => 8,
                        wgpu::FilterMode::Nearest => 1,
                    },
                    ..Default::default()
                })
            })
            .collect();
        let mip_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Mips"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut images = Self {
            access,
            views: Vec::new(),
            free: Vec::new(),
            samplers,
            version: 0,
            mips: Vec::new(),
            mip_sampler,
        };
        let checker = images.upload(device, queue, &Image::checker());
        images.views.push(checker);
        images
    }

    /// How shaders get at the images.
    pub fn access(&self) -> Access {
        self.access
    }

    /// Keeps `image` from now on, with its mips, made on the GPU.
    pub fn add(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, image: &Image) -> ImageId {
        let view = self.upload(device, queue, image);
        self.add_view(view)
    }

    /// Puts `image` where `id` is, like a file which changed on disk.
    pub fn replace(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: ImageId,
        image: &Image,
    ) {
        if id == ImageId::CHECKER || id.0 as usize >= self.views.len() {
            return;
        }
        self.views[id.0 as usize] = self.upload(device, queue, image);
        self.version += 1;
    }

    /// Lets go of image `id`: what still reads it reads the checker. Draws
    /// recorded before keep what they bound, so the id can be given out
    /// again at once.
    pub fn remove(&mut self, id: ImageId) {
        if id == ImageId::CHECKER || id.0 as usize >= self.views.len() {
            return;
        }
        self.views[id.0 as usize] = self.views[0].clone();
        self.free.push(id.0);
        self.version += 1;
    }

    /// The image `id`, or the checker if there is no such image.
    pub fn view(&self, id: ImageId) -> &wgpu::TextureView {
        self.views.get(id.0 as usize).unwrap_or(&self.views[0])
    }

    /// How many images there are, the checker and removed ones included.
    pub fn len(&self) -> usize {
        self.views.len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// Keeps `view` from now on, of a texture made on the GPU, like an
    /// image a material is baked into.
    pub(crate) fn add_view(&mut self, view: wgpu::TextureView) -> ImageId {
        self.version += 1;
        match self.free.pop() {
            Some(index) => {
                self.views[index as usize] = view;
                ImageId(index)
            }
            None => {
                self.views.push(view);
                ImageId(self.views.len() as u32 - 1)
            }
        }
    }

    /// The sampler of every [way](oneiroi_core::material::sampler) an
    /// image is read, in that order.
    pub(crate) fn samplers(&self) -> &[wgpu::Sampler] {
        &self.samplers
    }

    /// The bind group of `layout` of `entries` and then the samplers, and
    /// for [`Access::Bindless`] all images and `pages`, at least one: what
    /// goes with [`image_layout_entries`].
    pub(crate) fn bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        entries: &[wgpu::BindGroupEntry<'_>],
        pages: &[wgpu::BufferBinding<'_>],
    ) -> wgpu::BindGroup {
        let views: Vec<&wgpu::TextureView> = self.views.iter().collect();
        let mut entries = entries.to_vec();
        entries.extend(
            self.samplers
                .iter()
                .enumerate()
                .map(|(sampler_index, sampler)| wgpu::BindGroupEntry {
                    binding: SAMPLERS_BINDING + sampler_index as u32,
                    resource: wgpu::BindingResource::Sampler(sampler),
                }),
        );
        if self.access == Access::Bindless {
            entries.push(wgpu::BindGroupEntry {
                binding: IMAGES_BINDING,
                resource: wgpu::BindingResource::TextureViewArray(&views),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: MATERIAL_PAGES_BINDING,
                resource: wgpu::BindingResource::BufferArray(pages),
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Lighting"),
            layout,
            entries: &entries,
        })
    }

    /// `image` on the GPU, with all its mips.
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &Image,
    ) -> wgpu::TextureView {
        let (width, height) = (image.width.max(1), image.height.max(1));
        let levels = 32 - width.max(height).leading_zeros();
        let format = image.format();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oneiroi Image"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let expected = (width * height * 4) as usize;
        let mut pixels = image.pixels.clone();
        pixels.resize(expected, 255);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        if levels > 1 {
            self.make_mips(device, queue, &texture, format, levels);
        }
        texture.create_view(&Default::default())
    }

    /// Fills every mip of `texture` but the first from the one before, by
    /// drawing it at half the size with a linear filter: in the light the
    /// colours stand for, as the format reads and writes them so.
    fn make_mips(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        format: wgpu::TextureFormat,
        levels: u32,
    ) {
        let pipeline = self.mip_pipeline(device, format);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Oneiroi Mips"),
        });
        self.record_mips(device, &mut encoder, texture, format, levels, &pipeline);
        queue.submit([encoder.finish()]);
    }

    /// The mip pipeline of `format`, made the first time it is asked for.
    pub(crate) fn mip_pipeline(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        match self.mips.iter().find(|(of, _)| *of == format) {
            Some((_, pipeline)) => pipeline.clone(),
            None => {
                let pipeline = mip_pipeline(device, format);
                self.mips.push((format, pipeline.clone()));
                pipeline
            }
        }
    }

    /// Records into `encoder` what [`Images::make_mips`] does, with
    /// `pipeline`, the [`Images::mip_pipeline`] of `format`.
    pub(crate) fn record_mips(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        format: wgpu::TextureFormat,
        levels: u32,
        pipeline: &wgpu::RenderPipeline,
    ) {
        debug_assert_eq!(texture.format(), format);
        let layout = pipeline.get_bind_group_layout(0);
        let level = |level: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for target in 1..levels {
            let (from, to) = (level(target - 1), level(target));
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Mips"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&from),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.mip_sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Oneiroi Mip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &to,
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
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

const MIP_WGSL: &str = "
@group(0) @binding(0) var larger: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> Out {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: Out;
    out.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    return textureSampleLevel(larger, linear, in.uv, 0.0);
}
";

fn mip_pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Oneiroi Mips"),
        source: wgpu::ShaderSource::Wgsl(MIP_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Oneiroi Mips"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Decodes image files on a thread of its own: what is asked for comes
/// back by [`ImageLoader::loaded`] a later frame. Once a file is loaded it
/// is watched, and decoded again whenever it is saved, so that an image
/// painted elsewhere shows as soon as it is saved.
pub struct ImageLoader {
    asks: Option<Sender<(PathBuf, ColorSpace)>>,
    /// In a mutex only so that a loader can be shared, as the pipelines
    /// of a user interface are.
    loaded: Mutex<Receiver<Loaded>>,
    thread: Option<JoinHandle<()>>,
}

/// A file decoded, or why it could not be.
pub struct Loaded {
    pub path: PathBuf,
    pub color: ColorSpace,
    pub image: Result<Image, String>,
}

/// How often the files which were loaded are looked at for changes. One
/// is read again once it did not change for this long after it was saved.
pub const WATCH_INTERVAL: Duration = Duration::from_millis(250);

/// A file [`ImageLoader`] loaded, which it watches.
struct Watched {
    path: PathBuf,
    color: ColorSpace,
    /// When it was saved as it was read the last time.
    saved: Option<SystemTime>,
    /// When it was saved since, as seen the last time it was looked at.
    saving: Option<SystemTime>,
}

impl ImageLoader {
    /// A loader which calls `wake` on its thread whenever something was
    /// decoded, for a host which draws only when it is woken.
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (asks, asked) = channel::<(PathBuf, ColorSpace)>();
        let (done, loaded) = channel();
        let thread = std::thread::Builder::new()
            .name("oneiroi images".into())
            .spawn(move || {
                let modified = |path: &PathBuf| {
                    std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                };
                // What was loaded, when its file was saved then, and when
                // it was saved since, as seen the last time it was looked at.
                let mut watched: Vec<Watched> = Vec::new();
                let load = |path: PathBuf, color| {
                    let image = std::fs::read(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))
                        .and_then(|bytes| {
                            Image::decode(&bytes, color)
                                .map_err(|error| format!("{}: {error}", path.display()))
                        });
                    Loaded { path, color, image }
                };
                loop {
                    let mut asked_now = Vec::new();
                    match asked.recv_timeout(WATCH_INTERVAL) {
                        Ok(ask) => asked_now.push(ask),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    asked_now.extend(asked.try_iter());
                    for (path, color) in asked_now {
                        let saved = modified(&path);
                        match watched
                            .iter_mut()
                            .find(|known| known.path == path && known.color == color)
                        {
                            Some(known) => (known.saved, known.saving) = (saved, None),
                            None => watched.push(Watched {
                                path: path.clone(),
                                color,
                                saved,
                                saving: None,
                            }),
                        }
                        if done.send(load(path, color)).is_err() {
                            return;
                        }
                        wake();
                    }
                    // A file is read again once it was saved and then left
                    // alone for a while, so that one still being written is
                    // not read half way.
                    for known in &mut watched {
                        let now = modified(&known.path);
                        if now.is_none() || now == known.saved {
                            known.saving = None;
                            continue;
                        }
                        if known.saving != now {
                            known.saving = now;
                            continue;
                        }
                        (known.saved, known.saving) = (now, None);
                        if done.send(load(known.path.clone(), known.color)).is_err() {
                            return;
                        }
                        wake();
                    }
                }
            })
            .expect("a thread can be started");
        Self {
            asks: Some(asks),
            loaded: Mutex::new(loaded),
            thread: Some(thread),
        }
    }

    /// Decodes the file at `path`, read in `color`, and watches it from
    /// then on.
    pub fn load(&self, path: PathBuf, color: ColorSpace) {
        if let Some(asks) = &self.asks {
            let _ = asks.send((path, color));
        }
    }

    /// What was decoded since the last call, without waiting.
    pub fn loaded(&self) -> Vec<Loaded> {
        self.loaded.lock().unwrap().try_iter().collect()
    }

    /// Waits up to `timeout` for the next file to be decoded: for tests.
    pub fn wait(&self, timeout: Duration) -> Option<Loaded> {
        self.loaded.lock().unwrap().recv_timeout(timeout).ok()
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        self.asks = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
