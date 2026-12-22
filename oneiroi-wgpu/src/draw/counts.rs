//! Bringing what the prepass counted back without waiting for it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::shader::{LOD_LOOKED, LOD_TRIANGLES, LOD_TURNED_AWAY};

use super::DrawStage;

/// Brings what the prepass of every view counted over from the device,
/// without waiting for it: what is read is what an earlier frame made. One
/// buffer for all views, mapped at most once at a time.
pub(super) struct Counts {
    /// [`COUNTED_WORDS`] for every view, by its index.
    pub(super) readback: wgpu::Buffer,
    /// Set by the device once `readback` can be read.
    ready: Arc<AtomicBool>,
    /// Set when a draw copied into `readback`, so the next frame maps it.
    pub(super) copied: AtomicBool,
    /// Whether `readback` is mapped or on its way, so it can not be used.
    pending: bool,
    /// The views which copy into `readback`, by their index.
    marked: Vec<bool>,
    /// What was last read, by the index of the view.
    last: Vec<Option<Counted>>,
}

/// What the prepass counted, see [`DrawStage::triangles`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counted {
    triangles: u32,
    turned_away: u32,
    looked: u32,
}

/// The words of the state from [`LOD_TRIANGLES`] to [`LOD_LOOKED`],
/// which [`Counts`] reads back.
pub(super) const COUNTED_WORDS: u64 = LOD_LOOKED - LOD_TRIANGLES + 1;

impl Counts {
    pub(super) fn new(device: &wgpu::Device, views: usize) -> Self {
        Self {
            readback: Self::readback(device, views),
            ready: Arc::new(AtomicBool::new(false)),
            copied: AtomicBool::new(false),
            pending: false,
            marked: Vec::new(),
            last: Vec::new(),
        }
    }

    fn readback(device: &wgpu::Device, views: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Counts Readback"),
            size: COUNTED_WORDS * 4 * views.max(1) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// How many views fit into `readback`.
    pub(super) fn views(&self) -> usize {
        (self.readback.size() / (COUNTED_WORDS * 4)) as usize
    }

    /// Whether a draw may copy into `readback` now.
    fn free(&self) -> bool {
        !self.pending && !self.copied.load(Ordering::Acquire)
    }

    /// Maps what the last frame copied and takes over what arrived. The
    /// device calls back when a frame is handed over, so this never polls.
    pub(super) fn receive(&mut self) {
        if self.copied.swap(false, Ordering::AcqRel) {
            let ready = self.ready.clone();
            self.readback
                .map_async(wgpu::MapMode::Read, .., move |result| {
                    ready.store(result.is_ok(), Ordering::Release);
                });
            self.pending = true;
        }
        if self.pending && self.ready.swap(false, Ordering::AcqRel) {
            if let Ok(bytes) = self.readback.get_mapped_range(..) {
                let words: &[u32] = bytemuck::cast_slice(&bytes[..]);
                let (counted, _) = words.as_chunks::<{ COUNTED_WORDS as usize }>();
                self.last.resize(self.marked.len(), None);
                for ((last, marked), counted) in self.last.iter_mut().zip(&self.marked).zip(counted)
                {
                    if *marked {
                        *last = Some(Counted {
                            triangles: counted[0],
                            turned_away: counted[(LOD_TURNED_AWAY - LOD_TRIANGLES) as usize],
                            looked: counted[(LOD_LOOKED - LOD_TRIANGLES) as usize],
                        });
                    }
                }
            }
            self.readback.unmap();
            self.pending = false;
            self.marked.fill(false);
        }
    }

    /// Makes room for `views`, once nothing is on its way.
    pub(super) fn fit(&mut self, device: &wgpu::Device, views: usize) {
        if self.free() && self.views() < views {
            self.readback = Self::readback(device, views.next_power_of_two());
        }
    }

    /// Whether view `index` copies what it counts this frame, and marks it
    /// if so.
    pub(super) fn mark(&mut self, index: usize) -> bool {
        if !self.free() || index >= self.views() {
            return false;
        }
        if self.marked.len() <= index {
            self.marked.resize(index + 1, false);
        }
        self.marked[index] = true;
        true
    }

    fn last(&self, index: usize) -> Option<Counted> {
        self.last.get(index).copied().flatten()
    }
}

impl DrawStage {
    /// Maps what the last frame counted and takes over what arrived since.
    /// Preparing a view does this as well.
    pub fn receive_counts(&mut self) {
        self.counts.receive();
    }

    /// Whether what was counted is still on its way to the CPU: once this
    /// is false after [`DrawStage::receive_counts`], [`DrawStage::triangles`]
    /// tells what the last frame counted.
    pub fn counting(&self) -> bool {
        !self.counts.free()
    }

    /// How many triangles a view got the last time they were counted. They are
    /// counted when a view is prepared with
    /// [`AutoDetail::count`](super::AutoDetail::count), and arrive some frames
    /// later.
    pub fn triangles(&self, index: usize) -> Option<u32> {
        Some(self.counts.last(index)?.triangles)
    }

    /// How many triangles the pieces in view of a view would have had
    /// which face away from it, counted with [`DrawStage::triangles`].
    /// They are not drawn, and not among those, unless the colours are
    /// [`LodColors::Facing`](oneiroi_core::shader::LodColors::Facing).
    pub fn turned_away(&self, index: usize) -> Option<u32> {
        Some(self.counts.last(index)?.turned_away)
    }

    /// How many pieces of a view had points of them evaluated to find how
    /// fine they are drawn, counted with [`DrawStage::triangles`]. The
    /// others belong to copies known to be too small for more than one
    /// step.
    pub fn looked_at(&self, index: usize) -> Option<u32> {
        Some(self.counts.last(index)?.looked)
    }
}
