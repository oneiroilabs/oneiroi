//! Putting pieces together on the device.

use oneiroi_core::{
    engine::{Executor, Piece},
    shader::{CALL_WINDOW, GATHER_CALL_WORDS},
    store::{ContentKey, Store},
};

use super::{GpuExecutor, record::Dispatch};

impl GpuExecutor {
    /// Copies the pieces together on the device. Nothing is brought over.
    pub(super) fn gather_on_device(
        &mut self,
        store: &mut Store,
        pieces: &[Piece],
        output: ContentKey,
    ) {
        let handles: Vec<_> = pieces
            .iter()
            .filter_map(|piece| Some((piece, store.get(piece.key)?)))
            .collect();
        let len: u32 = handles.iter().map(|(piece, _)| piece.len).sum();
        if len == 0 {
            store.insert(output, &[]);
            return;
        }
        let small = len as usize <= self.small_on_cpu
            && self.cpu_has(store, pieces.iter().map(|piece| piece.key));
        let target = (!small).then(|| store.reserve(output, len));
        // Values the CPU made are only in the store so far.
        self.upload(store);

        let reachable = self.bindless.is_some()
            && target.is_some_and(|target| self.reachable(&target))
            && handles.iter().all(|(_, handle)| self.reachable(handle));
        if !reachable {
            let keys: Vec<_> = pieces.iter().map(|piece| piece.key).collect();
            self.download(store, &keys);
            let mut words = Vec::with_capacity(len as usize);
            for (piece, handle) in &handles {
                let from = &store.words(*handle)[piece.start as usize..][..piece.len as usize];
                words.extend(from.iter().map(|word| piece.rebase(*word)));
            }
            store.insert(output, &words);
            return;
        }

        // A piece longer than one dispatch can reach is copied in parts.
        let max_groups = self.limits.max_compute_workgroups_per_dimension;
        let longest = max_groups * 64;
        let mut calls = Vec::new();
        let target = target.expect("reachable only with a place");
        let mut offset = target.offset;
        for (piece, handle) in handles.iter().filter(|(piece, _)| piece.len > 0) {
            let mut start = 0;
            while start < piece.len {
                let len = (piece.len - start).min(longest);
                calls.push([
                    handle.page,
                    handle.offset + piece.start + start,
                    len,
                    target.page,
                    offset,
                    piece.add,
                    piece.clamp,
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
        // Recorded with the other joins until whatever reads them comes,
        // in one pass: they do not overlap and only read what is made.
    }
}
