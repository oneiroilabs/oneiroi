//! Pipelines the driver compiles only once and not on every start.

use std::{
    collections::HashSet,
    hash::Hash,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// A [`wgpu::PipelineCache`] kept in a file, so that the driver compiles a
/// pipeline once and not on every start. Only some backends have one
/// (Vulkan), and only on a device made with
/// [`wgpu::Features::PIPELINE_CACHE`].
#[derive(Clone)]
pub struct PipelineCache {
    cache: wgpu::PipelineCache,
    path: Arc<PathBuf>,
    /// The pipelines made with the cache, by [`key`], in this run and in
    /// the ones whose cache is on disk. What the driver hands back is
    /// shuffled anew every time (AMD), so whether anything was compiled
    /// which the file does not have yet is told by these.
    keys: Arc<Mutex<Keys>>,
}

#[derive(Default)]
struct Keys {
    /// In the file next to the cache.
    on_disk: HashSet<u64>,
    /// Made in this run.
    made: HashSet<u64>,
}

/// What tells a pipeline apart: its source and everything else it is made
/// for, hashed the same in every run.
fn key(what: impl Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(what)
}

impl PipelineCache {
    /// The cache of `device` in the directory `dir`, with whatever an
    /// earlier run left there. `None` where the device can not have one.
    pub fn open(device: &wgpu::Device, dir: &Path) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        // Named after the adapter and its driver, so a cache is only ever
        // handed to the kind of device which wrote it.
        let path = dir.join(wgpu::util::pipeline_cache_key(&device.adapter_info())?);
        let data = std::fs::read(&path).ok();
        // SAFETY: the data was written by `get_data` of a cache of the same
        // adapter and driver, as its file name says. Should it be broken
        // anyway, `fallback` makes an empty cache instead.
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("Oneiroi Pipelines"),
                data: data.as_deref(),
                fallback: true,
            })
        };
        // The keys only count along with the cache they were saved with.
        let on_disk = match data {
            Some(_) => std::fs::read(path.with_extension("keys"))
                .map(|bytes| {
                    bytes
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|key| u64::from_le_bytes(*key))
                        .collect()
                })
                .unwrap_or_default(),
            None => HashSet::new(),
        };
        let keys = Keys {
            on_disk,
            made: HashSet::new(),
        };
        Some(Self {
            cache,
            path: Arc::new(path),
            keys: Arc::new(Mutex::new(keys)),
        })
    }

    /// The cache, for a pipeline told apart from others by `what`: its
    /// source and whatever else it is made for.
    pub fn get(&self, what: impl Hash) -> &wgpu::PipelineCache {
        self.keys.lock().unwrap().made.insert(key(what));
        &self.cache
    }

    /// Writes the cache to its file, unless every pipeline made with it is
    /// in there already. A file which is read meanwhile is either the old
    /// one or the new one, never half of it.
    pub fn save(&self) -> io::Result<()> {
        let mut keys = self.keys.lock().unwrap();
        if keys.made.is_subset(&keys.on_disk) {
            return Ok(());
        }
        let Some(data) = self.cache.get_data() else {
            return Ok(());
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = self.path.with_extension("partial");
        std::fs::write(&temporary, data)?;
        std::fs::rename(&temporary, &*self.path)?;
        // The driver keeps what it had loaded, so the file now has both.
        let made = std::mem::take(&mut keys.made);
        keys.on_disk.extend(made);
        let bytes: Vec<u8> = keys
            .on_disk
            .iter()
            .flat_map(|key| key.to_le_bytes())
            .collect();
        // Written after the cache: keys without their pipelines in it would
        // stop it from ever being saved again.
        std::fs::write(self.path.with_extension("keys"), bytes)
    }

    /// [`PipelineCache::save`] which only says when it fails.
    pub(crate) fn save_or_warn(&self) {
        if let Err(error) = self.save() {
            eprintln!(
                "oneiroi: the pipeline cache could not be saved to {}: {error}",
                self.path.display()
            );
        }
    }
}
