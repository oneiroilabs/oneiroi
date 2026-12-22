//! What is drawn of instances besides the elements of their shape.

use oneiroi_core::{node::SingleStep, store::Handle};

/// What is drawn of instances besides the elements of their shape: the
/// rows, and the offsets of the groups of the shape, each in the buffer of
/// its page, and what is known of the shape.
#[derive(Debug, Clone, Copy)]
pub struct Instanced<'a> {
    pub rows: (&'a wgpu::Buffer, Handle),
    pub groups: (&'a wgpu::Buffer, Handle),
    /// A sphere around each group of the shape: center and radius, a
    /// negative radius for a group without anything in it.
    pub spheres: &'a [[f32; 4]],
    /// [`Drawable::single_step`](oneiroi_core::node::Drawable::single_step)
    /// of the shape, which lets small instances be drawn without looking
    /// at their patches first. `None` looks at all of them.
    pub single_step: Option<SingleStep>,
    /// How many elements the shape has, and its longest group.
    pub elements: u32,
    pub slots: u32,
    /// Instances smaller than this many pixels across are left out.
    pub min_pixels: f32,
}

/// What is bound to the bindings of [`instanced_entries`].
pub(super) fn instanced_bindings<'a>(
    rows: &'a wgpu::Buffer,
    groups: &'a wgpu::Buffer,
    args: &'a super::uniforms::Slice,
    visible: &'a wgpu::Buffer,
) -> [wgpu::BindGroupEntry<'a>; 4] {
    [
        wgpu::BindGroupEntry {
            binding: 6,
            resource: visible.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: rows.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: groups.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: args.resource(),
        },
    ]
}

/// The bindings a shader of instances has besides the others, see
/// [`shader::draw`].
pub(super) fn instanced_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
) -> [wgpu::BindGroupLayoutEntry; 4] {
    [
        buffer(3, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(5, wgpu::BufferBindingType::Uniform),
        buffer(6, wgpu::BufferBindingType::Storage { read_only: true }),
    ]
}
