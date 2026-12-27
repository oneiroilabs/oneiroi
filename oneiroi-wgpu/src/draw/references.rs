//! References: what is drawn of them, and what their shaders bind.

use oneiroi_core::{
    node::{PatchDetail, ShapeQuad},
    store::{Location, MOST_BOUND_WORDS},
    types::{DataType, ReferenceRow},
};
use oneiroi_shaders::{
    BlockSections, CLUSTER_REFERENCES, Grids, MOST_SEEN, OwnValues, PLACE_WORDS,
    PLACED_VALUE_WORDS, QUAD_BINDING, ReferenceArgs, eye_of, share_of,
};

use crate::images::ImageId;

use super::{
    DrawStage,
    blocks::opened_places,
    bound::{bound, whole},
    clusters::ReferencesKey,
    cull::{Culling, Lists},
    material::ValueRef,
    prepare::Preparing,
    scatter::reach,
    uniforms::{BufferRange, UniformSlot},
};

/// References to a shape: a row for each, in the buffer of their page. At most
/// [`References::MOST`], which any device can bind.
#[derive(Debug, Clone, Copy)]
pub struct References<'a> {
    pub rows: (&'a wgpu::Buffer, Location),
    /// How many of them are places of a block, which the rows behind them are, see
    /// [`ReferenceTotal::places`](oneiroi_core::types::ReferenceTotal::places). 0 if each is a
    /// reference of its own.
    pub places: u32,
    /// How many rows in front of those are places of all of them, see
    /// [`ReferenceTotal::outer`](oneiroi_core::types::ReferenceTotal::outer). 0 if there are none.
    pub outer: u32,
    pub shape: Prototype<'a>,
    /// References smaller than this many pixels across are left out.
    pub min_pixels: f32,
    /// What they are known by, if it is the same exactly while the rows and the
    /// shape are. Many references are culled faster with it.
    pub key: Option<ReferencesKey>,
}

impl References<'_> {
    /// How many references one view draws at most: more are drawn in several. Whole
    /// [clusters](oneiroi_shaders::CLUSTER_REFERENCES), with room to align the binding.
    pub const MOST: u32 =
        (MOST_BOUND_WORDS / ReferenceRow::INFO.words - 1) / CLUSTER_REFERENCES * CLUSTER_REFERENCES;
}

/// Many values, each in places of its own a host has for it, like the entities of
/// a game. What is drawn is [`Drawable::placed`](oneiroi_core::node::Drawable::placed).
///
/// Every value has the shape of the drawable, or references to it which are in `rows`.
/// Each place makes as many references as its value has: which those are is worked out
/// where they are drawn, so a place takes no more than its [`Place`](oneiroi_shaders::Place), however many
/// references its value has.
#[derive(Debug, Clone, Copy)]
pub struct Places<'a> {
    /// The page of the elements of all of them.
    pub elements: &'a wgpu::Buffer,
    /// The page of the rows of those which are references, if any are.
    pub rows: Option<&'a wgpu::Buffer>,
    /// How many references the value with the most of them has.
    pub rows_each: u32,
    /// What the next two are in.
    pub table: &'a wgpu::Buffer,
    /// A [`Place`](oneiroi_shaders::Place) for each.
    pub places: Location,
    /// A [`PlacedValue`](oneiroi_shaders::PlacedValue) for each value, and behind all of them the words of
    /// `elements` each of their groups starts and ends at.
    pub values: Location,
    /// How many values there are.
    pub count: u32,
    /// A sphere around each group, see [`Prototype::spheres`].
    pub spheres: &'a [[f32; 4]],
    /// How many elements all groups have together.
    pub elements_in_groups: u32,
    /// See [`Prototype::detail`]: it holds for all of them.
    pub detail: Option<PatchDetail>,
    /// How many elements the longest of all groups has.
    pub slots: u32,
    /// See [`References::min_pixels`].
    pub min_pixels: f32,
    /// Where the values of the material are for each value, one after the
    /// other: the words they start at, in the pages the ones of its
    /// [`ViewMaterial`](super::ViewMaterial) are in. Empty where the material is
    /// the same for all.
    pub own_values: &'a [u32],
    /// The images of the material of each value, one after the other in the order
    /// it reads them. Empty where they are the same for all, as they have to be
    /// without [`Images::Bindless`](oneiroi_shaders::Images::Bindless).
    pub images: &'a [ImageId],
}

