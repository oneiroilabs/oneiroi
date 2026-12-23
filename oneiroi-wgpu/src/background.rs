//! Pipelines compiled on a thread of their own, so that nothing waits for
//! the compiler of a driver while a frame is due.
//!
//! The set of pipelines is known up front: one per kernel of every node and
//! a few per type which can be drawn, all of them in the registry. Compiling
//! them as soon as there is a device means a graph which is loaded later
//! finds them ready. Until one is, the CPU runs the node or a simpler shader
//! draws the value.

use std::{
    collections::{HashSet, VecDeque},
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
    /// In a mutex only to make this `Sync`. It is only reached through `&mut self`,
    /// which never waits for the lock.
    done: Mutex<Receiver<(K, T)>>,
    pending: HashSet<K>,
    /// What the thread has not started on yet, in the order it takes them.
    queue: Arc<Mutex<Queue<K>>>,
}

struct Queue<K> {
    keys: VecDeque<K>,
    /// Whether the thread found nothing left and is gone.
    closed: bool,
}

impl<K, T> Background<K, T>
where
    K: Eq + Hash + Clone + Send + 'static,
    T: Send + 'static,
{
    /// Builds what every one of `keys` stands for, in that order unless
    /// [`Background::hurry`] moves one ahead, then calls `finished`. After
    /// each it calls `sent`, when [`Background::receive`] already gets it.
    pub fn spawn(
        name: &str,
        keys: Vec<K>,
        build: impl Fn(&K) -> T + Send + 'static,
        sent: impl Fn() + Send + 'static,
        finished: impl FnOnce() + Send + 'static,
    ) -> Self {
        let (send, done) = mpsc::channel();
        let pending = keys.iter().cloned().collect();
        let queue = Arc::new(Mutex::new(Queue {
            keys: VecDeque::from(keys),
            closed: false,
        }));
        let taken = queue.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    // Not locked while building, so a key can be hurried
                    // meanwhile.
                    let next = {
                        let mut queue = taken
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let next = queue.keys.pop_front();
                        // Closed under the same lock, so that nothing is pushed after the thread
                        // looked for the last time.
                        queue.closed = next.is_none();
                        next
                    };
                    let Some(key) = next else {
                        break;
                    };
                    let built = build(&key);
                    // The receiver is gone, so there is nothing left to build for.
                    if send.send((key, built)).is_err() {
                        return;
                    }
                    sent();
                }
                finished();
            })
            .expect("a thread can be started");
        Self {
            done: Mutex::new(done),
            pending,
            queue,
        }
    }

    /// Builds `key` next, once what is being built right now is done, if
    /// it was not started yet. For what is needed on screen, which would
    /// otherwise wait for everything ahead of it in the order of
    /// [`Background::spawn`].
    pub fn hurry(&self, key: &K) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = queue.keys.iter().position(|queued| queued == key)
            && index > 0
            && let Some(key) = queue.keys.remove(index)
        {
            queue.keys.push_front(key);
        }
    }

    /// Builds `key` as well, after everything before it, unless the thread
    /// is gone already because it had built everything: then it is handed
    /// back, for a new [`Background`].
    pub fn push(&mut self, key: K) -> Result<(), K> {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.closed {
            return Err(key);
        }
        self.pending.insert(key.clone());
        queue.keys.push_back(key);
        Ok(())
    }

    /// Hands what was built since the last call to `each`, without waiting.
    pub fn receive(&mut self, mut each: impl FnMut(K, T)) {
        let done = self
            .done
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while let Ok((key, built)) = done.try_recv() {
            self.pending.remove(&key);
            each(key, built);
        }
    }

    /// Hands everything which is still being built to `each`, waiting for it.
    pub fn wait(&mut self, mut each: impl FnMut(K, T)) {
        let done = self
            .done
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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

#[cfg(test)]
mod test {
    use super::*;
    use std::sync::mpsc;

    /// What is hurried is built right after what was being built, ahead of
    /// everything else, and the rest keeps its order.
    #[test]
    fn a_hurried_key_is_built_next() {
        let (started, wait_started) = mpsc::channel();
        let (go, wait_go) = mpsc::channel::<()>();
        let wait_go = Mutex::new(wait_go);
        let mut background = Background::spawn(
            "test",
            (0..6).collect(),
            move |key: &u32| {
                if *key == 0 {
                    // Holds the thread on the first key until the test
                    // has hurried the others.
                    started.send(()).unwrap();
                    wait_go.lock().unwrap().recv().unwrap();
                }
                *key
            },
            || {},
            || {},
        );
        wait_started.recv().unwrap();
        // Already being built: changes nothing.
        background.hurry(&0);
        background.hurry(&4);
        background.hurry(&5);
        // Not one of the keys: changes nothing.
        background.hurry(&9);
        go.send(()).unwrap();
        let mut order = Vec::new();
        background.wait(|key, built| {
            assert_eq!(key, built);
            order.push(key);
        });
        assert_eq!(order, [0, 5, 4, 1, 2, 3]);
        assert!(background.is_done());
    }
}
