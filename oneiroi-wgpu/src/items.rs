//! What the outputs of a program show: values which are drawn as they are,
//! without a mesh in between, and the materials they are drawn with.

use std::{ops::Range, sync::Arc};

use oneiroi_core::{
    engine::{Engine, Executor, Instance},
    material::{BakePlan, MaterialSettings, TextureDecl},
    node::{Drawable, NodeRegistry, PatchDetail, Topology},
    store::{ContentKey, Handle, Store},
    types::{CopyRow, DataType},
};
use oneiroi_shaders::PlacedValue;

use crate::{
    draw::{CopiedShape, Copies, DrawSource, Places, Scattered},
    executor::GpuExecutor,
    images::ImageId,
};

/// How many copies on points a view draws at most, a row for each group of
/// their shape: 40 bytes each.
const SCATTER_BUDGET: u32 = 1 << 18;

/// How many pixels apart points on a surface are where they fade out.
const SCATTER_FADE: f32 = 6.0;

/// Copies smaller than this many pixels across are too small to see.
const MIN_PIXELS: f32 = 1.0;

/// The radius around something nobody knows the size of.
const EVERYWHERE: f32 = 1e18;

/// A value the GPU draws as it is. For copies, `key` is their rows and
/// `shape` the elements and offsets of the shape they refer to.
#[derive(Debug, Clone, Copy)]
pub struct DrawItem {
    pub key: ContentKey,
    pub drawable: Drawable,
    pub shape: Option<(ContentKey, ContentKey)>,
    /// For copies on points, how the shape the points are spread over is
    /// drawn, which says how to evaluate it: see [`Drawable::scatter`].
    pub source: Option<Drawable>,
    /// The material it is drawn with.
    pub material: Option<u32>,
}

impl PartialEq for DrawItem {
    fn eq(&self, other: &Self) -> bool {
        (self.key, self.drawable.ty, self.shape, self.material)
            == (other.key, other.drawable.ty, other.shape, other.material)
    }
}

/// A material of what is shown: its shader, and where its constants are.
#[derive(Debug, Clone)]
pub struct ItemMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
    /// The outputs which are its constants, in the order it reads them.
    pub constants: Vec<ContentKey>,
    /// The images it reads, in the order it reads them.
    pub textures: Box<[TextureDecl]>,
    /// Whether it is drawn baked, see
    /// [`bake_plan`](oneiroi_core::material::bake_plan).
    pub bake: Option<BakePlan>,
}

/// What an instance shows.
#[derive(Debug, Clone, Default)]
pub struct DrawItems {
    pub drawn: Vec<DrawItem>,
    /// See [`DrawItem::material`]. `None` where not all of the constants of
    /// one are there.
    pub materials: Vec<Option<ItemMaterial>>,
}

impl DrawItems {
    /// Every output of `instance` which can be drawn as it is, once it is
    /// planned.
    pub fn of<E: Executor>(
        engine: &Engine<E>,
        registry: &NodeRegistry,
        instance: &Instance,
    ) -> Self {
        let program = engine.programs().get(instance.program());
        // Each material once, however many outputs are drawn with it.
        let materials: Vec<Option<ItemMaterial>> = program
            .materials
            .iter()
            .map(|material| {
                let constants = material
                    .constants
                    .iter()
                    .map(|&output| engine.output_key_at(instance, output as usize))
                    .collect::<Option<Vec<_>>>()?;
                Some(ItemMaterial {
                    wgsl: material.wgsl.clone(),
                    structure: material.structure,
                    settings: material.settings,
                    constants,
                    textures: material.textures.clone(),
                    bake: material.bake,
                })
            })
            .collect();
        // By index: outputs of one name are one value, like the slices of
        // one drawn with several materials.
        let drawn = program
            .outputs
            .iter()
            .enumerate()
            .filter_map(|(index, output)| {
                let drawable = *registry.drawable(&program.slot(output.slot).ty)?;
                let source = drawable
                    .scatter
                    .and_then(|types| registry.drawable(&types.source).copied());
                let material = output
                    .material
                    .filter(|&material| materials[material as usize].is_some());
                Some(DrawItem {
                    key: engine.output_key_at(instance, index)?,
                    drawable,
                    shape: engine.prototype_keys_at(instance, index),
                    source,
                    material,
                })
            })
            .collect();
        Self { drawn, materials }
    }

