//! Work of a kernel split up over the [`TaskPool`] of its call.
//!
//! Splitting hands work to other threads and waits for the slowest of
//! them, which costs tens of microseconds and competes with whatever else
//! the host runs. So work is only split when every chunk is worth far more
//! than that, by an estimate of what an element costs, and never into more
//! chunks than the pool has threads. With [`Inline`](oneiroi_core::tasks::Inline)
//! nothing is split, and a kernel runs as one plain loop on the thread
//! which asked for it.
//!
//! Chunks are always cut along whole items and made the same way as on
//! their own, so the result does not depend on how many threads there are.

use std::{
    ops::Range,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use oneiroi_core::tasks::TaskPool;

/// How long a chunk has to take at least, in nanoseconds, to be worth
/// handing to another thread.
const CHUNK_NANOS: usize = 200_000;

/// About how long an element takes, in nanoseconds on a desktop core, to
/// tell how many chunks the work is worth.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cost {
    /// Writing out an element after a few multiplications, like the row
    /// of a copy.
    Write = 8,
    /// Moving an element somewhere else, like placing a point or a segment.
    Place = 25,
    /// Finding a frame along a curve or a point on a patch.
    Evaluate = 150,
    /// Turning a control point into a segment, measuring its length on the
    /// way.
    Measure = 1500,
}

impl Cost {
    const fn nanos(self) -> usize {
        self as u32 as usize
    }
}

/// How many chunks every thread gets at most. More chunks than threads even
/// out chunks which take longer than others, and threads which start late
/// because the host keeps them busy: whoever is there takes the next chunk.
const CHUNKS_PER_THREAD: usize = 4;

/// How many chunks `items`, which are `elements` of `cost` all together,
/// are cut into on `tasks`: one unless every chunk is worth a thread.
pub(crate) fn chunks(tasks: &dyn TaskPool, items: usize, elements: usize, cost: Cost) -> usize {
    let nanos = elements.saturating_mul(cost.nanos());
    match tasks.threads() {
        0 | 1 => 1,
        threads => (nanos / CHUNK_NANOS)
            .min(threads * CHUNKS_PER_THREAD)
            .min(items)
            .max(1),
    }
}

/// `0..items` cut into `chunks` ranges of as many items each, give or take one.
pub(crate) fn even(items: usize, chunks: usize) -> Vec<Range<usize>> {
    let chunks = chunks.clamp(1, items.max(1));
    (0..chunks)
        .map(|chunk| items * chunk / chunks..items * (chunk + 1) / chunks)
        .collect()
}

/// The items whose elements start at `offsets`, the last one where the
/// last item ends, cut into `chunks` ranges of whole items with about as many
/// elements each.
pub(crate) fn balanced(offsets: &[u32], chunks: usize) -> Vec<Range<usize>> {
    let items = offsets.len().saturating_sub(1);
    let chunks = chunks.clamp(1, items.max(1));
    let total = offsets.last().copied().unwrap_or(0) as u64;
    let mut ranges = Vec::with_capacity(chunks);
    let mut start = 0;
    for chunk in 1..chunks {
        let goal = (total * chunk as u64 / chunks as u64) as u32;
        let end = offsets[start..items].partition_point(|offset| *offset < goal) + start;
        ranges.push(start..end);
        start = end;
    }
    ranges.push(start..items);
    ranges
}

/// `values` cut into consecutive chunks of `lens` elements each.
pub(crate) fn cut<T>(mut values: &mut [T], lens: impl IntoIterator<Item = usize>) -> Vec<&mut [T]> {
    lens.into_iter()
        .map(|len| {
            let (chunk, rest) = std::mem::take(&mut values).split_at_mut(len);
            values = rest;
            chunk
        })
        .collect()
}

/// What `each` makes of every one of `chunks`, in their order, the chunks on
/// `tasks`. A single chunk is made right here. Every task takes the next
/// chunk which nobody took yet, until there are none, so the calling thread
/// does all of them itself when the others never get to start.
pub(crate) fn run<P: Send, R: Send>(
    tasks: &dyn TaskPool,
    chunks: Vec<P>,
    each: impl Fn(P) -> R + Sync,
) -> Vec<R> {
    if chunks.len() <= 1 {
        return chunks.into_iter().map(each).collect();
    }
    // Every task takes its own chunk and leaves its own result: the locks
    // are never waited for.
    let slots: Vec<Mutex<(Option<P>, Option<R>)>> = chunks
        .into_iter()
        .map(|chunk| Mutex::new((Some(chunk), None)))
        .collect();
    let lock = |index: usize| {
        slots[index]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    let next = AtomicUsize::new(0);
    let workers = slots.len().min(tasks.threads()).max(1);
    tasks.run(workers, &|_| {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= slots.len() {
                break;
            }
            let chunk = lock(index).0.take().expect("every chunk is taken once");
            let made = each(chunk);
            lock(index).1 = Some(made);
        }
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .1
                .expect("every task ran")
        })
        .collect()
}

