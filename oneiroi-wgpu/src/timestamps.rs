//! Timestamps around passes, brought back from the device without anybody
//! waiting for them.
//!
//! A pass gets a timestamp where it begins and one where it ends. Before
//! work is handed over, those of all its passes are resolved and copied
//! into one of a few small buffers in the same encoder, so measuring adds
//! no submission. Such a buffer is mapped once the work went to the
//! device, and read the first time somebody asks after the device called
//! back, which it does when anything is handed over to it: no poll.
//!
//! When every buffer is still on its way, passes go without timestamps
//! until one is free again. What they belong to is then not measured, and
//! nothing ever waits.

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

/// How many sets of timestamps can be on their way back at once. The
/// device calls back a frame after they were handed over, and they are
/// read the frame after that, so two frames' worth and one spare.
const READS: usize = 3;

/// Timestamps around passes, each pass tagged with a `P` that says what
/// it was, see the [module](self).
pub(crate) struct Timestamps<P> {
    queries: wgpu::QuerySet,
    /// Where the timestamps are resolved to, to be copied from.
    resolved: wgpu::Buffer,
    reads: [Read<P>; READS],
    /// Nanoseconds per tick of a timestamp.
    period: f64,
    /// The passes given timestamps since the last resolve, in order.
    open: Vec<P>,
    /// The read the open passes go to, chosen at the first of them.
    target: Option<usize>,
    /// How many passes fit between two resolves.
    capacity: u32,
}

struct Read<P> {
    buffer: wgpu::Buffer,
    state: ReadState,
    /// A [`Mapping`], set by the device once mapping `buffer` is done.
    mapped: Arc<AtomicU8>,
    /// The passes `buffer` holds the timestamps of, in order.
    passes: Vec<P>,
}

/// What the device said of mapping a buffer, kept in an atomic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Mapping {
    NotYet = 0,
    Mapped = 1,
    /// Lost with the device.
    Failed = 2,
}

impl Mapping {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Mapping::NotYet,
            1 => Mapping::Mapped,
            2..=u8::MAX => Mapping::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadState {
    /// Nothing is in it or on its way to it.
    Free,
    /// Timestamps are copied into it by work which was handed over.
    Copied,
    /// It is being mapped.
    Mapping,
}

impl<P> Timestamps<P> {
    /// Room for the timestamps of `capacity` passes between two resolves,
    /// if `device` can write timestamps.
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        capacity: u32,
        label: &'static str,
    ) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let bytes = capacity as u64 * 16;
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some(label),
                ty: wgpu::QueryType::Timestamp,
                count: capacity * 2,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            reads: std::array::from_fn(|_| Read {
                buffer: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
                state: ReadState::Free,
                mapped: Arc::new(AtomicU8::new(Mapping::NotYet as u8)),
                passes: Vec::new(),
            }),
            period: queue.get_timestamp_period() as f64,
            open: Vec::new(),
            target: None,
            capacity,
        })
    }

    pub(crate) fn queries(&self) -> &wgpu::QuerySet {
        &self.queries
    }

    /// Whether no more passes fit before the next resolve.
    pub(crate) fn is_full(&self) -> bool {
        self.open.len() as u32 >= self.capacity
    }

    /// Where pass `pass` writes its timestamps, at its beginning and at
    /// its end, or `None` if there is no room for them.
    pub(crate) fn next(&mut self, pass: P) -> Option<(u32, u32)> {
        if self.is_full() {
            return None;
        }
        if self.target.is_none() {
            self.target = Some(
                self.reads
                    .iter()
                    .position(|read| read.state == ReadState::Free)?,
            );
        }
        let at = self.open.len() as u32;
        self.open.push(pass);
        Some((at * 2, at * 2 + 1))
    }

    /// Resolves the timestamps of the passes so far into `encoder`, to be
    /// handed over after them. Only after it was handed over may
    /// [`Timestamps::receive`] be called.
    pub(crate) fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(target) = self.target.take() else {
            return;
        };
        let count = self.open.len() as u32;
        let read = &mut self.reads[target];
        encoder.resolve_query_set(&self.queries, 0..count * 2, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &read.buffer, 0, count as u64 * 16);
        // The lists swap, so neither allocates once both are long enough.
        read.passes.clear();
        std::mem::swap(&mut read.passes, &mut self.open);
        read.state = ReadState::Copied;
    }

    /// Maps what was resolved and handed over, and calls `each` with the
    /// passes and when each began and ended, in nanoseconds on the
    /// device's clock, for every set which arrived. Never waits.
    pub(crate) fn receive(&mut self, mut each: impl FnMut(&[P], &[[f64; 2]])) {
        let mut spans: Vec<[f64; 2]> = Vec::new();
        for read in &mut self.reads {
            if read.state == ReadState::Copied {
                let mapped = read.mapped.clone();
                let bytes = read.passes.len() as u64 * 16;
                read.buffer
                    .map_async(wgpu::MapMode::Read, ..bytes, move |result| {
                        let state = match result {
                            Ok(()) => Mapping::Mapped,
                            Err(_) => Mapping::Failed,
                        };
                        mapped.store(state as u8, Ordering::Release);
                    });
                read.state = ReadState::Mapping;
            } else if read.state == ReadState::Mapping {
                match Mapping::from_u8(read.mapped.swap(Mapping::NotYet as u8, Ordering::AcqRel)) {
                    Mapping::NotYet => continue,
                    Mapping::Mapped => {
                        let bytes = read.passes.len() as u64 * 16;
                        if let Ok(mapped) = read.buffer.get_mapped_range(..bytes) {
                            // Mapped memory is only as aligned as the driver
                            // placed the buffer, which can be less than a
                            // tick needs.
                            let ticks: Vec<u64> = bytemuck::pod_collect_to_vec(&mapped);
                            spans.clear();
                            spans.extend(ticks.as_chunks::<2>().0.iter().map(|[begin, end]| {
                                [
                                    *begin as f64 * self.period,
                                    (*end).max(*begin) as f64 * self.period,
                                ]
                            }));
                            each(&read.passes, &spans);
                        }
                        read.buffer.unmap();
                    }
                    // Those passes are not measured.
                    Mapping::Failed => {}
                }
                read.state = ReadState::Free;
            }
        }
    }
}