    /// Every value it is drawn from.
    pub fn keys(&self) -> impl Iterator<Item = ContentKey> {
        let shapes = self.drawn.iter().filter_map(|drawn| drawn.shape);
        let constants = self.materials.iter().flatten();
        self.drawn
            .iter()
            .map(|drawn| drawn.key)
            .chain(shapes.flat_map(|(elements, groups)| [elements, groups]))
            .chain(constants.flat_map(|material| material.constants.iter().copied()))
    }
}

/// What drawing copies needs to know of the shape they refer to, which is
/// summed up on the CPU.
#[derive(Debug, Clone)]
pub struct ShapeSummary {
    /// The keys of the shape and of its offsets, see [`DrawItem::shape`].
    pub key: (ContentKey, ContentKey),
    /// The element each group starts at and the one it ends before.
    pub groups: Vec<[u32; 2]>,
    /// Center and radius around each group, a negative radius for an
    /// empty one.
    pub spheres: Vec<[f32; 4]>,
    /// See [`Drawable::detail`].
    pub detail: Option<PatchDetail>,
    /// How many elements the longest group has.
    pub slots: u32,
}

impl ShapeSummary {
    /// Of a shape copied by `drawable`, whose elements are `words` in groups
    /// between `offsets`. `None` if `drawable` copies nothing.
    pub fn new(
        drawable: &Drawable,
        key: (ContentKey, ContentKey),
        words: &[u32],
        offsets: &[u32],
    ) -> Option<Self> {
        let stride = drawable.ty.prototype?.words as usize;
        let len = words.len() / stride;
        let ranges: Vec<Range<usize>> = match offsets.is_empty() {
            true => std::iter::once(0..len).collect(),
            false => offsets
                .windows(2)
                .map(|pair| (pair[0] as usize).min(len)..(pair[1] as usize).min(len))
                .collect(),
        };
        let spheres = ranges
            .iter()
            .map(|range| {
                let group = &words[range.start * stride..range.end * stride];
                match (drawable.bounds)(group) {
                    Some((center, radius)) => center.extend(radius).to_array(),
                    None => [0.0, 0.0, 0.0, -1.0],
                }
            })
            .collect();
        let slots = ranges.iter().map(|range| range.len() as u32).max();
        Some(Self {
            key,
            groups: ranges
                .iter()
                .map(|range| [range.start as u32, range.end as u32])
                .collect(),
            spheres,
            detail: (drawable.detail)(words),
            slots: slots.unwrap_or(0),
        })
    }
}

/// The views `drawn` is drawn in: slices of a surface next to each other in
/// the same page, of one value which was joined, share a view; anything
/// else has a view of its own. `handle` says where a value is.
pub fn slices_of(
    drawn: &[DrawItem],
    handle: impl Fn(ContentKey) -> Option<Handle>,
) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut start = 0;
    for at in 1..=drawn.len() {
        let joins = at < drawn.len() && {
            let (before, next) = (&drawn[at - 1], &drawn[at]);
            let alone = |drawn: &DrawItem| {
                drawn.shape.is_some()
                    || drawn.source.is_some()
                    || drawn.drawable.topology != Topology::Surface
            };
            !alone(before)
                && !alone(next)
                && before.drawable.ty.name == next.drawable.ty.name
                && match (handle(before.key), handle(next.key)) {
                    (Some(a), Some(b)) => a.page == b.page && a.offset + a.len == b.offset,
                    _ => false,
                }
        };
        if !joins {
            spans.push(start..at);
            start = at;
        }
    }
    spans
}

/// What one view draws and where on the GPU that is, on its own: a renderer
/// may draw it on another thread than the one the engine is on, for as long
/// as the values are [held](Store::hold_all).
#[derive(Clone)]
pub struct Placed {
    pub drawable: Drawable,
    /// The first element of each slice, counted from the first of all.
    pub slices: Vec<u32>,
    /// Of the first slice.
    key: ContentKey,
    elements: (wgpu::Buffer, Handle),
    shape: Option<PlacedShape>,
    source: Option<Drawable>,
}

