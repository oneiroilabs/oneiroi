//! Bringing values to the device and back.

use std::ops::Range;

use oneiroi_core::store::{ContentKey, Store};

use super::GpuExecutor;

/// How many ranges are uploaded with a write of the queue each.
const FEW_WRITES: usize = 32;

impl GpuExecutor {
    /// The buffer which mirrors a page of the store, to draw a value from the page
    /// its handle names. Call [`GpuExecutor::sync`] first.
    pub fn page(&self, index: u32) -> Option<&wgpu::Buffer> {
        self.pages.get(index as usize)
    }

    /// Brings the buffers up to date with what the CPU wrote into the
    /// store, and hands over all work which was recorded. Kernels do this
    /// themselves, anything else which reads the buffers has to ask for it.
    pub fn sync(&mut self, store: &mut Store) {
        self.timed_upload(store);
        self.hand_over();
    }

    /// Brings the buffers up to date with the pages of the store.
    pub(super) fn timed_upload(&mut self, store: &mut Store) {
        let start = self.plan.phases.start();
        self.upload_untimed(store);
        self.plan.phases.since("upload", start);
    }

    fn upload_untimed(&mut self, store: &mut Store) {
        let dirty = store.take_dirty();
        for (index, page) in store.pages().enumerate() {
            if index == self.pages.len() {
                self.pages
                    .push(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Oneiroi Page"),
                        size: page.len() as u64 * 4,
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_DST
                            | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    }));
                self.plan.stats.buffers += 1;
                if let Some(bindless) = &mut self.bindless {
                    bindless.bind_group = None;
                }
            }
        }
        let pages: Vec<_> = store.pages().collect();
        if dirty.len() > FEW_WRITES {
            self.upload_packed(&pages, &dirty);
            return;
        }
        for (page, range) in dirty {
            let words = &pages[page as usize][range.start as usize..range.end as usize];
            // The write happens before anything which is handed over after
            // it, including what is recorded already. That is fine: it goes
            // to memory nothing recorded touches, since nothing in the
            // store is ever written twice.
            self.queue.write_buffer(
                &self.pages[page as usize],
                range.start as u64 * 4,
                bytemuck::cast_slice(words),
            );
        }
    }

    /// Uploads many ranges through one staging buffer: every write of the
    /// queue would allocate one of its own. Submitted right away, so like
    /// those it happens before what is handed over after it.
    fn upload_packed(&mut self, pages: &[&[u32]], dirty: &[(u32, Range<u32>)]) {
        let words = |(page, range): &(u32, Range<u32>)| {
            &pages[*page as usize][range.start as usize..range.end as usize]
        };
        let size: usize = dirty.iter().map(|part| words(part).len() * 4).sum();
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Upload"),
            size: size as u64,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut view = staging
                .slice(..)
                .get_mapped_range_mut()
                .expect("mapped at creation");
            let mut at = 0;
            for part in dirty {
                let bytes: &[u8] = bytemuck::cast_slice(words(part));
                view.slice(at..at + bytes.len()).copy_from_slice(bytes);
                encoder.copy_buffer_to_buffer(
                    &staging,
                    at as u64,
                    &self.pages[part.0 as usize],
                    part.1.start as u64 * 4,
                    bytes.len() as u64,
                );
                at += bytes.len();
            }
        }
        staging.unmap();
        self.queue.submit([encoder.finish()]);
    }

    pub(super) fn timed_download(&mut self, store: &mut Store, keys: &[ContentKey]) {
        let start = self.plan.phases.start();
        let submitted = self.plan.phases.get("submit");
        self.download_untimed(store, keys);
        // What was recorded is handed over first, which counts as submitting.
        let submitting = self.plan.phases.get("submit") - submitted;
        if let Some(start) = start {
            self.plan
                .phases
                .add("download", start.elapsed().saturating_sub(submitting));
        }
    }

    fn download_untimed(&mut self, store: &mut Store, keys: &[ContentKey]) {
        let remote: Vec<_> = keys
            .iter()
            .filter(|key| !store.is_resident(**key))
            .filter_map(|key| Some((*key, store.get(*key)?)))
            .collect();
        let size: u64 = remote.iter().map(|(_, handle)| handle.len as u64 * 4).sum();
        if size == 0 {
            return;
        }

        // What is to be read may not even be computed yet.
        self.hand_over();
        if self
            .readback
            .as_ref()
            .is_none_or(|readback| readback.size() < size)
        {
            self.readback = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Readback"),
                size: size.next_power_of_two(),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
            self.plan.stats.buffers += 1;
        }
        let readback = self.readback.as_ref().unwrap();

        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut offset = 0;
        for (_, handle) in &remote {
            let bytes = handle.len as u64 * 4;
            let page = &self.pages[handle.page as usize];
            encoder.copy_buffer_to_buffer(page, handle.offset as u64 * 4, readback, offset, bytes);
            offset += bytes;
        }
        self.queue.submit([encoder.finish()]);
        self.plan.stats.submits += 1;

        readback.map_async(wgpu::MapMode::Read, ..size, |result| {
            result.expect("the readback buffer is only used here")
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive while its executor is");
        {
            let bytes = readback
                .get_mapped_range(..size)
                .expect("the buffer was mapped right above");
            // Mapped memory is only as aligned as the driver placed the
            // buffer: copied where that is less than a word needs.
            let copied: Vec<u32>;
            let words: &[u32] = match bytemuck::try_cast_slice(&bytes) {
                Ok(words) => words,
                Err(_) => {
                    copied = bytemuck::pod_collect_to_vec(&bytes);
                    &copied
                }
            };

            let mut offset = 0;
            for (key, handle) in &remote {
                store.fill(*key, &words[offset..offset + handle.len as usize]);
                offset += handle.len as usize;
                self.plan.stats.downloads += 1;
            }
        }
        readback.unmap();
    }
}
