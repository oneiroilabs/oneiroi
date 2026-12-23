//! Things built on a thread of their own, such as pipelines, so that nothing
//! waits for the compiler of a driver while a frame is due.
//!
//! The set of pipelines is known up front: one per kernel of every node and
//! a few per type which can be drawn, all of them in the registry. Compiling
//! them as soon as there is a device means a graph which is loaded later
//! finds them ready. Until one is, the CPU runs the node or a simpler shader
//! draws the value.

use std::{
    collections::{HashSet, VecDeque},
    hash::Hash,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
};

/// What is being built on another thread, by a key each: `T` once a key
/// is done.
pub struct Background<K, T> {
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
