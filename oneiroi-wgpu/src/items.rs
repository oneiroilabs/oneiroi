//! What the outputs of a program show: values which are drawn as they are,
//! without a mesh in between, and the materials they are drawn with.

use std::{ops::Range, sync::Arc};

use oneiroi_core::{
    engine::{Engine, Executor, Instance},
    material::{BakePlan, MaterialSettings, TextureDecl},
    node::{Drawable, NodeRegistry, SingleStep, Topology},
    store::{ContentKey, Handle, Store},
    types::TypeInfo,
};

use crate::{
    draw::{CopiedShape, Copies, DrawSource, GroupOffsets, Scattered},
    executor::GpuExecutor,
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

/// The sphere around nothing.
const NOTHING: [f32; 4] = [0.0, 0.0, 0.0, -1.0];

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
    /// Center and radius around each group, a negative radius for an
    /// empty one.
    pub spheres: Vec<[f32; 4]>,
    /// See [`Drawable::single_step`].
    pub single_step: Option<SingleStep>,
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
                    None => NOTHING,
                }
            })
            .collect();
        let slots = ranges.iter().map(|range| range.len() as u32).max();
        Some(Self {
            key,
            spheres,
            single_step: (drawable.single_step)(words),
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
            offsets: GroupOffsets::Elements,
            spheres: &self.summary.spheres,
            single_step: self.summary.single_step,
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
        let (page, handle) = placed(store, gpu, first.key)?;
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

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view)
    /// takes.
    pub fn source(&self) -> DrawSource<'_> {
        let (page, handle) = &self.elements;
        let Some(shape) = &self.shape else {
            return DrawSource::Elements(page, *handle);
        };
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
                numbered: false,
            }),
        }
    }
}

/// A value which can be drawn as a copy, in any place a host has for it.
#[derive(Clone)]
pub struct PlacedCopies {
    /// How copies of it are drawn.
    pub drawable: Drawable,
    elements: (wgpu::Buffer, Handle),
    /// Around all of it.
    sphere: [f32; 4],
    single_step: Option<SingleStep>,
    slots: u32,
}

impl PlacedCopies {
    /// How copies of values of type `ty` are drawn, if there are any.
    pub fn drawable<'a>(registry: &'a NodeRegistry, ty: &TypeInfo) -> Option<&'a Drawable> {
        registry.drawables().find(|drawable| {
            let shape = drawable.ty.prototype;
            drawable.scatter.is_none() && shape.is_some_and(|shape| shape.name == ty.name)
        })
    }

    /// Copies of `item`, drawn by `drawable`. `None` for what is made of copies
    /// itself, and while it is missing. Call [`GpuExecutor::sync`] first.
    pub fn of(
        store: &Store,
        gpu: &GpuExecutor,
        item: &DrawItem,
        drawable: &Drawable,
    ) -> Option<Self> {
        if item.shape.is_some() || item.source.is_some() {
            return None;
        }
        let elements = placed(store, gpu, item.key)?;
        let slots = elements.1.len / item.drawable.ty.words;
        // Never read back for it: what only the GPU has is not culled as a
        // whole, but patch by patch as ever.
        let (sphere, single_step) = match store.read::<u32>(item.key) {
            Some(words) => {
                let summary = ShapeSummary::new(drawable, (item.key, item.key), words, &[])?;
                (summary.spheres[0], summary.single_step)
            }
            None => ([0.0, 0.0, 0.0, EVERYWHERE], None),
        };
        Some(Self {
            drawable: *drawable,
            elements,
            sphere,
            single_step,
            slots,
        })
    }

    /// The page its elements are in: only copies in the same one can be joined.
    pub fn page(&self) -> u32 {
        self.elements.1.page
    }

    /// How many patches or pieces a single copy has.
    pub fn slots(&self) -> u32 {
        self.slots
    }
}

/// Values of one type in one page which are drawn in a single view, each
/// wherever a host has a row for it. They look the way they do on their own.
pub struct JoinedCopies {
    pub drawable: Drawable,
    /// All of the page up to the end of the last of them.
    elements: (wgpu::Buffer, Handle),
    /// The words each starts and ends at.
    groups: Vec<u32>,
    spheres: Vec<[f32; 4]>,
    single_step: Option<SingleStep>,
    slots: u32,
}

impl JoinedCopies {
    /// Of `values`, which all have the type and the page of the first. `None`
    /// if there are none.
    pub fn of<'a>(values: impl IntoIterator<Item = &'a PlacedCopies>) -> Option<Self> {
        let mut values = values.into_iter().peekable();
        let first = *values.peek()?;
        let mut joined = Self {
            drawable: first.drawable,
            elements: (
                first.elements.0.clone(),
                Handle {
                    page: first.elements.1.page,
                    offset: 0,
                    len: 0,
                },
            ),
            groups: Vec::new(),
            spheres: Vec::new(),
            single_step: first.single_step,
            slots: 0,
        };
        for value in values {
            debug_assert_eq!(value.elements.0, joined.elements.0);
            let Handle { offset, len, .. } = value.elements.1;
            let all = &mut joined.elements.1.len;
            *all = (*all).max(offset + len);
            joined.groups.extend([offset, offset + len]);
            // What is between one and the next is a group nobody copies.
            joined.spheres.extend([value.sphere, NOTHING]);
            joined.slots = joined.slots.max(value.slots);
            // The worst of all of them holds for each.
            let both = joined.single_step.zip(value.single_step);
            joined.single_step = both.map(|(a, b)| SingleStep {
                error: a.error.max(b.error),
                longest_line: a.longest_line.max(b.longest_line),
            });
        }
        Some(joined)
    }

    /// The [`group`](oneiroi_core::types::CopyRow::group) of the rows of the
    /// value which was `index`th.
    pub fn group(index: usize) -> u32 {
        2 * index as u32
    }

    /// What has to be at the `groups` of [`JoinedCopies::source`].
    pub fn groups(&self) -> &[u32] {
        &self.groups
    }

    /// What [`DrawStage::prepare_view`](crate::DrawStage::prepare_view) takes to
    /// draw one for each [`CopyRow`](oneiroi_core::types::CopyRow) at `rows`,
    /// both in `buffer`. Materials know each by the `first` of its row.
    pub fn source<'a>(
        &'a self,
        buffer: &'a wgpu::Buffer,
        rows: Handle,
        groups: Handle,
    ) -> DrawSource<'a> {
        DrawSource::Copies(Copies {
            rows: (buffer, rows),
            shape: CopiedShape {
                elements: (&self.elements.0, self.elements.1),
                groups: (buffer, groups),
                offsets: GroupOffsets::Words,
                spheres: &self.spheres,
                single_step: self.single_step,
                slots: self.slots,
            },
            // None is left out for its size on its own either.
            min_pixels: 0.0,
            numbered: true,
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
    Some((gpu.page(handle.page)?.clone(), handle))
}
