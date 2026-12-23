//! The images materials of the preview read: loaded on another thread,
//! shown as a checker until then, and loaded again whenever their file is
//! saved. Paths are relative to the folder the graph is saved in.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

use iced::futures::{Stream, channel::mpsc};
use oneiroi_core::material::{ColorSpace, TextureDecl};
use oneiroi_wgpu::images::{ImageId, ImageLoader, Images};

use crate::files::whole_path;

/// Wakes the editor, which draws only when something happens, when an
/// image was decoded: see [`changed`].
static WAKE: LazyLock<(
    mpsc::UnboundedSender<()>,
    Mutex<Option<mpsc::UnboundedReceiver<()>>>,
)> = LazyLock::new(|| {
    let (sender, receiver) = mpsc::unbounded();
    (sender, Mutex::new(Some(receiver)))
});

/// A message for every image decoded, for a subscription of the editor:
/// handling it is enough to draw the preview again. Only the first call
/// gets them.
pub fn changed() -> impl Stream<Item = ()> {
    WAKE.1.lock().unwrap().take().unwrap_or_else(|| {
        let (_, receiver) = mpsc::unbounded();
        receiver
    })
}

/// Has the editor show what the preview found out while it was drawn, or
/// draw it again.
pub fn wake() {
    let _ = WAKE.0.unbounded_send(());
}

/// The images of the preview, by the whole path and the colour space they are
/// read with. They stay loaded when the graph is saved in another folder.
pub struct Textures {
    loader: ImageLoader,
    /// Where relative paths start.
    folder: PathBuf,
    ids: HashMap<(Arc<str>, ColorSpace), ImageId>,
    /// How many asked for are not decoded the first time yet.
    loading: usize,
    /// Why files could not be loaded, by their path, the last time they
    /// were tried.
    errors: Vec<(Arc<str>, String)>,
}

impl Default for Textures {
    fn default() -> Self {
        Self::new()
    }
}

impl Textures {
    pub fn new() -> Self {
        Self {
            loader: ImageLoader::new(wake),
            folder: PathBuf::new(),
            ids: HashMap::new(),
            loading: 0,
            errors: Vec::new(),
        }
    }

    /// Takes what was decoded since the last frame into `images`: a new
    /// image in place of the checker, or the new contents of a file saved
    /// again. Returns whether anything changed, errors included.
    pub fn update(
        &mut self,
        images: &mut Images,
        device: &iced::wgpu::Device,
        queue: &iced::wgpu::Queue,
    ) -> bool {
        let mut changed = false;
        for loaded in self.loader.loaded() {
            changed = true;
            let key = (
                Arc::<str>::from(loaded.path.to_string_lossy().as_ref()),
                loaded.color,
            );
            let Some(id) = self.ids.get_mut(&key) else {
                continue;
            };
            self.errors.retain(|(path, _)| *path != key.0);
            match loaded.image {
                Ok(image) => match *id == ImageId::CHECKER {
                    true => {
                        *id = images.add(device, queue, &image);
                        self.loading = self.loading.saturating_sub(1);
                    }
                    false => images.replace(device, queue, *id, &image),
                },
                Err(error) => {
                    if *id == ImageId::CHECKER {
                        self.loading = self.loading.saturating_sub(1);
                    }
                    self.errors.push((key.0, error));
                }
            }
        }
        changed
    }

    /// Reads relative paths from `folder` from now on.
    pub fn read_from(&mut self, folder: &Path) {
        if self.folder != folder {
            self.folder = folder.into();
        }
    }

    /// Why images could not be loaded, by their whole path.
    pub fn errors(&self) -> &[(Arc<str>, String)] {
        &self.errors
    }

    /// Where the images of `textures` are, in their order: the checker
    /// for one which is not loaded yet, or has no file. Asks for every
    /// one which was never asked for.
    pub fn ids(&mut self, textures: &[TextureDecl]) -> impl Iterator<Item = ImageId> {
        textures.iter().map(|texture| {
            let path = whole_path(&self.folder, &texture.path);
            let key = (Arc::<str>::from(path.as_str()), texture.color);
            *self.ids.entry(key).or_insert_with(|| {
                if !texture.path.is_empty() {
                    self.loading += 1;
                    self.loader.load(PathBuf::from(path), texture.color);
                }
                ImageId::CHECKER
            })
        })
    }

    /// Whether images asked for are still being decoded the first time.
    pub fn loading(&self) -> bool {
        self.loading > 0
    }
}