/// What each value of [`Places`] has of its own in the material of a view.
#[derive(Clone, Copy, Default)]
pub(super) struct OwnValuesTable<'a> {
    pub(super) values: &'a [u32],
    pub(super) images: &'a [ImageId],
}

impl OwnValuesTable<'_> {
    pub(super) fn kind(&self) -> OwnValues {
        match (self.values, self.images) {
            ([], []) => OwnValues::Same,
            (_, []) => OwnValues::Values,
            _ => OwnValues::Images,
        }
    }

    /// Adds them to the table of a view, four words to an entry, for a material
    /// whose values are at `values` where they are the same for all.
    pub(super) fn write(&self, values: &[u32], textures: usize, table: &mut Vec<ValueRef>) {
        let mut words = Vec::new();
        let words = match self.kind() {
            OwnValues::Same => return,
            OwnValues::Values => self.values,
            OwnValues::Images => {
                for (value, images) in self.images.chunks_exact(textures).enumerate() {
                    let own = value * values.len()..(value + 1) * values.len();
                    words.extend(self.values.get(own).unwrap_or(values));
                    words.extend(images.iter().map(|image| image.index()));
                }
                &words
            }
        };
        table.extend(words.chunks(4).map(|words| {
            let mut entry = [0; 4];
            entry[..words.len()].copy_from_slice(words);
            entry
        }));
    }
}

/// A shape which is drawn many times: its elements and the offsets of its
/// groups, each in the buffer of its page, and what is known of it.
#[derive(Debug, Clone, Copy)]
pub struct Prototype<'a> {
    pub elements: (&'a wgpu::Buffer, Location),
    pub groups: (&'a wgpu::Buffer, Location),
    /// A sphere around each group: center and radius, a negative radius
    /// for a group without anything in it.
    pub spheres: &'a [[f32; 4]],
    /// [`Drawable::detail`](oneiroi_core::node::Drawable::detail),
    /// which lets small references be drawn without looking at their patches
    /// first. `None` looks at all of them.
    pub detail: Option<PatchDetail>,
    /// [`Drawable::quad`](oneiroi_core::node::Drawable::quad), which lets the
    /// smallest references be drawn as a single quad each. Only for a single group.
    pub quad: Option<&'a ShapeQuad>,
    /// How many elements its longest group has.
    pub slots: u32,
}

/// How the references to a view are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReferencesAre {
    /// A row each.
    Rows,
    /// Places of a block, see [`References::places`].
    Blocks,
    /// Those of many values, see [`Places`].
    Placed,
}

/// Places which are in places themselves, see [`References::outer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Outer {
    /// How many there are, and the word the first starts at.
    pub(super) count: u32,
    pub(super) offset: u32,
    /// How many places are in each of them.
    pub(super) inner: u32,
}

/// What a view draws references of, whichever way it was asked to.
#[derive(Clone)]
pub(super) struct Referenced<'a> {
    pub(super) are: ReferencesAre,
    /// How many references there can be.
    pub(super) count: u32,
    /// How many of them are drawn at most: the lists have as much room.
    pub(super) room: u32,
    pub(super) slots: u32,
    pub(super) min_pixels: f32,
    /// Whether the number materials know a reference by is the
    /// [`first`](ReferenceRow::first) of its row, instead of which row it is.
    numbered: bool,
    pub(super) rows: (BufferRange, u32),
    /// The page of the groups, or of the places.
    pub(super) groups: (&'a wgpu::Buffer, u32),
    pub(super) group_count: u32,
    elements: u32,
    /// How many elements all groups have together.
    pub(super) in_groups: u32,
    pub(super) spheres: &'a [[f32; 4]],
    pub(super) detail: Option<PatchDetail>,
    pub(super) quad: Option<&'a ShapeQuad>,
    pub(super) places_offset: u32,
    pub(super) outer: Option<Outer>,
    pub(super) values_offset: u32,
    /// 0 if there are no places, neither of values nor of a block.
    pub(super) rows_each: u32,
    /// See [`References::key`].
    pub(super) key: Option<ReferencesKey>,
}

