//! Putting ranges of values together on the device.

use oneiroi_core::{
    cost::{Batch, Place},
    engine::{Executor, GatherRange},
    shader::{CALL_WINDOW, GATHER_CALL_WORDS},
    store::{ContentKey, Store},
};

use super::{GpuExecutor, record::Dispatch};

impl GpuExecutor {
    /// Copies the ranges together on the device. Nothing is brought over.
    pub(super) fn gather_on_device(
        &mut self,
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
            submitted: self.submits_anyway(),
            ..Batch::default()
        };
        let on_cpu = self.cpu_may(store, ranges.iter().map(|range| range.key))
            && self.prices.place(&work) == Place::Cpu;
        let target = (!on_cpu).then(|| store.reserve(output, len));
        // Values the CPU made are only in the store so far.
        self.upload(store);

        let reachable = self.bindless.is_some()
            && target.is_some_and(|target| self.reachable(&target))
            && handles.iter().all(|(_, handle)| self.reachable(handle));
        if !reachable {
            let keys: Vec<_> = ranges.iter().map(|range| range.key).collect();
            self.download(store, &keys);
            let mut words = Vec::with_capacity(len as usize);
            for (range, handle) in &handles {
                let from = &store.words(*handle)[range.start as usize..][..range.len as usize];
                words.extend(from.iter().map(|word| range.rebase(*word)));
            }
            store.insert(output, &words);
            return;
        }

        // A range longer than one dispatch can reach is copied in several.
        let max_groups = self.limits.max_compute_workgroups_per_dimension;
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
        let pipeline = self.bindless.as_ref().unwrap().gather.clone();
        let max_rows = (CALL_WINDOW as usize / GATHER_CALL_WORDS).min(max_groups as usize);
        let mut level = std::mem::take(&mut self.level);
        for chunk in calls.chunks(max_rows) {
            let longest = chunk.iter().map(|call| call[2]).max().unwrap_or(0);
            let start = level.calls.len() as u32;
            level.calls.extend(chunk.iter().flatten());
            level.dispatches.push(Dispatch {
                step: 0,
                label: "Oneiroi Gather",
                pipeline: pipeline.clone(),
                calls: start..level.calls.len() as u32,
                groups: (longest.div_ceil(64), chunk.len() as u32),
            });
        }
        self.level = level;
        // Recorded with the other joins, in one pass, before the first work which
        // reads them: they do not overlap and only read what is made.
    }
}