/// The shape copies refer to, see [`CopiedShape`].
#[derive(Clone)]
struct PlacedShape {
    elements: (wgpu::Buffer, Handle),
    groups: (wgpu::Buffer, Handle),
    summary: Arc<ShapeSummary>,
}

impl PlacedShape {
    fn copied(&self) -> CopiedShape<'_> {
        CopiedShape {
            elements: (&self.elements.0, self.elements.1),
            groups: (&self.groups.0, self.groups.1),
            spheres: &self.summary.spheres,
            detail: self.summary.detail,
            slots: self.summary.slots,
        }
    }
}

impl Placed {
    /// All of `slices`, one after the other in the same page, see
    /// [`slices_of`]. `summary` is the one of the shape they copy, if they
    /// do. `None` while any of it is missing. Call [`GpuExecutor::sync`]
    /// first.
    pub fn of(
        store: &Store,
        gpu: &GpuExecutor,
        slices: &[DrawItem],
        summary: Option<&Arc<ShapeSummary>>,
    ) -> Option<Self> {
        let first = slices.first()?;
        // Rows can be drawn from a page of any size, see [`Placed::parts`].
        let handle = store.get(first.key)?;
        let page = match first.shape {
            Some(_) => gpu.page(handle.page)?.clone(),
            None => placed(store, gpu, first.key)?.0,
        };
        let last = store.get(slices[slices.len() - 1].key)?;
        let shape = match first.shape {
            None => None,
            Some((elements, groups)) => {
                let groups = store.get(groups)?;
                Some(PlacedShape {
                    elements: placed(store, gpu, elements)?,
                    // Offsets which are empty may live in no page, nothing
                    // reads them then.
                    groups: (gpu.page(groups.page).unwrap_or(&page).clone(), groups),
                    summary: summary?.clone(),
                })
            }
        };
        let start = |slice: &DrawItem| {
            let at = store.get(slice.key)?.offset;
            Some((at - handle.offset) / slice.drawable.ty.words)
        };
        Some(Self {
            drawable: first.drawable,
            key: first.key,
            slices: slices.iter().map(start).collect::<Option<_>>()?,
            elements: (
                page,
                Handle {
                    len: last.offset + last.len - handle.offset,
                    ..handle
                },
            ),
            shape,
            source: first.source,
        })
    }

    /// What each view draws of it: all of it, unless there are more copies than
    /// [`Copies::MOST`].
    pub fn parts(self) -> impl Iterator<Item = Self> {
        let words = Copies::MOST * CopyRow::INFO.words;
        let len = self.elements.1.len;
        let parts = match self.shape {
            Some(_) if self.source.is_none() => len.div_ceil(words).max(1),
            _ => 1,
        };
        (0..parts).map(move |part| {
            let mut placed = self.clone();
            if parts > 1 {
                let start = part * words;
                let end = len.min(start + words);
                placed.key = ContentKey::derive_slice(start, end, &[self.key]);
                placed.elements.1.offset += start;
                placed.elements.1.len = end - start;
            }
            placed
        })
    }

    /// Whether it is copies which every view draws the same of, unlike those on
    /// points: a [`PlaceableValue`] can be made of it.
    pub fn is_copies(&self) -> bool {
        self.shape.is_some() && self.source.is_none()
    }

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view)
    /// takes.
    pub fn source(&self) -> DrawSource<'_> {
        let (page, handle) = &self.elements;
        let Some(shape) = &self.shape else {
            return DrawSource::Elements(page, *handle);
        };
        let known_by = shape.summary.key;
        let shape = shape.copied();
        match &self.source {
            Some(source) => DrawSource::Scattered(Scattered {
                source,
                elements: (page, *handle),
                shape,
                budget: SCATTER_BUDGET,
                fade: SCATTER_FADE,
                min_pixels: MIN_PIXELS,
            }),
            None => DrawSource::Copies(Copies {
                rows: (page, *handle),
                shape,
                min_pixels: MIN_PIXELS,
                key: Some((self.key, known_by)),
            }),
        }
    }
}

