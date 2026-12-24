//! The images materials read: textures of the project, by the path a node names.

use std::{collections::HashMap, sync::Arc};

use godot::{
    classes::{ResourceLoader, Texture2D, resource_loader::ThreadLoadStatus},
    prelude::*,
};

/// An image which was asked for.
enum Image {
    /// Another thread loads it, so nothing waits for a large one.
    Loading,
    /// `None` if there is no such one, which was said.
    Loaded(Option<Gd<Texture2D>>),
}

/// The images of everything which is shown, by what materials call them. Godot keeps
/// each once for all, and shows it at once when its file is imported again.
#[derive(Default)]
pub(super) struct Images(HashMap<Arc<str>, Image>);

/// Where in the project `path` is: relative to it, or as Godot writes it.
fn place(path: &str) -> GString {
    match path.contains("://") {
        true => path.into(),
        false => GString::from(&format!("res://{path}")),
    }
}

impl Images {
    /// Starts to load `path`, the first time it is asked for.
    pub fn ask(&mut self, path: &Arc<str>) {
        self.0.entry(path.clone()).or_insert_with(|| {
            if path.is_empty() {
                return Image::Loaded(None);
            }
            let mut loader = ResourceLoader::singleton();
            let at = place(path);
            if !loader.exists(&at) {
                godot_error!("oneiroi: there is no image {at}");
                return Image::Loaded(None);
            }
            loader.load_threaded_request(&at);
            Image::Loading
        });
    }

    /// `None` as long as there is none to show.
    pub fn get(&self, path: &str) -> Option<&Gd<Texture2D>> {
        match self.0.get(path)? {
            Image::Loading => None,
            Image::Loaded(image) => image.as_ref(),
        }
    }

    /// Whether some arrived since the last time.
    pub fn arrive(&mut self) -> bool {
        let mut any = false;
        let mut loader = ResourceLoader::singleton();
        for (path, image) in &mut self.0 {
            let Image::Loading = image else {
                continue;
            };
            let at = place(path);
            if loader.load_threaded_get_status(&at) == ThreadLoadStatus::IN_PROGRESS {
                continue;
            }
            let loaded = loader.load_threaded_get(&at);
            let loaded = loaded.and_then(|loaded| loaded.try_cast::<Texture2D>().ok());
            if loaded.is_none() {
                godot_error!("oneiroi: {at} is no image");
            }
            any |= loaded.is_some();
            *image = Image::Loaded(loaded);
        }
        any
    }

    /// Whether some are still on their way, see [`Images::arrive`].
    pub fn loading(&self) -> bool {
        self.0.values().any(|image| matches!(image, Image::Loading))
    }

    /// Lets go of all but `used`. One nobody uses anymore may be there the next time.
    pub fn retain<'a>(&mut self, used: impl Iterator<Item = &'a Arc<str>>) {
        let used: std::collections::HashSet<_> = used.collect();
        // Godot wants each it started to load to be asked for.
        self.0
            .retain(|path, image| matches!(image, Image::Loading) || used.contains(path));
    }
}
