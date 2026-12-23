//! The images materials read: loaded as assets of Bevy, and handed to our own
//! shaders with the mips Bevy does not make.

use std::sync::Arc;

use bevy::{
    asset::RenderAssetUsages,
    image::ImageLoaderSettings,
    platform::collections::HashMap,
    prelude::*,
    render::{
        Extract, ExtractSchedule, RenderApp,
        render_asset::RenderAssets,
        render_resource::{
            CommandEncoderDescriptor, TextureDimension, TextureFormat, TextureSampleType,
        },
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
    },
};
use oneiroi::{
    gpu::{
        images::{ImageId, Images, Mips},
        wgpu::{TextureView, TextureViewDescriptor, TextureViewDimension},
    },
    material::{ColorSpace, TextureDecl},
};

use crate::bakes::Bakes;

/// The images of everything which is shown, by what materials call them.
#[derive(Default)]
pub struct Textures(HashMap<(Arc<str>, ColorSpace), Handle<Image>>);

impl Textures {
    /// The image `texture` names, a path of `assets`, which is loaded the
    /// first time it is asked for. `None` if it names none.
    pub fn load(&mut self, assets: &AssetServer, texture: &TextureDecl) -> Option<Handle<Image>> {
        if texture.path.is_empty() {
            return None;
        }
        let key = (texture.path.clone(), texture.color);
        let load = || {
            let is_srgb = match texture.color {
                ColorSpace::Srgb => true,
                ColorSpace::Linear => false,
            };
            let settings = move |settings: &mut ImageLoaderSettings| {
                settings.is_srgb = is_srgb;
                settings.asset_usage = RenderAssetUsages::RENDER_WORLD;
            };
            assets
                .load_builder()
                .with_settings(settings)
                .load(texture.path.to_string())
        };
        Some(self.0.entry(key).or_insert_with(load).clone())
    }

    /// Lets go of the images nothing which is shown reads.
    pub fn drop_unused(&mut self) {
        self.0.retain(|_, image| match image {
            Handle::Strong(strong) => Arc::strong_count(strong) > 1,
            Handle::Uuid(..) => true,
        });
    }
}

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<GpuTextures>()
        .add_systems(ExtractSchedule, extract_changes);
}

/// The images on the GPU, once for all cameras.
#[derive(Resource, Default)]
pub struct GpuTextures {
    mips: Option<Mips>,
    /// With the number of the change it is from, or `None` for an image
    /// materials can not read.
    ready: HashMap<AssetId<Image>, (u64, Option<TextureView>)>,
    changes: u64,
}