impl<'a> Referenced<'a> {
    /// How many references there are at most in a single value.
    pub(super) fn together(&self) -> u32 {
        match self.are {
            ReferencesAre::Rows | ReferencesAre::Blocks => self.count,
            ReferencesAre::Placed => self.rows_each,
        }
    }

    /// `words` are those of an element. The rows are `numbered` if the view made
    /// them: they are in another order every frame. `auto` if it picks its own detail.
    pub(super) fn of(references: &References<'a>, words: u32, numbered: bool, auto: bool) -> Self {
        let shape = &references.shape;
        let row_words = ReferenceRow::INFO.words;
        let rows = references.rows.1.len / row_words;
        let (page, start) = bound(references.rows.0, references.rows.1);
        let rows = rows - references.outer;
        let outer = (references.outer > 0).then_some(Outer {
            count: references.outer,
            offset: start,
            inner: references.places,
        });
        let start = start + references.outer * row_words;
        let (are, count, room, rows_offset, places_offset, rows_each) = match references.places {
            0 => (ReferencesAre::Rows, rows, rows, start, 0, 0),
            inner => {
                let places = inner.saturating_mul(references.outer.max(1));
                let block = rows - inner;
                // Without a detail of their own, they are not thinned out either.
                let most = match auto {
                    true => MOST_SEEN,
                    false => References::MOST,
                };
                // Those a view puts together have a row there each, and every reference to one of
                // them a number.
                let most = match outer {
                    Some(_) => most.min(References::MOST / 2).min(u32::MAX / block.max(1)),
                    None => most,
                };
                (
                    ReferencesAre::Blocks,
                    places.saturating_mul(block),
                    BlockSections::room(places, block, most),
                    start + inner * row_words,
                    start,
                    block,
                )
            }
        };
        Self {
            are,
            count,
            room,
            slots: shape.slots,
            min_pixels: references.min_pixels,
            numbered,
            rows: (page, rows_offset),
            groups: (shape.groups.0, shape.groups.1.offset),
            group_count: shape.groups.1.len,
            elements: shape.elements.1.len / words,
            in_groups: shape.elements.1.len / words,
            spheres: shape.spheres,
            detail: shape.detail,
            quad: shape.quad.filter(|_| shape.spheres.len() == 1),
            places_offset,
            outer,
            values_offset: 0,
            rows_each,
            key: references.key,
        }
    }

    pub(super) fn placed(places: &Places<'a>) -> Self {
        let values_offset = places.values.offset;
        let count = places.places.len / PLACE_WORDS as u32 * places.rows_each;
        Self {
            are: ReferencesAre::Placed,
            count,
            room: count,
            slots: places.slots,
            min_pixels: places.min_pixels,
            numbered: false,
            rows: (BufferRange::whole(places.rows.unwrap_or(places.table)), 0),
            groups: (
                places.table,
                values_offset + places.count * PLACED_VALUE_WORDS as u32,
            ),
            group_count: places.spheres.len() as u32,
            elements: 0,
            in_groups: places.elements_in_groups,
            spheres: places.spheres,
            detail: places.detail,
            quad: None,
            places_offset: places.places.offset,
            outer: None,
            values_offset,
            rows_each: places.rows_each,
            key: None,
        }
    }
}

/// What the shaders of a view read of its references.
#[derive(Clone, PartialEq)]
pub(super) struct ReferenceBindings {
    /// The pages of the rows and of the offsets of the groups.
    rows: BufferRange,
    groups: wgpu::Buffer,
    /// The [`ReferenceArgs`].
    args: BufferRange,
    /// Where the culling puts the references which are seen.
    visible: wgpu::Buffer,
    /// The [`ShapeQuad`], for a shader which [draws quads](oneiroi_shaders::draws_quads).
    pub(super) quad: wgpu::Buffer,
}

impl ReferenceBindings {
    /// What is bound to the bindings of [`reference_entries`].
    pub(super) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 4] {
        [
            self.rows.entry(3),
            whole(4, &self.groups),
            self.args.entry(5),
            whole(6, &self.visible),
        ]
    }

    /// The same for the LOD prepass, in the order of the bindings.
    pub(super) fn slices(&self) -> [BufferRange; 4] {
        [
            self.rows.clone(),
            BufferRange::whole(&self.groups),
            self.args.clone(),
            BufferRange::whole(&self.visible),
        ]
    }
}