/// A value which can be drawn in any place a host has for it, together with
/// others.
#[derive(Clone)]
pub struct PlaceableValue {
    /// How it is drawn there, see [`Drawable::placed`].
    pub drawable: Drawable,
    /// Those of its shape if it is copies.
    elements: (wgpu::Buffer, Handle),
    /// Of the copies it is made of, if it is.
    rows: Option<(wgpu::Buffer, Handle)>,
    summary: Arc<ShapeSummary>,
}

/// What has to be the same of values to be drawn in one view, besides what a
/// host knows of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Likeness {
    /// The name of the type they are drawn as, and whether they are copies.
    ty: &'static str,
    copies: bool,
    /// The pages of the elements and the rows.
    pages: (u32, Option<u32>),
    /// Every place has room for as many copies and patches as the largest value
    /// has, so large ones stay among themselves: the next power of two of both.
    room: (u32, u32),
}

impl PlaceableValue {
    /// The value `item` shows. `summary` is the one of the shape it copies, if it
    /// does. `None` for copies on points, which each view makes for itself, and
    /// while it is missing. Call [`GpuExecutor::sync`] first.
    pub fn of(
        store: &Store,
        gpu: &GpuExecutor,
        registry: &NodeRegistry,
        item: &DrawItem,
        summary: Option<&Arc<ShapeSummary>>,
    ) -> Option<Self> {
        if item.source.is_some() {
            return None;
        }
        if let Some((elements, _)) = item.shape {
            return Some(Self {
                drawable: item.drawable.placed(),
                elements: placed(store, gpu, elements)?,
                rows: Some(placed(store, gpu, item.key)?),
                summary: summary?.clone(),
            });
        }
        let drawable = registry.drawables().find(|drawable| {
            let shape = drawable.ty.prototype;
            drawable.scatter.is_none()
                && shape.is_some_and(|shape| shape.name == item.drawable.ty.name)
        })?;
        let elements = placed(store, gpu, item.key)?;
        let key = (item.key, item.key);
        // Never read back for it: what only the GPU has is not culled as a
        // whole, but patch by patch as ever.
        let summary = match store.read::<u32>(item.key) {
            Some(words) => ShapeSummary::new(drawable, key, words, &[])?,
            None => {
                let slots = elements.1.len / item.drawable.ty.words;
                ShapeSummary {
                    key,
                    groups: vec![[0, slots]],
                    spheres: vec![[0.0, 0.0, 0.0, EVERYWHERE]],
                    detail: None,
                    slots,
                }
            }
        };
        Some(Self {
            drawable: drawable.placed(),
            elements,
            rows: None,
            summary: Arc::new(summary),
        })
    }

    /// Whether it is made of copies itself.
    pub fn is_copies(&self) -> bool {
        self.rows.is_some()
    }

    pub fn likeness(&self) -> Likeness {
        Likeness {
            ty: self.drawable.ty.name,
            copies: self.is_copies(),
            pages: (
                self.elements.1.page,
                self.rows.as_ref().map(|(_, rows)| rows.page),
            ),
            room: (
                self.rows_each().next_power_of_two(),
                self.summary.slots.next_power_of_two(),
            ),
        }
    }

    /// How many patches or pieces a view keeps room for at each place it is in.
    pub fn room(&self) -> u32 {
        self.rows_each().saturating_mul(self.summary.slots)
    }

    fn rows_each(&self) -> u32 {
        let rows = self.rows.as_ref();
        rows.map_or(1, |(_, rows)| rows.len / CopyRow::INFO.words)
    }
}

/// Values of the same [`Likeness`] which are drawn in a single view, each
/// wherever a host has a place for it. They look the way they do on their own.
pub struct JoinedValues {
    pub drawable: Drawable,
    elements: wgpu::Buffer,
    rows: Option<wgpu::Buffer>,
    rows_each: u32,
    values: Vec<PlacedValue>,
    /// The words each group starts and ends at.
    groups: Vec<[u32; 2]>,
    spheres: Vec<[f32; 4]>,
    detail: Option<PatchDetail>,
    slots: u32,
}

