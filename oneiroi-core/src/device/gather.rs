//! Putting ranges of values together on the device.

use crate::{
    compute::{CALL_WINDOW, GATHER_CALL_WORDS},
    cost::{Batch, Place},
    engine::GatherRange,
    store::{ContentKey, Store},
};

use super::{Device, Dispatch, Runs};

/// Copies the ranges together on the device. Nothing is brought over.
pub fn gather(
    device: &mut impl Device,
    store: &mut Store,
    ranges: &[GatherRange],
    output: ContentKey,
) {
    let handles: Vec<_> = ranges
        .iter()
        .filter_map(|range| Some((range, store.get(range.key)?)))
        .collect();
    let len: u32 = handles.iter().map(|(range, _)| range.len).sum();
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
        && device.plan().prices.place(&work) == Place::Cpu;
    let target = (!on_cpu).then(|| store.reserve(output, len));
    // Values the CPU made are only in the store so far.
    device.upload(store);

    let reachable = target.is_some_and(|target| device.reachable(&target))
        && handles.iter().all(|(_, handle)| device.reachable(handle));
    if !reachable {
        let keys: Vec<_> = ranges.iter().map(|range| range.key).collect();
        device.bring_back(store, &keys);
        let mut words = Vec::with_capacity(len as usize);
        for (range, handle) in &handles {
            let from = &store.words(*handle)[range.start as usize..][..range.len as usize];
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
    for (range, handle) in handles.iter().filter(|(range, _)| range.len > 0) {
        let mut start = 0;
        while start < range.len {
            let len = (range.len - start).min(longest);
            calls.push([
                handle.page,
                handle.offset + range.start + start,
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
    let level = &mut device.plan_mut().level;
    // PROBE: joins share a dispatch where little room is started for nothing.
    if super::levels::merge_gathers() && calls.len() <= max_rows {
        let longest = calls
            .iter()
            .map(|call| call[2])
            .max()
            .unwrap_or(0)
            .div_ceil(64);
        if let Some(last) = level.dispatches.last_mut()
            && matches!(last.runs, Runs::Gather)
            && last.calls.end as usize == level.calls.len()
            && last.groups.1 as usize + calls.len() <= max_rows
            && u64::from(last.groups.0.abs_diff(longest)) * u64::from(last.groups.1) <= 16384
        {
            level.calls.extend(calls.iter().flatten());
            last.calls.end = level.calls.len() as u32;
            last.groups = (
                last.groups.0.max(longest),
                last.groups.1 + calls.len() as u32,
            );
            return;
        }
    }
    for chunk in calls.chunks(max_rows) {
        if super::levels::log() {
            eprintln!("DISPATCH gather {}", chunk.len());
        }
        let longest = chunk.iter().map(|call| call[2]).max().unwrap_or(0);
        let start = level.calls.len() as u32;
        level.calls.extend(chunk.iter().flatten());
        level.dispatches.push(Dispatch {
            step: 0,
            runs: Runs::Gather,
            calls: start..level.calls.len() as u32,
            groups: (longest.div_ceil(64), chunk.len() as u32),
        });
    }
    // Recorded with the other joins, in one pass, before the first work which
    // reads them: they do not overlap and only read what is made.
}
