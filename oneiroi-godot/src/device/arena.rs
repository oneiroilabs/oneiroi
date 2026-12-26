//! The pages of the store, one after the other in one buffer.

use godot::prelude::*;
use oneiroi::store::{ContentKey, Store};

use super::GodotExecutor;

/// The most a buffer can have: Godot counts its bytes with 32 bits.
const MAX_WORDS: u64 = u32::MAX as u64 / 4;

#[derive(Default)]
pub(super) struct Arena {
    buffer: Option<Rid>,
    /// The words `buffer` has room for.
    words: u64,
    /// The word each page of the store starts at, `None` for one which there is no
    /// room for. Pages never move or change their size.
    starts: Vec<Option<u32>>,
    /// Where the next page starts.
    end: u64,
}

impl Arena {
    pub fn buffer(&self) -> Rid {
        self.buffer.unwrap_or(Rid::Invalid)
    }

    pub fn words(&self) -> u64 {
        self.words
    }

    pub fn start(&self, page: u32) -> Option<u32> {
        self.starts.get(page as usize).copied().flatten()
    }

    /// Whether kernels can reach `page`, or will once it was uploaded.
    pub fn reachable(&self, page: u32) -> bool {
        self.starts
            .get(page as usize)
            .is_none_or(|start| start.is_some())
    }
}

impl GodotExecutor {
    pub(super) fn upload_untimed(&mut self, store: &mut Store) {
        self.add_pages(store);
        let dirty = store.take_dirty();
        if dirty.is_empty() {
            return;
        }
        let pages: Vec<_> = store.pages().collect();
        let buffer = self.arena.buffer();
        for (page, range) in dirty {
            let Some(start) = self.arena.start(page) else {
                continue;
            };
            let words = &pages[page as usize][range.start as usize..range.end as usize];
            let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(words));
            // Godot puts it in front of the list which is recorded later. That is
            // fine: it goes to memory nothing recorded touches, since nothing
            // in the store is ever written twice.
            self.rd.buffer_update(
                buffer,
                (start + range.start) * 4,
                bytes.len() as u32,
                &bytes,
            );
        }
    }

    /// Makes room for the pages the store got since the last time.
    fn add_pages(&mut self, store: &Store) {
        let known = self.arena.starts.len();
        if store.pages().len() == known {
            return;
        }
        let used = self.arena.end;
        for page in store.pages().skip(known) {
            let end = self.arena.end + page.len() as u64;
            let fits = end <= MAX_WORDS;
            let start = fits.then_some(self.arena.end as u32);
            self.arena.starts.push(start);
            if fits {
                self.arena.end = end;
            }
        }
        if self.arena.end <= self.arena.words {
            return;
        }
        // Twice as much each time, so that all copies together stay below what is
        // in it in the end.
        let words = self.arena.end.max(self.arena.words * 2).min(MAX_WORDS);
        // What was recorded has the buffer it was recorded with.
        self.hand_over();
        let new = self.rd.storage_buffer_create((words * 4) as u32);
        if new.is_invalid() {
            godot_error!("oneiroi: no room for {} MiB on the device", words >> 18);
            for start in &mut self.arena.starts[known..] {
                *start = None;
            }
            self.arena.end = used;
            return;
        }
        self.plan.stats.buffers += 1;
        if let Some(old) = self.arena.buffer.replace(new) {
            if used > 0 {
                self.rd.buffer_copy(old, new, 0, 0, (used * 4) as u32);
            }
            self.rd.free_rid(old);
        }
        self.arena.words = words;
        self.recorded.forget_bindings();
    }

    /// Brings values only the device has into the store, and waits for them.
    pub(super) fn bring_back_now(&mut self, store: &mut Store, keys: &[ContentKey]) {
        let remote: Vec<_> = keys
            .iter()
            .filter(|key| !store.is_resident(**key))
            .filter_map(|key| Some((*key, store.get(*key)?)))
            .collect();
        if remote.is_empty() {
            return;
        }
        // What is to be read may not even be computed yet.
        self.hand_over();
        let start = self.plan.phases.start();
        for (key, location) in remote {
            let Some(place) = self.place(&location) else {
                continue;
            };
            if location.len == 0 {
                store.fill(key, &[]);
                continue;
            }
            let bytes = self
                .rd
                .buffer_get_data_ex(self.arena.buffer())
                .offset_bytes(place * 4)
                .size_bytes(location.len * 4)
                .done();
            store.fill(
                key,
                &bytemuck::pod_collect_to_vec::<u8, u32>(bytes.as_slice()),
            );
            self.plan.stats.downloads += 1;
        }
        self.plan.phases.since("download", start);
    }
}
