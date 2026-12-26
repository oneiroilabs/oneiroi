//! Bringing values to the device and back.

use std::ops::Range;

use oneiroi_core::store::{ContentKey, Location, Store};

use super::GpuExecutor;

/// How many ranges are uploaded with a write of the queue each.
const FEW_WRITES: usize = 32;

/// `parts` in runs of at most `most` bytes, which `bytes` says of each. One which
/// has more is on its own.
pub(super) fn fitting<T>(
    parts: &[T],
    most: u64,
    bytes: impl Fn(&T) -> u64,
) -> impl Iterator<Item = &[T]> {
    let mut rest = parts;
    std::iter::from_fn(move || {
        let mut sum = 0;
        let fits = rest.iter().take_while(|part| {
            sum += bytes(part);
            sum <= most
        });
        let (run, after) = rest.split_at(fits.count().max(1).min(rest.len()));
        rest = after;
        (!run.is_empty()).then_some(run)
    })
}

impl GpuExecutor {
    /// The buffer which mirrors a page of the store, to draw a value from the page
    /// its location names. Call [`GpuExecutor::sync`] first. `None` for a page larger
    /// than any buffer of the device.
    pub fn page(&self, index: u32) -> Option<&wgpu::Buffer> {
        let page = self.pages.get(index as usize)?;
        (page.usage().contains(wgpu::BufferUsages::STORAGE)).then_some(page)
    }

    /// Whether a page was mirrored at all, even if it is too large for a buffer.
    pub fn has_page(&self, index: u32) -> bool {
        (index as usize) < self.pages.len()
    }

    /// Like [`GpuExecutor::page`], but `None` as well for a page which can't be bound as a whole.
    pub fn whole_page(&self, index: u32) -> Option<&wgpu::Buffer> {
        let most = self.limits.max_storage_buffer_binding_size;
        self.page(index).filter(|page| page.size() <= most)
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
        let mut dirty = store.take_dirty();
        for (index, page) in store.pages().enumerate() {
            if index == self.pages.len() {
                let size = page.len() as u64 * 4;
                let copied = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
                // One which is too large leaves an empty buffer in its place: what is
                // in it stays on the CPU.
                let (size, usage) = match size <= self.limits.max_buffer_size {
                    true => (size, copied | wgpu::BufferUsages::STORAGE),
                    false => (0, copied),
                };
                self.pages
                    .push(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Oneiroi Page"),
                        size,
                        usage,
                        mapped_at_creation: false,
                    }));
                self.plan.stats.buffers += 1;
                if let Some(bindless) = &mut self.bindless {
                    bindless.bind_group = None;
                }
            }
        }
        let pages: Vec<_> = store.pages().collect();
        dirty.retain(|(page, _)| self.page(*page).is_some());
        if dirty.len() > FEW_WRITES {
            let bytes = |(_, range): &(u32, Range<u32>)| range.len() as u64 * 4;
            for dirty in fitting(&dirty, self.limits.max_buffer_size, bytes) {
                self.upload_packed(&pages, dirty);
            }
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
        if remote.iter().all(|(_, location)| location.len == 0) {
            return;
        }

        // What is to be read may not even be computed yet.
        self.hand_over();
        let bytes = |(_, location): &(ContentKey, Location)| location.len as u64 * 4;
        for remote in fitting(&remote, self.limits.max_buffer_size, bytes) {
            self.read_back(store, remote);
        }
    }

    /// Waits for `remote`, which fit into one buffer together.
    fn read_back(&mut self, store: &mut Store, remote: &[(ContentKey, Location)]) {
        let size: u64 = remote
            .iter()
            .map(|(_, location)| location.len as u64 * 4)
            .sum();
        if size == 0 {
            return;
        }
        if self
            .readback
            .as_ref()
            .is_none_or(|readback| readback.size() < size)
        {
            self.readback = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Readback"),
                size: size.next_power_of_two().min(self.limits.max_buffer_size),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
            self.plan.stats.buffers += 1;
        }
        let readback = self.readback.as_ref().unwrap();

        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut offset = 0;
        for (_, location) in remote {
            let bytes = location.len as u64 * 4;
            let page = &self.pages[location.page as usize];
            encoder.copy_buffer_to_buffer(
                page,
                location.offset as u64 * 4,
                readback,
                offset,
                bytes,
            );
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
            for (key, location) in remote {
                store.fill(*key, &words[offset..offset + location.len as usize]);
                offset += location.len as usize;
                self.plan.stats.downloads += 1;
            }
        }
        readback.unmap();
    }
}