/// An image which was loaded again keeps its texture if it has the same size,
/// so only the event tells.
fn extract_changes(
    mut textures: ResMut<GpuTextures>,
    mut events: Extract<MessageReader<AssetEvent<Image>>>,
) {
    for event in events.read() {
        match event {
            AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id } => {
                textures.ready.remove(id);
            }
            AssetEvent::Added { .. } | AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
}

impl GpuTextures {
    /// The number of the change `image` is from, `0` for none. `None` while it is
    /// loaded.
    pub fn change(
        &mut self,
        image: ImageOf,
        loaded: &RenderAssets<GpuImage>,
        (device, queue): (&RenderDevice, &RenderQueue),
    ) -> Option<u64> {
        match image {
            ImageOf::Asset(image) => Some(self.get(image, loaded, device, queue)?.0),
            ImageOf::Nothing | ImageOf::Baked(..) => Some(0),
        }
    }

    /// The image `id`, and the number of the change it is from. `None` while
    /// it is loaded.
    fn get(
        &mut self,
        id: AssetId<Image>,
        loaded: &RenderAssets<GpuImage>,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Option<(u64, Option<TextureView>)> {
        if let Some(ready) = self.ready.get(&id) {
            return Some(ready.clone());
        }
        let image = loaded.get(id)?;
        let mips = self
            .mips
            .get_or_insert_with(|| Mips::new(device.wgpu_device()));
        let view = view_of(image, mips, device, queue);
        if view.is_none() {
            warn!(
                "{:?} is no image a material can read",
                image.texture_descriptor
            );
        }
        self.changes += 1;
        let ready = (self.changes, view);
        self.ready.insert(id, ready.clone());
        Some(ready)
    }
}

/// `image` for a shader of ours. Files like PNG come without mips, and
/// sparkle when they are far away: those are copied with all of them. What
/// comes with mips, or is compressed, is read as it is.
fn view_of(
    image: &GpuImage,
    mips: &mut Mips,
    device: &RenderDevice,
    queue: &RenderQueue,
) -> Option<TextureView> {
    let about = &image.texture_descriptor;
    let filtered = TextureSampleType::Float { filterable: true };
    if about.dimension != TextureDimension::D2
        || about.sample_count != 1
        || about.format.sample_type(None, Some(device.features())) != Some(filtered)
    {
        return None;
    }
    let first = TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2),
        array_layer_count: Some(1),
        ..default()
    };
    let plain = matches!(
        about.format,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
    );
    if about.mip_level_count > 1 || !plain || about.size.depth_or_array_layers > 1 {
        return Some((*image.texture).create_view(&first));
    }
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("Oneiroi Mips"),
    });
    let copy = mips.copy(device.wgpu_device(), &mut encoder, &image.texture);
    queue.submit([encoder.finish()]);
    Some(copy.create_view(&first))
}

/// An image a material reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageOf {
    /// It names none.
    Nothing,
    Asset(AssetId<Image>),
    /// One of those a material is baked into: the
    /// [key](crate::shown::DrawnBake::key) of the bake, and which it is.
    Baked(u64, u8),
}

impl From<&Option<Handle<Image>>> for ImageOf {
    fn from(image: &Option<Handle<Image>>) -> Self {
        match image {
            Some(image) => Self::Asset(image.id()),
            None => Self::Nothing,
        }
    }
}

/// Where the images are which materials read.
pub type Sources<'a> = (
    &'a mut GpuTextures,
    &'a RenderAssets<GpuImage>,
    Option<&'a Bakes>,
);

/// Which of the images of a stage is which.
#[derive(Default)]
pub struct StageTextures(HashMap<ImageOf, StageTexture>);

struct StageTexture {
    at: ImageId,
    change: u64,
    /// Whether it was read this frame.
    used: bool,
}

impl StageTextures {
    /// Where `image` is in `images`: the checker while it is loaded, and if
    /// there is none or it can not be read.
    pub fn id(
        &mut self,
        image: ImageOf,
        images: &mut Images,
        (textures, loaded, bakes): Sources<'_>,
        (device, queue): (&RenderDevice, &RenderQueue),
    ) -> ImageId {
        let found = match image {
            ImageOf::Nothing => return ImageId::CHECKER,
            ImageOf::Asset(image) => textures.get(image, loaded, device, queue),
            ImageOf::Baked(key, at) => bakes.and_then(|bakes| bakes.view(key, at)),
        };
        let known = self.0.get_mut(&image);
        let Some((change, view)) = found else {
            // Loaded again: the one before is still there.
            return known.map_or(ImageId::CHECKER, |known| {
                known.used = true;
                known.at
            });
        };
        let Some(view) = view else {
            return ImageId::CHECKER;
        };
        match known {
            Some(known) => {
                if known.change != change {
                    images.replace_view(known.at, view);
                    known.change = change;
                }
                known.used = true;
                known.at
            }
            None => {
                let at = images.add_view(view);
                let used = true;
                self.0.insert(image, StageTexture { at, change, used });
                at
            }
        }
    }

    /// Lets go of the images nothing asked for since the last call.
    pub fn drop_unused(&mut self, images: &mut Images) {
        self.0.retain(|_, texture| {
            let used = std::mem::take(&mut texture.used);
            if !used {
                images.remove(texture.at);
            }
            used
        });
    }
}