impl JoinedValues {
    /// Of `values`, which are all like the first. `None` if there are none.
    pub fn of<'a>(values: impl IntoIterator<Item = &'a PlaceableValue>) -> Option<Self> {
        let mut values = values.into_iter().peekable();
        let first = *values.peek()?;
        let mut joined = Self {
            drawable: first.drawable,
            elements: first.elements.0.clone(),
            rows: first.rows.as_ref().map(|(page, _)| page.clone()),
            rows_each: 0,
            values: Vec::new(),
            groups: Vec::new(),
            spheres: Vec::new(),
            detail: first.summary.detail,
            slots: 0,
        };
        let words = first.drawable.ty.prototype.map_or(1, |shape| shape.words);
        for value in values {
            debug_assert_eq!(value.likeness(), first.likeness());
            let summary = &*value.summary;
            joined.values.push(PlacedValue {
                rows: match &value.rows {
                    Some((_, rows)) => rows.offset,
                    None => PlacedValue::NO_ROWS,
                },
                count: value.rows_each(),
                groups: joined.groups.len() as u32,
            });
            let offset = value.elements.1.offset;
            let groups = summary.groups.iter();
            joined
                .groups
                .extend(groups.map(|group| group.map(|element| offset + element * words)));
            joined.spheres.extend(&summary.spheres);
            joined.rows_each = joined.rows_each.max(value.rows_each());
            joined.slots = joined.slots.max(summary.slots);
            // What holds for all of them holds for each.
            let both = joined.detail.zip(summary.detail);
            joined.detail = both.map(|(a, b)| a.and(&b));
        }
        Some(joined)
    }

    fn elements_in_groups(&self) -> u32 {
        let words = self.drawable.ty.prototype.map_or(1, |shape| shape.words);
        let groups = self.groups.iter();
        groups
            .map(|[start, end]| end.saturating_sub(*start))
            .sum::<u32>()
            / words
    }

    /// Whether they are made of copies themselves.
    pub fn is_copies(&self) -> bool {
        self.rows.is_some()
    }

    /// Adds what has to be at the `values` of [`JoinedValues::source`] to `table`.
    pub fn write(&self, table: &mut Vec<u32>) {
        table.extend_from_slice(bytemuck::cast_slice(&self.values));
        table.extend_from_slice(bytemuck::cast_slice(&self.groups));
    }

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view) takes to
    /// draw one at each [`Place`](oneiroi_shaders::Place) at `places`, both in
    /// `table`. The [`value`](oneiroi_shaders::Place::value) of a place is which of
    /// them it is. `looks` says where the constants of each are and
    /// `images` which it reads, see [`Places::looks`] and [`Places::images`].
    pub fn source<'a>(
        &'a self,
        table: &'a wgpu::Buffer,
        places: Handle,
        values: Handle,
        looks: &'a [u32],
        images: &'a [ImageId],
    ) -> DrawSource<'a> {
        DrawSource::Places(Places {
            elements: &self.elements,
            rows: self.rows.as_ref(),
            rows_each: self.rows_each,
            table,
            places,
            values,
            count: self.values.len() as u32,
            spheres: &self.spheres,
            elements_in_groups: self.elements_in_groups(),
            detail: self.detail,
            slots: self.slots,
            // Copies are left out for their size on their own as well, values not.
            min_pixels: match self.rows {
                Some(_) => MIN_PIXELS,
                None => 0.0,
            },
            looks,
            images,
        })
    }
}

/// Where each constant of `material` is on the GPU. `None` until all are.
pub fn constants_of(
    store: &Store,
    gpu: &GpuExecutor,
    material: &ItemMaterial,
) -> Option<Vec<(wgpu::Buffer, Handle)>> {
    let constants = material.constants.iter();
    constants.map(|&key| placed(store, gpu, key)).collect()
}

fn placed(store: &Store, gpu: &GpuExecutor, key: ContentKey) -> Option<(wgpu::Buffer, Handle)> {
    let handle = store.get(key)?;
    Some((gpu.whole_page(handle.page)?.clone(), handle))
}