/// What `make` makes of every group, all of it in the order of the groups,
/// and the offsets where each group starts in it. Making a group costs
/// `elements` of it times `cost`.
pub(crate) fn per_group<T: Send>(
    tasks: &dyn TaskPool,
    groups: Vec<Range<usize>>,
    cost: Cost,
    elements: impl Fn(&Range<usize>) -> usize,
    make: impl Fn(usize, Range<usize>) -> Vec<T> + Sync,
) -> (Vec<T>, Vec<u32>) {
    let mut ends = Vec::with_capacity(groups.len() + 1);
    ends.push(0u32);
    for range in &groups {
        ends.push(ends[ends.len() - 1].saturating_add(elements(range) as u32));
    }
    let elements = ends[groups.len()] as usize;
    let ranges = balanced(&ends, chunks(tasks, groups.len(), elements, cost));
    let made = run(tasks, ranges, |run| {
        let mut all = Vec::new();
        let mut lens = Vec::with_capacity(run.len());
        for group in run {
            let before = all.len();
            all.extend(make(group, groups[group].clone()));
            lens.push((all.len() - before) as u32);
        }
        (all, lens)
    });
    let mut offsets = Vec::with_capacity(groups.len() + 1);
    offsets.push(0);
    let mut chunks = made.into_iter();
    let Some((mut all, lens)) = chunks.next() else {
        return (Vec::new(), offsets);
    };
    let mut push = |lens: Vec<u32>| {
        for len in lens {
            offsets.push(offsets[offsets.len() - 1] + len);
        }
    };
    push(lens);
    for (values, lens) in chunks {
        all.extend(values);
        push(lens);
    }
    (all, offsets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneiroi_core::tasks::Inline;

    /// Four threads, which run the tasks one after the other in reverse,
    /// so that order mistakes show.
    struct Backwards;

    impl TaskPool for Backwards {
        fn threads(&self) -> usize {
            4
        }

        fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync)) {
            (0..tasks).rev().for_each(task);
        }
    }

    #[test]
    fn inline_never_splits() {
        assert_eq!(chunks(&Inline, 1 << 20, 1 << 30, Cost::Evaluate), 1);
    }

    #[test]
    fn small_work_is_not_split() {
        // 10000 copy rows took 77 µs on one core: not worth a thread.
        assert_eq!(chunks(&Backwards, 10_000, 10_000, Cost::Write), 1);
        // 20 chunks' worth, but no more than 4 a thread.
        assert_eq!(chunks(&Backwards, 1 << 20, 500_000, Cost::Write), 16);
        assert_eq!(chunks(&Backwards, 1 << 20, 50_000, Cost::Write), 2);
        assert_eq!(chunks(&Backwards, 2, 1 << 20, Cost::Evaluate), 2);
    }

    #[test]
    fn balanced_runs_cover_every_item_once() {
        let offsets = [0, 10, 10, 11, 40, 41, 42, 80];
        for chunks in 1..10 {
            let ranges = balanced(&offsets, chunks);
            assert_eq!(ranges.first().unwrap().start, 0);
            assert_eq!(ranges.last().unwrap().end, 7);
            for pair in ranges.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
        }
        // The heavy items end up in chunks of their own.
        assert_eq!(balanced(&offsets, 2), vec![0..4, 4..7]);
    }

    #[test]
    fn even_runs_cover_every_item_once() {
        assert_eq!(even(10, 3), vec![0..3, 3..6, 6..10]);
        assert_eq!(even(2, 5), vec![0..1, 1..2]);
        assert_eq!(even(0, 4), vec![0..0]);
    }

    #[test]
    fn per_group_is_the_same_on_any_pool() {
        // Groups of uneven length, some empty, enough to be split up.
        let groups: Vec<_> = (0..50usize)
            .map(|group| group * 400..group * 400 + (group % 5) * 100)
            .collect();
        let elements = groups.iter().map(ExactSizeIterator::len).sum();
        assert_eq!(
            chunks(&Backwards, groups.len(), elements, Cost::Evaluate),
            7
        );
        let make = |group: usize, range: Range<usize>| {
            range
                .map(|index| (group * 100_000 + index) as u32)
                .collect()
        };
        let inline = per_group(&Inline, groups.clone(), Cost::Evaluate, Range::len, make);
        let split = per_group(&Backwards, groups, Cost::Evaluate, Range::len, make);
        assert_eq!(inline.1.len(), 51);
        assert_eq!(inline, split);
    }

    #[test]
    fn run_keeps_the_order_of_the_parts() {
        let made = run(&Backwards, vec![1, 2, 3, 4], |chunk| chunk * 10);
        assert_eq!(made, vec![10, 20, 30, 40]);
    }
}
