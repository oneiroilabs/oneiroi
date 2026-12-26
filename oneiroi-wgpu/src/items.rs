//! Where on the GPU the values are which an instance shows.

use std::sync::Arc;

use oneiroi_core::{
    node::{Drawable, NodeRegistry},
    store::{ContentKey, Location, MOST_BOUND_WORDS, Store},
    types::{DataType, ReferenceRow, ReferenceTotal},
};
pub use oneiroi_shaders::items::{DrawItem, DrawItems, ItemMaterial, ShapeSummary, slices_of};
use oneiroi_shaders::items::{JoinedShape, JoinedShapes, placed_alone};

use crate::{
    draw::{DrawSource, Places, Prototype, References, Scattered},
    executor::GpuExecutor,
    images::ImageId,
};

/// How many references on points a view draws at most, a row for each group of
/// their shape: 40 bytes each.
const SCATTER_ROOM: u32 = 1 << 18;

/// How many pixels apart points on a surface are where they fade out.
const SCATTER_FADE: f32 = 6.0;

/// References smaller than this many pixels across are too small to see.
const MIN_PIXELS: f32 = 1.0;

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
    elements: (wgpu::Buffer, Location),
    /// Of references which are places of a block.
    /// See [`References::places`] and [`References::outer`].
    places: u32,
    outer: u32,
    shape: Option<PlacedShape>,
    source: Option<Drawable>,
}

/// The shape references stand for, see [`Prototype`].
#[derive(Clone)]
struct PlacedShape {
    elements: (wgpu::Buffer, Location),
    groups: (wgpu::Buffer, Location),
    summary: Arc<ShapeSummary>,
}

impl PlacedShape {
    fn prototype(&self) -> Prototype<'_> {
        Prototype {
            elements: (&self.elements.0, self.elements.1),
            groups: (&self.groups.0, self.groups.1),
            spheres: &self.summary.spheres,
            detail: self.summary.detail,
            quad: self.summary.quad.as_deref(),
            slots: self.summary.slots,
        }
    }
}