impl DrawStage {
    /// Makes room to cull `referenced`, and sets their arguments.
    pub(super) fn bind_references(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
        grids: Option<&Grids>,
        one_sided: bool,
    ) -> ReferenceBindings {
        let single_step = referenced.detail.and_then(|detail| detail.single_step());
        // The places of the view are first in the rows it makes, with a number of their
        // own, and then the block.
        let opened = referenced
            .outer
            .map(|_| opened_places(referenced) * ReferenceRow::INFO.words);
        let args = ReferenceArgs {
            grids: grids.map_or([0; _], Grids::steps),
            grids_mirrored: grids.is_some_and(|grids| grids.mirrored) as u32,
            rows_offset: opened.unwrap_or(referenced.rows.1),
            rows: referenced.room,
            groups_offset: referenced.groups.1,
            groups: referenced.group_count,
            elements: referenced.elements,
            slots: referenced.slots,
            reach: reach(referenced.spheres),
            single_step_error: single_step.map_or(-1.0, |step| step.error),
            longest_line: single_step.map_or(0.0, |step| step.longest_line),
            numbered: (referenced.numbered || opened.is_some()) as u32,
            places_offset: opened.map_or(referenced.places_offset, |_| 0),
            values_offset: referenced.values_offset,
            rows_each: referenced.rows_each,
            full: (referenced.in_groups == referenced.slots * referenced.group_count.max(1)) as u32,
            share: share_of(referenced.rows_each),
            quads: grids.is_some_and(|grids| grids.quads) as u32,
            one_sided: one_sided as u32,
            settles: 0,
            _padding: 0,
            eye: eye_of(preparing.view.view_projection),
            middle: match (referenced.quad, referenced.spheres) {
                (Some(quad), _) => quad.center,
                (None, [sphere]) if sphere[3] >= 0.0 => *sphere,
                _ => [0.0; 4],
            },
        };
        let args = self.set_args(preparing.index, UniformSlot::References, &args);
        let rows = match referenced.outer {
            None => referenced.rows.0.clone(),
            Some(_) => self.fit_opened(preparing, referenced),
        };
        let culling = self.views[preparing.index]
            .culling
            .get_or_insert_with(|| Culling::new(preparing.device));
        culling.fit(
            preparing.device,
            referenced.room,
            Lists::of(grids),
            referenced.spheres.len(),
        );
        culling.upload(preparing.queue, referenced.spheres);
        if let Some(quad) = referenced.quad {
            culling.upload_quad(preparing.queue, quad);
        }
        ReferenceBindings {
            rows,
            groups: referenced.groups.0.clone(),
            args,
            visible: culling.visible.clone(),
            quad: culling.quad.clone(),
        }
    }

    /// What works out the quads of the references of a view, which it writes behind the lists of
    /// those which are visible.
    pub(super) fn quad_work(
        &mut self,
        preparing: &Preparing<'_>,
        bindings: &ReferenceBindings,
    ) -> wgpu::BindGroup {
        let pipelines = self.cull.as_ref().expect("the view waited for it");
        let slot = &mut self.views[preparing.index];
        let made = &mut self.bind_groups;
        slot.quads_bound.get(bindings.clone(), made, |bindings| {
            preparing
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Quads"),
                    layout: &pipelines.quads_layout,
                    entries: &[
                        bindings.rows.entry(3),
                        bindings.args.entry(5),
                        whole(6, &bindings.visible),
                        whole(QUAD_BINDING, &bindings.quad),
                    ],
                })
        })
    }
}

/// The bindings a shader of references has besides the others, see
/// [`draw`](fn@oneiroi_shaders::draw).
pub(super) fn reference_entries(
    buffer: impl Fn(u32, wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry,
) -> [wgpu::BindGroupLayoutEntry; 4] {
    [
        buffer(3, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
        buffer(5, wgpu::BufferBindingType::Uniform),
        buffer(6, wgpu::BufferBindingType::Storage { read_only: true }),
    ]
}
