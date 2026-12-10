//! Pipelines compiled on a thread of their own, so that nothing waits for
//! the compiler of a driver while a frame is due.
//!
//! The set of pipelines is known up front: one per kernel of every node and
//! a few per type which can be drawn, all of them in the registry. Compiling
//! them as soon as there is a device means a graph which is loaded later
//! finds them ready. Until one is, the CPU runs the node or a simpler shader
//! draws the value.

use std::{
    collections::HashSet,
    hash::Hash,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
};

/// What is being built on another thread, by a key each: `T` once a key
/// is done.
pub(crate) struct Background<K, T> {
    /// In a mutex only so that whoever holds it can be shared between
    /// threads. It is only ever reached through `&mut self`, which never
    /// locks.
    done: Mutex<Receiver<(K, T)>>,
    pending: HashSet<K>,
}

impl<K, T> Background<K, T>
where
    K: Eq + Hash + Clone + Send + 'static,
    T: Send + 'static,
{
    /// Builds what every one of `keys` stands for, in that order, then
    /// calls `finished`.
    pub fn spawn(
        name: &str,
        keys: Vec<K>,
        build: impl Fn(&K) -> T + Send + 'static,
        finished: impl FnOnce() + Send + 'static,
    ) -> Self {
        let (send, done) = mpsc::channel();
        let pending = keys.iter().cloned().collect();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for key in keys {
                    let built = build(&key);
                    // Nobody is waiting anymore when the receiver is gone.
                    if send.send((key, built)).is_err() {
                        return;
                    }
                }
                finished();
            })
            .expect("a thread can be started");
        Self { done: Mutex::new(done), pending }
    }

    /// Hands what was built since the last call to `each`, without waiting.
    pub fn receive(&mut self, mut each: impl FnMut(K, T)) {
        let done = self.done.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        while let Ok((key, built)) = done.try_recv() {
            self.pending.remove(&key);
            each(key, built);
        }
    }

    /// Hands everything which is still being built to `each`, waiting for it.
    pub fn wait(&mut self, mut each: impl FnMut(K, T)) {
        let done = self.done.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        while !self.pending.is_empty() {
            let Ok((key, built)) = done.recv() else {
                // The thread is gone, panicked. What it did not build gets
                // built where it is needed instead.
                self.pending.clear();
                return;
            };
            self.pending.remove(&key);
            each(key, built);
        }
    }

    /// Whether `key` is still being built.
    pub fn is_pending(&self, key: &K) -> bool {
        self.pending.contains(key)
    }

    pub fn is_done(&self) -> bool {
        self.pending.is_empty()
    }
}

/// A [`wgpu::PipelineCache`] kept in a file, so that the driver compiles a
/// pipeline once and not on every start. Only some backends have one
/// (Vulkan), and only on a device made with
/// [`wgpu::Features::PIPELINE_CACHE`].
#[derive(Clone)]
pub struct PipelineCache {
    cache: wgpu::PipelineCache,
    path: Arc<PathBuf>,
    /// What the file holds, by [`fingerprint`]: saving the same again
    /// would only write it once more.
    on_disk: Arc<Mutex<Option<u64>>>,
}

/// Length and hash of what a cache holds, to tell whether it changed.
fn fingerprint(data: &[u8]) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(data)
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
        let on_disk = Arc::new(Mutex::new(data.as_deref().map(fingerprint)));
        Some(Self { cache, path: Arc::new(path), on_disk })
    }

    pub fn get(&self) -> &wgpu::PipelineCache {
        &self.cache
    }

    /// Writes the cache to its file, unless the file holds just that
    /// already. A file which is read meanwhile is either the old one or the
    /// new one, never half of it.
    pub fn save(&self) -> io::Result<()> {
        let Some(data) = self.cache.get_data() else {
            return Ok(());
        };
        // Nothing new was compiled: the driver hands back what it was given.
        let mut on_disk = self.on_disk.lock().unwrap();
        let new = fingerprint(&data);
        if *on_disk == Some(new) {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = self.path.with_extension("partial");
        std::fs::write(&temporary, data)?;
        std::fs::rename(&temporary, &*self.path)?;
        *on_disk = Some(new);
        Ok(())
    }

    /// [`PipelineCache::save`] which only says when it fails.
    pub(crate) fn save_or_warn(&self) {
        if let Err(error) = self.save() {
            eprintln!("oneiroi: the pipeline cache could not be saved to {}: {error}", self.path.display());
        }
    }
}
