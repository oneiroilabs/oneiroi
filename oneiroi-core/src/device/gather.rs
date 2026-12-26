//! Putting ranges of values together on the device.

use crate::{
    compute::{CALL_WINDOW, GATHER_CALL_WORDS},
    cost::{Batch, Processor},
    engine::GatherRange,
    store::{ContentKey, Store},
};

use super::{Device, Dispatch, Runs};

/// Copies the ranges together on the device. Nothing is brought over. Joins
/// one after the other share a dispatch, where that is done sooner.
pub fn gather(
    device: &mut impl Device,
    store: &mut Store,
    ranges: &[GatherRange],
    output: ContentKey,
) {
    let locations: Vec<_> = ranges
        .iter()
        .filter_map(|range| Some((range, store.get(range.key)?)))
        .collect();
    let len: u32 = locations.iter().map(|(range, _)| range.len).sum();
    if len == 0 {
        store.insert(output, &[]);
        return;
    }
    let work = Batch {
        words_in: len.into(),
        words_out: len.into(),
        // A word is copied in far less than a nanosecond.
        nanos: u64::from(len) / 4,
        dispatches: 1,
        submitted: device.records() || !device.plan().level.is_empty(),
        ..Batch::default()
    };
    let on_cpu = device
        .plan()
        .cpu_may(store, ranges.iter().map(|range| range.key))
        && device.plan().prices.processor(&work) == Processor::Cpu;
    let target = (!on_cpu).then(|| store.reserve(output, len));
    // Values the CPU made are only in the store so far.
    device.upload(store);

    let reachable = target.is_some_and(|target| device.reachable(&target))
        && locations
            .iter()
            .all(|(_, location)| device.reachable(location));
    if !reachable {
        let keys: Vec<_> = ranges.iter().map(|range| range.key).collect();
        device.bring_back(store, &keys);
        let mut words = Vec::with_capacity(len as usize);
        for (range, location) in &locations {
            let from = &store.words(*location)[range.start as usize..][..range.len as usize];
            words.extend(from.iter().map(|word| range.rebase(*word)));
        }
        store.insert(output, &words);
        return;
    }

    // A range longer than one dispatch can reach is copied in several.
    let max_groups = device.limits().groups;
    let longest = max_groups * 64;
    let mut calls = Vec::new();
    let target = target.expect("reachable only with a place");
    let mut offset = target.offset;
    for (range, location) in locations.iter().filter(|(range, _)| range.len > 0) {
        let mut start = 0;
        while start < range.len {
            let len = (range.len - start).min(longest);
            calls.push([
                location.page,
                location.offset + range.start + start,
                len,
                target.page,
                offset,
                range.add,
                range.clamp,
            ]);
            offset += len;
            start += len;
        }
    }
    let max_rows = (CALL_WINDOW as usize / GATHER_CALL_WORDS).min(max_groups as usize);
    let plan = device.plan_mut();
    let worth = plan.prices.workgroups_per_dispatch();
    let level = &mut plan.level;
    for chunk in calls.chunks(max_rows) {
        let longest = chunk.iter().map(|call| call[2]).max().unwrap_or(0);
        let groups = (longest.div_ceil(64), chunk.len() as u32);
        let start = level.calls.len() as u32;
        level.calls.extend(chunk.iter().flatten());
        let end = level.calls.len() as u32;
        if let Some(last) = level.dispatches.last_mut()
            && matches!(last.runs, Runs::Gather)
            && let Some(both) = together(last.groups, groups, worth)
            && both.1 as usize <= max_rows
        {
            debug_assert_eq!(
                last.calls.end, start,
                "calls are in the order of dispatches"
            );
            last.calls.end = end;
            last.groups = both;
            continue;
        }
        level.dispatches.push(Dispatch {
            round: 0,
            runs: Runs::Gather,
            calls: start..end,
            groups,
        });
    }
    // Recorded with the other joins, in one pass, before the first work which
    // reads them: they do not overlap and only read what is made.
}

/// The workgroups of one dispatch for the calls of two, each as many for a
/// call as calls. `None` if it starts more than `worth` for nothing, which
/// take longer than another dispatch.
fn together(a: (u32, u32), b: (u32, u32), worth: u64) -> Option<(u32, u32)> {
    let started = |(width, calls): (u32, u32)| u64::from(width) * u64::from(calls);
    let both = (a.0.max(b.0), a.1 + b.1);
    (started(both) - started(a) - started(b) <= worth).then_some(both)
}

#[cfg(test)]
mod tests {
    use super::together;

    #[test]
    fn joins_share_a_dispatch_unless_much_is_started_for_nothing() {
        assert_eq!(together((1, 2), (3, 2), 16), Some((3, 4)));
        // 99 more for each of the two short ones.
        assert_eq!(together((1, 2), (100, 1), 198), Some((100, 3)));
        assert_eq!(together((1, 2), (100, 1), 197), None);
        assert_eq!(together((100, 1), (1, 2), 197), None);
    }
}
