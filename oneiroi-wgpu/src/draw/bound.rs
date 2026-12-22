//! Keeping bind groups from frame to frame.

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

/// The binding of all of `buffer`.
pub(super) fn whole(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}
