//! The arguments of all views, in shared buffers.
//!
//! Each view writes its block on the CPU, and the changed range is uploaded
//! with one write per buffer, since each write costs a GPU copy. Bind groups
//! bind the blocks at their offsets, so they stay from frame to frame.

use oneiroi_shaders::{
    BlockArgs, CullArgs, DrawArgs, LodArgs, OcclusionArgs, ReferenceArgs, ScatterArgs,
};

/// What a slot of the block of a view holds.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UniformSlot {
    /// Its [`DrawArgs`] or [`LodArgs`], whichever way it is drawn.
    Args,
    /// The [`ReferenceArgs`].
    References,
    /// The [`CullArgs`] of the culling of references, the [`BlockArgs`] of references which are
    /// places of a block, or the [`ScatterArgs`] of references on points: a view does one of
    /// them.
    Cull,
    /// The [`OcclusionArgs`] of a view which leaves out what is hidden.
    Occlusion,
}

impl UniformSlot {
    const COUNT: u64 = 4;
}

/// The largest arguments a slot holds.
const LARGEST: u64 = {
    let sizes = [
        size_of::<DrawArgs>(),
        size_of::<LodArgs>(),
        size_of::<ReferenceArgs>(),
        size_of::<CullArgs>(),
        size_of::<BlockArgs>(),
        size_of::<ScatterArgs>(),
        size_of::<OcclusionArgs>(),
    ];
    let mut largest = 0;
    let mut at = 0;
    while at < sizes.len() {
        if sizes[at] > largest {
            largest = sizes[at];
        }
        at += 1;
    }
    largest as u64
};

/// A range of a buffer which a binding reads: a slot of the arguments,
/// or all of a buffer.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BufferRange {
    pub(super) buffer: wgpu::Buffer,
    pub(super) offset: u64,
    /// `None` for the rest of the buffer.
    pub(super) size: Option<wgpu::BufferSize>,
}

impl BufferRange {
    pub(super) fn whole(buffer: &wgpu::Buffer) -> Self {
        Self {
            buffer: buffer.clone(),
            offset: 0,
            size: None,
        }
    }

    pub(super) fn binding(&self) -> wgpu::BufferBinding<'_> {
        wgpu::BufferBinding {
            buffer: &self.buffer,
            offset: self.offset,
            size: self.size,
        }
    }

    pub(super) fn resource(&self) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(self.binding())
    }

    pub(super) fn entry(&self, binding: u32) -> wgpu::BindGroupEntry<'_> {
        wgpu::BindGroupEntry {
            binding,
            resource: self.resource(),
        }
    }
}

/// Views whose blocks share one buffer. Buffers are never made anew to
/// grow, since views prepared earlier in a frame are already bound to
/// theirs: more views get another buffer. At 256-byte slots one buffer is
/// 256 KiB, and all views of a frame take one write up to 256 of them.
const VIEWS_PER_BUFFER: usize = 256;

/// The arguments of all views: the buffers on the GPU, what they are to
/// hold and what they hold.
pub(super) struct Uniforms {
    /// One for every [`VIEWS_PER_BUFFER`] views.
    buffers: Vec<wgpu::Buffer>,
    /// What the buffers are to hold, by view and [`UniformSlot`], one
    /// buffer after the other.
    wanted: Vec<u8>,
    /// What they hold since the last upload; shorter while a buffer has
    /// not been uploaded yet.
    uploaded: Vec<u8>,
    /// The bytes from one slot to the next: the largest arguments, at the
    /// alignment of offsets of both uniform and storage bindings, since
    /// the LOD prepass reads them as storage.
    stride: u64,
    /// How many uploads there were, and how many bytes they took.
    uploads: (usize, u64),
}

impl Uniforms {
    pub(super) fn new() -> Self {
        Self {
            buffers: Vec::new(),
            wanted: Vec::new(),
            uploaded: Vec::new(),
            stride: 0,
            uploads: (0, 0),
        }
    }

