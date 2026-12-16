//! Work of a node which is split up by group, to run on every core.

use std::ops::Range;

use rayon::prelude::*;

/// How much work is worth splitting at least, counted in elements of about
/// the cost of placing a point. Splitting work hands it to other threads
/// and waits for them, which costs tens of microseconds: below this, one
/// thread is done sooner. Work which is not split runs on the thread which
/// asked for it, without any waiting.
const SPLIT: usize = 4096;

/// How many of `items` a thread is handed at least, for
/// [`IndexedParallelIterator::with_min_len`], when doing all of them is
/// `elements` of work: all of them when that is too little to split, else
/// as few as rayon likes.
pub(crate) fn min_len(items: usize, elements: usize) -> usize {
    match elements < SPLIT {
        true => items.max(1),
        false => 1,
    }
}

/// What `make` makes of every group, all of it in the order of the groups,
/// and the offsets where each group starts in it. The groups are made in
/// parallel, but each the same way as on its own, so the result does not
/// depend on how many threads there are.
pub(crate) fn per_group<T: Send>(
    groups: Vec<Range<usize>>,
    make: impl Fn(usize, Range<usize>) -> Vec<T> + Sync,
) -> (Vec<T>, Vec<u32>) {
    let elements = groups.iter().map(ExactSizeIterator::len).sum();
    let min_len = min_len(groups.len(), elements);
    let parts: Vec<Vec<T>> = groups
        .into_par_iter()
        .with_min_len(min_len)
        .enumerate()
        .map(|(group, range)| make(group, range))
        .collect();
    let mut offsets = Vec::with_capacity(parts.len() + 1);
    offsets.push(0);
    let mut all = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for part in parts {
        all.extend(part);
        offsets.push(all.len() as u32);
    }
    (all, offsets)
}

/// `values` cut where `offsets` say, into one part for each pair of them,
/// to write every part on its own core.
pub(crate) fn split_at_offsets<'a, T>(
    mut values: &'a mut [T],
    offsets: &[u32],
) -> Vec<&'a mut [T]> {
    let mut parts = Vec::with_capacity(offsets.len().saturating_sub(1));
    for pair in offsets.windows(2) {
        let (part, rest) = std::mem::take(&mut values).split_at_mut((pair[1] - pair[0]) as usize);
        parts.push(part);
        values = rest;
    }
    parts
}
