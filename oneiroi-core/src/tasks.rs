//! Where the CPU kernels of nodes run: on the thread which asked for them,
//! or split up over a pool of threads which whoever embeds oneiroi hands
//! over.
//!
//! Inside an engine every core is spoken for by the engine. A kernel which
//! spreads over all of them on its own competes with the engine's work and
//! waits for the slowest of its parts, so by default nothing is split:
//! [`Inline`] runs every kernel on the calling thread, which also keeps
//! what the node before it wrote in that core's caches. A host which has
//! cores to spare, or a pool of its own, gives a [`TaskPool`] instead.

/// Runs a number of tasks, possibly at the same time, and returns once all
/// of them are done. A kernel asks for [`TaskPool::threads`] tasks or
/// fewer, each of which takes parts of the work until none are left, so a
/// pool needs no queue of its own for them.
pub trait TaskPool: Send + Sync {
    /// How many tasks can run at the same time, the calling thread
    /// included. One means splitting up work gains nothing.
    fn threads(&self) -> usize;

    /// Calls `task` with every number below `tasks`, in any order and on
    /// any thread, and returns once every call returned.
    fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync));
}

/// Every task on the calling thread, one after the other.
#[derive(Debug, Default, Clone, Copy)]
pub struct Inline;

impl TaskPool for Inline {
    fn threads(&self) -> usize {
        1
    }

    fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync)) {
        (0..tasks).for_each(task);
    }
}

/// The tasks on a rayon pool of oneiroi's own, never on the global one:
/// for an application which oneiroi has to itself, like the editor.
#[cfg(feature = "rayon")]
pub struct RayonPool(rayon::ThreadPool);

#[cfg(feature = "rayon")]
impl RayonPool {
    /// A pool of `threads` threads, or one per core for `None`.
    pub fn new(threads: Option<usize>) -> Self {
        Self(
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads.unwrap_or(0))
                .thread_name(|index| format!("oneiroi-{index}"))
                .build()
                .expect("a thread pool can be made"),
        )
    }
}

#[cfg(feature = "rayon")]
impl TaskPool for RayonPool {
    fn threads(&self) -> usize {
        self.0.current_num_threads()
    }

    /// The first task runs on the calling thread, which would otherwise
    /// only wait.
    fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync)) {
        if tasks == 0 {
            return;
        }
        self.0.in_place_scope(|scope| {
            for index in 1..tasks {
                scope.spawn(move |_| task(index));
            }
            task(0);
        });
    }
}