    fn buffer_bytes(&self) -> usize {
        VIEWS_PER_BUFFER * UniformSlot::COUNT as usize * self.stride as usize
    }

    /// Makes room for the blocks of `views` views, leaving every [`BufferRange`]
    /// handed out before where it is.
    pub(super) fn fit(&mut self, device: &wgpu::Device, views: usize) {
        if self.stride == 0 {
            let limits = device.limits();
            let align = u64::from(
                limits
                    .min_uniform_buffer_offset_alignment
                    .max(limits.min_storage_buffer_offset_alignment),
            );
            self.stride = LARGEST.div_ceil(align) * align;
        }
        let bytes = self.buffer_bytes();
        while self.buffers.len() * VIEWS_PER_BUFFER < views {
            self.buffers
                .push(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Oneiroi View Args"),
                    size: bytes as u64,
                    usage: wgpu::BufferUsages::UNIFORM
                        | wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            self.wanted.resize(self.wanted.len() + bytes, 0);
        }
    }

    /// The buffer of view `view`, and where in it slot `slot` is.
    fn at(&self, view: usize, slot: UniformSlot) -> (usize, u64) {
        let in_buffer = (view % VIEWS_PER_BUFFER) as u64;
        (
            view / VIEWS_PER_BUFFER,
            (in_buffer * UniformSlot::COUNT + slot as u64) * self.stride,
        )
    }

    /// Where slot `slot` of view `view` is, `size` bytes of it. Only after
    /// [`Uniforms::fit`] for the view.
    pub(super) fn slice(&self, view: usize, slot: UniformSlot, size: usize) -> BufferRange {
        let (buffer, offset) = self.at(view, slot);
        BufferRange {
            buffer: self.buffers[buffer].clone(),
            offset,
            size: wgpu::BufferSize::new(size as u64),
        }
    }

    /// Sets slot `slot` of view `view` to `args`, uploaded with the next
    /// [`Uniforms::upload`]. Only after [`Uniforms::fit`] for the view.
    pub(super) fn set<T: bytemuck::Pod>(
        &mut self,
        view: usize,
        slot: UniformSlot,
        args: &T,
    ) -> BufferRange {
        const { assert!(size_of::<T>() as u64 <= LARGEST, "missing in `LARGEST`") }
        let bytes = bytemuck::bytes_of(args);
        let (buffer, offset) = self.at(view, slot);
        let at = buffer * self.buffer_bytes() + offset as usize;
        self.wanted[at..at + bytes.len()].copy_from_slice(bytes);
        self.slice(view, slot, bytes.len())
    }

    /// Uploads what changed since the last upload, with one write for
    /// each buffer which changed.
    pub(super) fn upload(&mut self, queue: &wgpu::Queue) {
        let bytes = self.buffer_bytes();
        let stride = self.stride as usize;
        for (index, buffer) in self.buffers.iter().enumerate() {
            let start = index * bytes;
            let wanted = &self.wanted[start..start + bytes];
            // Slot by slot: comparing a slot is a `memcmp`, and a slot
            // which changed is uploaded whole.
            let range = match self.uploaded.get(start..start + bytes) {
                None => Some(0..bytes),
                Some(uploaded) => {
                    let slots = || {
                        wanted
                            .chunks(stride)
                            .zip(uploaded.chunks(stride))
                            .map(|(wanted, uploaded)| wanted != uploaded)
                    };
                    slots().position(|changed| changed).map(|first| {
                        let last = slots().rposition(|changed| changed).expect("one changed");
                        first * stride..(last + 1) * stride
                    })
                }
            };
            let Some(range) = range else {
                continue;
            };
            queue.write_buffer(buffer, range.start as u64, &wanted[range.clone()]);
            self.uploads.0 += 1;
            self.uploads.1 += range.len() as u64;
        }
        self.uploaded.clone_from(&self.wanted);
    }

    /// How many uploads there were, and how many bytes they took.
    pub(super) fn uploads(&self) -> (usize, u64) {
        self.uploads
    }
}
