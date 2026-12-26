//! Keeping bind groups from frame to frame, and what is bound in them.

use oneiroi_core::store::{Location, MOST_BOUND_WORDS};

use super::uniforms::BufferRange;

/// A bind group and what it was made for. Pages and uniforms stay where
/// they are, so it can almost always be used again.
pub(super) struct Bound<K>(Option<(K, wgpu::BindGroup)>);

impl<K> Default for Bound<K> {
    fn default() -> Self {
        Self(None)
    }
}

impl<K: PartialEq> Bound<K> {
    /// The bind group for `key`: the one of the last frame if it was made
    /// for the same, else what `make` makes, counted in `made`.
    pub(super) fn get(
        &mut self,
        key: K,
        made: &mut usize,
        make: impl FnOnce(&K) -> wgpu::BindGroup,
    ) -> wgpu::BindGroup {
        match &self.0 {
            Some((bound, bind_group)) if *bound == key => bind_group.clone(),
            _ => {
                let bind_group = make(&key);
                *made += 1;
                self.0 = Some((key, bind_group.clone()));
                bind_group
            }
        }
    }
}

/// What offsets of bindings are multiples of on every device, in bytes.
const ALIGNMENT: u64 = 256;

/// What to bind to read `location` in the buffer of its page, and the word it starts
/// at there: all of the page, so that whatever else is in it can be read with the same
/// binding, unless it is too large for that.
pub(super) fn bound(page: &wgpu::Buffer, location: Location) -> (BufferRange, u32) {
    if page.size() <= u64::from(MOST_BOUND_WORDS) * 4 {
        return (BufferRange::whole(page), location.offset);
    }
    let start = u64::from(location.offset) * 4;
    let before = start % ALIGNMENT;
    let range = BufferRange {
        buffer: page.clone(),
        offset: start - before,
        size: wgpu::BufferSize::new(before + u64::from(location.len) * 4),
    };
    (range, (before / 4) as u32)
}

/// The binding of all of `buffer`.
pub(super) fn whole(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}