impl Placed {
    /// All of `slices`, one after the other in the same page, see
    /// [`slices_of`]. `summary` is the one of the shape they refer to, if they
    /// do. `None` while any of it is missing. Call [`GpuExecutor::sync`]
    /// first.
    pub fn of(
        store: &Store,
        gpu: &GpuExecutor,
        slices: &[DrawItem],
        summary: Option<&Arc<ShapeSummary>>,
    ) -> Option<Self> {
        let first = slices.first()?;
        // Rows can be drawn from a page of any size, see [`Placed::shards`].
        let location = store.get(first.key)?;
        let page = match first.shape {
            Some(_) => gpu.page(location.page)?.clone(),
            None => placed(store, gpu, first.key)?.0,
        };
        let last = store.get(slices[slices.len() - 1].key)?;
        let (places, outer) = match first.total {
            Some(total) => {
                let total = ReferenceTotal::of_words(store.read(total)?);
                (total.places, total.outer)
            }
            None => (0, 0),
        };
        // All of it is bound at once, only plain rows are drawn in shards which are.
        if places > 0 && location.len > MOST_BOUND_WORDS {
            return None;
        }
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
            Some((at - location.offset) / slice.drawable.ty.words)
        };
        Some(Self {
            drawable: first.drawable,
            key: first.key,
            slices: slices.iter().map(start).collect::<Option<_>>()?,
            elements: (
                page,
                Location {
                    len: last.offset + last.len - location.offset,
                    ..location
                },
            ),
            places,
            outer,
            shape,
            source: first.source,
        })
    }

    /// What each view draws of it: all of it, unless there are more references than
    /// [`References::MOST`].
    pub fn shards(self) -> impl Iterator<Item = Self> {
        let words = References::MOST * ReferenceRow::INFO.words;
        let len = self.elements.1.len;
        // Places of a block are few rows for many references, and the ones which are seen
        // are thinned out to fit.
        let shards = match self.is_references() && self.places == 0 {
            true => len.div_ceil(words).max(1),
            false => 1,
        };
        (0..shards).map(move |shard| {
            let mut placed = self.clone();
            if shards > 1 {
                let start = shard * words;
                let end = len.min(start + words);
                placed.key = ContentKey::derive_slice(start, end, &[self.key]);
                placed.elements.1.offset += start;
                placed.elements.1.len = end - start;
            }
            placed
        })
    }

    /// Whether it is references which every view draws the same of, unlike those on
    /// points: a [`PlaceableValue`] can be made of it.
    pub fn is_references(&self) -> bool {
        self.shape.is_some() && self.source.is_none()
    }

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view)
    /// takes.
    pub fn source(&self) -> DrawSource<'_> {
        let (page, location) = &self.elements;
        let Some(shape) = &self.shape else {
            return DrawSource::Elements(page, *location);
        };
        let known_by = shape.summary.key;
        let shape = shape.prototype();
        match &self.source {
            Some(source) => DrawSource::Scattered(Scattered {
                source,
                elements: (page, *location),
                shape,
                room: SCATTER_ROOM,
                fade: SCATTER_FADE,
                min_pixels: MIN_PIXELS,
            }),
            None => DrawSource::References(References {
                rows: (page, *location),
                places: self.places,
                outer: self.outer,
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
    /// Those of its shape if it is references.
    elements: (wgpu::Buffer, Location),
    /// Of the references it is made of, if it is.
    rows: Option<(wgpu::Buffer, Location)>,
    summary: Arc<ShapeSummary>,
}

/// What has to be the same of values to be drawn in one view, besides what a
/// host knows of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Likeness {
    /// The name of the type they are drawn as, and whether they are references.
    ty: &'static str,
    references: bool,
    /// The pages of the elements and the rows.
    pages: (u32, Option<u32>),
    /// Every place has room for as many references and patches as the largest value
    /// has, so large ones stay among themselves: the next power of two of both.
    room: (u32, u32),
}

impl PlaceableValue {
    /// The value `item` shows. `summary` is the one of the shape it refers to, if it
    /// does. `None` for references on points, which each view makes for itself, for references
    /// which are places of a block, which fill a view on their own, and while it is
    /// missing. Call [`GpuExecutor::sync`] first.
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
        let total = item.total.and_then(|total| store.read(total));
        if total.is_some_and(|total| ReferenceTotal::of_words(total).places > 0) {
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
        let drawable = placed_alone(registry, &item.drawable.ty)?;
        let elements = placed(store, gpu, item.key)?;
        let key = (item.key, item.key);
        let summary = match store.read::<u32>(item.key) {
            Some(words) => ShapeSummary::new(&drawable, key, words, &[])?,
            None => ShapeSummary::unknown(key, elements.1.len / item.drawable.ty.words),
        };
        Some(Self {
            drawable,
            elements,
            rows: None,
            summary: Arc::new(summary),
        })
    }

    /// Whether it is made of references itself.
    pub fn is_references(&self) -> bool {
        self.rows.is_some()
    }

    pub fn likeness(&self) -> Likeness {
        Likeness {
            ty: self.drawable.ty.name,
            references: self.is_references(),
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
        rows.map_or(1, |(_, rows)| rows.len / ReferenceRow::INFO.words)
    }
}

/// Values of the same [`Likeness`] which are drawn in a single view, each
/// wherever a host has a place for it. They look the way they do on their own.
pub struct JoinedValues {
    pub drawable: Drawable,
    elements: wgpu::Buffer,
    rows: Option<wgpu::Buffer>,
    shapes: JoinedShapes,
}

impl JoinedValues {
    /// Of `values`, which are all like the first. `None` if there are none.
    pub fn of<'a>(values: impl IntoIterator<Item = &'a PlaceableValue>) -> Option<Self> {
        let mut values = values.into_iter().peekable();
        let first = *values.peek()?;
        let words = first.drawable.ty.prototype.map_or(1, |shape| shape.words);
        let shapes = values.map(|value| {
            debug_assert_eq!(value.likeness(), first.likeness());
            let rows = value.rows.as_ref();
            JoinedShape {
                elements: value.elements.1.offset,
                rows: rows.map(|(_, rows)| (rows.offset, value.rows_each())),
                summary: &value.summary,
            }
        });
        Some(Self {
            drawable: first.drawable,
            elements: first.elements.0.clone(),
            rows: first.rows.as_ref().map(|(page, _)| page.clone()),
            shapes: JoinedShapes::new(shapes, words),
        })
    }

    fn elements_in_groups(&self) -> u32 {
        let words = self.drawable.ty.prototype.map_or(1, |shape| shape.words);
        let groups = self.shapes.groups.iter();
        groups
            .map(|[start, end]| end.saturating_sub(*start))
            .sum::<u32>()
            / words
    }

    /// Whether they are made of references themselves.
    pub fn is_references(&self) -> bool {
        self.rows.is_some()
    }

    /// Adds what has to be at the `values` of [`JoinedValues::source`] to `table`.
    pub fn write(&self, table: &mut Vec<u32>) {
        self.shapes.write(table);
    }

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view) takes to
    /// draw one at each [`Place`](oneiroi_shaders::Place) at `places`, both in
    /// `table`. The [`value`](oneiroi_shaders::Place::value) of a place is which of
    /// them it is. `own_values` says where the values of each are and
    /// `images` which it reads, see [`Places::own_values`] and [`Places::images`].
    pub fn source<'a>(
        &'a self,
        table: &'a wgpu::Buffer,
        places: Location,
        values: Location,
        own_values: &'a [u32],
        images: &'a [ImageId],
    ) -> DrawSource<'a> {
        DrawSource::Places(Places {
            elements: &self.elements,
            rows: self.rows.as_ref(),
            rows_each: self.shapes.rows_each,
            table,
            places,
            values,
            count: self.shapes.values.len() as u32,
            spheres: &self.shapes.spheres,
            elements_in_groups: self.elements_in_groups(),
            detail: self.shapes.detail,
            slots: self.shapes.slots,
            // References are left out for their size on their own as well, values not.
            min_pixels: match self.rows {
                Some(_) => MIN_PIXELS,
                None => 0.0,
            },
            own_values,
            images,
        })
    }
}

/// Where each value of `material` is on the GPU. `None` until all are.
pub fn values_of(
    store: &Store,
    gpu: &GpuExecutor,
    material: &ItemMaterial,
) -> Option<Vec<(wgpu::Buffer, Location)>> {
    let values = material.values.iter();
    values.map(|&key| placed(store, gpu, key)).collect()
}

fn placed(store: &Store, gpu: &GpuExecutor, key: ContentKey) -> Option<(wgpu::Buffer, Location)> {
    let location = store.get(key)?;
    Some((gpu.whole_page(location.page)?.clone(), location))
}
