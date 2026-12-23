//! Copies: what is drawn of them, and what their shaders bind.

use oneiroi_core::{node::SingleStep, store::Handle};

use crate::shader::CopyArgs;

use super::{
    DrawStage,
    bound::whole,
    cull::Culling,
    prepare::Preparing,
    scatter::reach,
    uniforms::{BufferRange, UniformSlot},
};

/// Copies of a shape: a row for each, in the buffer of their page.
#[derive(Debug, Clone, Copy)]
pub struct Copies<'a> {
    pub rows: (&'a wgpu::Buffer, Handle),
    pub shape: CopiedShape<'a>,
    /// Copies smaller than this many pixels across are left out.
    pub min_pixels: f32,
    /// Whether the number materials know a copy by is the
    /// [`first`](oneiroi_core::types::CopyRow::first) of its row, instead of
    /// which row it is.
    pub numbered: bool,
    /// Where the constants of the material are for each group of the shape, one
    /// after the other: the words they start at, in the pages the ones of its
    /// [`ViewMaterial`](super::ViewMaterial) are in. Empty where the material is
    /// the same for all.
    pub looks: &'a [u32],
}

/// A shape which is drawn many times: its elements and the offsets of its
/// groups, each in the buffer of its page, and what is known of it.
#[derive(Debug, Clone, Copy)]
pub struct CopiedShape<'a> {
    pub elements: (&'a wgpu::Buffer, Handle),
    pub groups: (&'a wgpu::Buffer, Handle),
    pub offsets: GroupOffsets,
    /// A sphere around each group: center and radius, a negative radius
    /// for a group without anything in it.
    pub spheres: &'a [[f32; 4]],
    /// [`Drawable::single_step`](oneiroi_core::node::Drawable::single_step),
    /// which lets small copies be drawn without looking at their patches
    /// first. `None` looks at all of them.
    pub single_step: Option<SingleStep>,
    /// How many elements its longest group has.
    pub slots: u32,
}

/// What the offsets of the groups of a [`CopiedShape`] are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupOffsets {
    /// The element each starts at, which is where the one before ends, and the
    /// end of the last.
    Elements,
    /// The words each starts and ends at, so that groups can be anywhere in the
    /// page of the elements.
    Words,
}

/// What the shaders of a view read of its copies.
#[derive(Clone, PartialEq)]
pub(super) struct CopyBindings {
    /// The pages of the rows and of the offsets of the groups.
    rows: wgpu::Buffer,
    groups: wgpu::Buffer,
    /// The [`CopyArgs`].
    args: BufferRange,
    /// Where the culling puts the copies which are seen.
    visible: wgpu::Buffer,
}

impl CopyBindings {
    /// What is bound to the bindings of [`copy_entries`].
    pub(super) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 4] {
        [
            whole(3, &self.rows),
            whole(4, &self.groups),
            self.args.entry(5),
            whole(6, &self.visible),
        ]
    }

    /// The same for the LOD prepass, in the order of the bindings.
    pub(super) fn slices(&self) -> [BufferRange; 4] {
        [
            BufferRange::whole(&self.rows),
            BufferRange::whole(&self.groups),
            self.args.clone(),
            BufferRange::whole(&self.visible),
        ]
    }
}

impl DrawStage {
    /// Makes room to cull `count` copies, and sets their arguments.
    pub(super) fn bind_copies(
        &mut self,
        preparing: &Preparing<'_>,
        copies: &Copies<'_>,
        count: u32,
    ) -> CopyBindings {
        let Copies { rows, shape, .. } = copies;
        let words = preparing.drawable.ty.prototype.map_or(1, |ty| ty.words);
        let (group_words, group_step) = match shape.offsets {
            GroupOffsets::Elements => (words, 1),
            GroupOffsets::Words => (1, 2),
        };
        let args = CopyArgs {
            rows_offset: rows.1.offset,
            rows: count,
            groups_offset: shape.groups.1.offset,
            groups: shape.groups.1.len,
            words: shape.elements.1.len,
            slots: shape.slots,
            reach: reach(shape.spheres),
            single_step_error: shape.single_step.map_or(-1.0, |step| step.error),
            longest_line: shape.single_step.map_or(0.0, |step| step.longest_line),
            numbered: copies.numbered as u32,
            group_words,
            group_step,
        };
        let args = self.set_args(preparing.index, UniformSlot::Copies, &args);
        let culling = self.views[preparing.index]
            .culling
            .get_or_insert_with(|| Culling::new(preparing.device));
        culling.fit(preparing.device, count, shape.spheres.len());
        culling.upload(preparing.queue, shape.spheres);
        CopyBindings {
            rows: rows.0.clone(),
            groups: shape.groups.0.clone(),
            args,
            visible: culling.visible.clone(),
        }
    }
}

/// The bindings a shader of copies has besides the others, see
/// [`shader::draw`](fn@crate::shader::draw).
pub(super) fn copy_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
) -> [wgpu::BindGroupLayoutEntry; 4] {
    [
        buffer(3, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(5, wgpu::BufferBindingType::Uniform),
        buffer(6, wgpu::BufferBindingType::Storage { read_only: true }),
    ]
}
