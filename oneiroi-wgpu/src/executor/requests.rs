//! Bringing values back without waiting for the device.

use std::sync::{Arc, OnceLock};

use oneiroi_core::store::{ContentKey, KeySet, Location, Store};

use super::{GpuExecutor, transfer::fitting};

/// Values on their way back from the device, copied together.
pub(super) struct Request {
    buffer: wgpu::Buffer,
    /// The values in `buffer`, one after the other.
    values: Vec<(ContentKey, Location)>,
    /// Whether `buffer` could be mapped, set by the device once it was
    /// tried.
    mapped: Arc<OnceLock<bool>>,
    /// Whether the copy was handed over, so that `buffer` is to be mapped.
    submitted: bool,
}

impl GpuExecutor {
    /// Asks for values only the device has, which
    /// [`receive`](GpuExecutor::receive) puts into the store some frames
    /// later. Never waits: the copies are handed over with the next work.
    pub fn request(&mut self, store: &Store, keys: &[ContentKey]) {
        let under_way = self.requests.iter().flat_map(|request| &request.values);
        let mut asked: KeySet = under_way.map(|(key, _)| *key).collect();
        let values: Vec<(ContentKey, Location)> = keys
            .iter()
            .filter(|&&key| !store.is_resident(key) && asked.insert(key))
            .filter_map(|&key| Some((key, store.get(key)?)))
            .collect();
        if values.iter().all(|(_, location)| location.len == 0) {
            return;
        }

        // What is asked for may be recorded, but not in a pass yet.
        self.record_level();
        self.end_pass();
        let bytes = |(_, location): &(ContentKey, Location)| location.len as u64 * 4;
        for values in fitting(&values, self.limits.max_buffer_size, bytes) {
            self.copy_requested(values.to_vec());
        }
    }

    /// Records the copy of `values`, which fit into one buffer together.
    fn copy_requested(&mut self, values: Vec<(ContentKey, Location)>) {
        let size: u64 = values
            .iter()
            .map(|(_, location)| location.len as u64 * 4)
            .sum();
        if size == 0 {
            return;
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Request"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.plan.stats.buffers += 1;
        let mut encoder = self.encoder.take().unwrap_or_else(|| self.new_encoder());
        let mut offset = 0;
        for (_, location) in &values {
            let bytes = location.len as u64 * 4;
            let page = &self.pages[location.page as usize];
            encoder.copy_buffer_to_buffer(page, location.offset as u64 * 4, &buffer, offset, bytes);
            offset += bytes;
        }
        self.encoder = Some(encoder);
        self.requests.push(Request {
            buffer,
            values,
            mapped: Arc::default(),
            submitted: false,
        });
    }

    /// Maps the buffers of the requests which were just submitted. A mapped buffer
    /// can not be copied into.
    pub(super) fn map_requests(&mut self) {
        for request in self.requests.iter_mut().filter(|r| !r.submitted) {
            let mapped = request.mapped.clone();
            request
                .buffer
                .map_async(wgpu::MapMode::Read, .., move |result| {
                    let _ = mapped.set(result.is_ok());
                });
            request.submitted = true;
        }
    }

    /// Puts what arrived of the values asked for into the store. The device
    /// calls back when anything is handed over to it, so this never polls.
    pub fn receive(&mut self, store: &mut Store) {
        let stats = &mut self.plan.stats;
        self.requests.retain(|request| {
            let Some(&mapped) = request.mapped.get() else {
                return true;
            };
            // One which failed is dropped, and can be asked for again.
            if mapped && let Ok(bytes) = request.buffer.get_mapped_range(..) {
                let words: Vec<u32> = bytemuck::pod_collect_to_vec(&bytes);
                let mut rest = &words[..];
                for (key, location) in &request.values {
                    let (value, after) = rest.split_at(location.len as usize);
                    // It may be evicted since.
                    store.fill(*key, value);
                    rest = after;
                    stats.downloads += 1;
                }
            }
            false
        });
    }
}
