//! A value of a graph which is drawn: what it is, and where in the arena.

use std::{collections::HashMap, sync::Arc};

use godot::prelude::*;
use oneiroi::{
    glam::{Affine3A, Quat, Vec3},
    material::Faces,
    node::{Drawable, Topology},
    shaders::{
        SCATTER_REFERENCE_WORDS,
        items::{DrawItem, ItemMaterial, JoinedShape, ShapeSummary},
        scatter_words,
    },
    store::{ContentKey, Store},
    types::{
        Bounds, DataType, DistributeRecipe, ReferenceRow, ReferenceTable, ReferenceTotal,
        Similarity,
    },
};

use super::{blocks::Block, draw_group::THIN_REFERENCES};
use crate::device::GodotExecutor;

/// How far something reaches whose node can not say, and only the device knows.
const UNKNOWN: f32 = 1000.0;

/// What is known of the shapes which are drawn. Many values have the same one.
pub(super) type Summaries = HashMap<(ContentKey, ContentKey), Arc<ShapeSummary>>;

/// Where in the arena a value is, and all it takes to draw it.
pub(super) struct Ready {
    /// Where its elements start, those of its shape if it is references.
    pub elements: u32,
    /// Where the rows of its references start and how many there are.
    pub rows: Option<(u32, u32)>,
    /// Where the offsets of the groups of its shape start, if it has any.
    pub groups: Option<u32>,
    /// Where those of all references are, if they are places of a block: `rows` are those of the
    /// block then.
    pub block: Option<Block>,
    /// The references are made where they are drawn.
    pub scattered: Option<Spread>,
    pub summary: Arc<ShapeSummary>,
    pub bounds: Bounds,
    /// The words each value of its material starts at.
    pub values: Vec<u32>,
    /// The words it reads, where each starts and how many.
    pub ranges: Vec<(u32, u32)>,
}

impl Ready {
    /// `made` is how many rows a surface makes itself, if it does.
    pub fn joined(&self, made: Option<u32>) -> JoinedShape<'_> {
        JoinedShape {
            elements: self.elements,
            rows: match made {
                Some(rows) => Some((0, rows)),
                None => self.rows,
            },
            summary: &self.summary,
        }
    }

    /// How many references a place needs room for, and how many patches each of them has.
    pub fn room(&self) -> (u32, u32) {
        (self.rows.map_or(1, |(_, count)| count), self.summary.slots)
    }
}

pub(super) struct Value {
    pub item: DrawItem,
    /// How it is drawn, see [`Drawable::placed`].
    pub drawable: Drawable,
    pub material: Option<ItemMaterial>,
    pub faces: Faces,
    /// `None` if there is nothing to draw, or was no room for it.
    pub ready: Option<Ready>,
    /// Keeps what it reads in the store.
    _holder: Arc<()>,
}

impl Value {
    /// Nothing is read back for it: what only the device knows is not culled as a
    /// whole, but patch by patch as ever.
    pub fn new(
        item: &DrawItem,
        drawable: Drawable,
        material: Option<&ItemMaterial>,
        store: &mut Store,
        executor: &GodotExecutor,
        summaries: &mut Summaries,
    ) -> Self {
        let values = material.map_or(&[][..], |material| &material.values);
        let shape = item.shape.into_iter().flat_map(|(a, b)| [a, b]);
        let keys = || std::iter::once(item.key).chain(shape.clone());
        let holder = Arc::new(());
        let read = keys().chain(item.total).chain(values.iter().copied());
        store.hold_all(read, &holder);
        Self {
            item: *item,
            drawable,
            material: material.cloned(),
            faces: material.map_or(Faces::Front, |material| material.settings.faces),
            ready: ready(item, &drawable, values, store, executor, summaries),
            _holder: holder,
        }
    }
}

/// How the references to `item` are kept. Known without the device, as long as it is there.
pub(super) fn total(item: &DrawItem, store: &Store) -> ReferenceTotal {
    let words = item.total.and_then(|key| store.read::<u32>(key));
    words.map_or(ReferenceTotal::default(), ReferenceTotal::of_words)
}

fn ready(
    item: &DrawItem,
    drawable: &Drawable,
    values: &[ContentKey],
    store: &Store,
    executor: &GodotExecutor,
    summaries: &mut Summaries,
) -> Option<Ready> {
    let place = |key: ContentKey| {
        let location = store.get(key)?;
        match location.len {
            // What is empty may be in no page.
            0 => Some((0, 0)),
            len => Some((executor.place(&location)?, len)),
        }
    };
    let words = |key: ContentKey| store.read::<u32>(key);
    let value = place(item.key)?;
    let stride = drawable.ty.prototype?.words;
    let key = item.shape.unwrap_or((item.key, item.key));
    let elements = place(key.0)?;
    let row_words = ReferenceRow::INFO.words;
    let references = item.shape.map(|_| (value.0, value.1 / drawable.ty.words));
    let references = references.filter(|_| item.source.is_none());
    let total = total(item, store);
    let block = references.and_then(|(start, rows)| Block::of(start, rows, total));
    let mut ranges = match (item.source, &block) {
        (Some(_), _) => Vec::new(),
        // Each view puts the places together it draws. Nothing does for lines.
        (None, Some(block)) if drawable.topology == Topology::Surface => {
            vec![(block.rows.0, block.rows.1 * row_words)]
        }
        (None, _) => vec![value],
    };
    let mut groups = None;
    let offsets = match item.shape {
        Some((_, offsets)) => {
            let at = place(offsets)?;
            ranges.extend([elements, at]);
            groups = (at.1 > 0).then_some(at.0);
            Some((words(offsets), at.1))
        }
        None => None,
    };
    // Fewer are never enlarged, and how thick the shape is takes a while to find out.
    let many = match &block {
        None if item.source.is_none() => {
            references.is_some_and(|(_, count)| count >= THIN_REFERENCES)
        }
        _ => true,
    };
    let summary = match summaries.get(&key) {
        // Of few references before.
        Some(summary)
            if many
                && summary.quad.is_none()
                && let Some(words) = words(key.0) =>
        {
            let summary = Arc::new((**summary).clone().with_quad(drawable, words));
            summaries.insert(key, summary.clone());
            summary
        }
        Some(summary) => summary.clone(),
        None => {
            let (offsets, groups) = offsets.unwrap_or((Some(&[]), 0));
            let summary = match (words(key.0), offsets) {
                (Some(words), Some(offsets)) => {
                    let summary = ShapeSummary::new(drawable, key, words, offsets)?;
                    match many {
                        true => summary.with_quad(drawable, words),
                        false => summary,
                    }
                }
                (None, Some(offsets)) => unknown_in(key, elements.1 / stride, offsets),
                (_, None) if groups <= 2 => ShapeSummary::unknown(key, elements.1 / stride),
                _ => {
                    // No node makes them there today.
                    godot_error!("oneiroi: only the device knows which shape is placed where");
                    return None;
                }
            };
            let summary = Arc::new(summary);
            summaries.insert(key, summary.clone());
            summary
        }
    };
    let scattered = item.source.map(|source| Spread {
        start: value.0,
        elements: value.1 / scatter_words(&source.ty),
        most: words(item.key).map(|words| most_points(&source, words)),
    });
    let rows = block.as_ref().map(|block| block.rows).or(references);
    let count = match scattered {
        Some(spread) => Some(spread.elements),
        None => rows.map(|(_, count)| count),
    };
    if summary.slots == 0 || count == Some(0) {
        return None;
    }
    let looked_at = || match rows {
        _ if let Some(source) = &item.source => {
            words(item.key).and_then(|words| beyond(source, words, &summary.spheres))
        }
        Some(_) => words(item.key).and_then(|rows| {
            let table = ReferenceTable::new(bytemuck::cast_slice(rows), total);
            around(table, &summary.spheres)
        }),
        None => words(item.key).and_then(|words| (item.drawable.bounds)(words)),
    };
    let bounds = store.bounds(item.key).or_else(|| {
        let (center, radius) = looked_at()?;
        Some(Bounds::centered(Vec3::splat(radius)).plus(Bounds::around([center])))
    });
    let values: Vec<_> = values
        .iter()
        .map(|key| place(*key))
        .collect::<Option<_>>()?;
    Some(Ready {
        elements: elements.0,
        rows,
        groups,
        block,
        scattered,
        summary,
        bounds: bounds.unwrap_or(Bounds::centered(Vec3::splat(UNKNOWN))),
        values: values.iter().map(|(start, _)| *start).collect(),
        ranges,
    })
}

/// Of `len` elements only the device knows, in groups between `offsets`.
fn unknown_in(key: (ContentKey, ContentKey), len: u32, offsets: &[u32]) -> ShapeSummary {
    let all = ShapeSummary::unknown(key, len);
    if offsets.is_empty() {
        return all;
    }
    let groups = offsets.windows(2).map(|pair| [pair[0], pair[1]]);
    let groups: Vec<_> = groups.collect();
    let slots = groups.iter().map(|[start, end]| end - start).max();
    ShapeSummary {
        spheres: all.spheres.repeat(groups.len()),
        slots: slots.unwrap_or(0),
        groups,
        ..all
    }
}

/// Points spread over elements, which only say how.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spread {
    pub start: u32,
    pub elements: u32,
    /// How many points there may be, if the CPU knows.
    pub most: Option<u64>,
}

/// How many points may be on `source`, whose elements are in `words`.
fn most_points(source: &Drawable, words: &[u32]) -> u64 {
    // Only surfaces are drawn, which have two parameters.
    let recipe = |element: &[u32]| {
        let recipe = &element[source.ty.words as usize..][..DistributeRecipe::INFO.words as usize];
        bytemuck::pod_read_unaligned::<DistributeRecipe>(bytemuck::cast_slice(recipe))
            .most_points(2)
    };
    words
        .chunks_exact(scatter_words(&source.ty) as usize)
        .map(recipe)
        .sum()
}

/// A sphere around all references to what is in `spheres` on points of `source`, whose
/// elements are in `words` with how they are spread and placed.
fn beyond(source: &Drawable, words: &[u32], spheres: &[[f32; 4]]) -> Option<(Vec3, f32)> {
    let each = scatter_words(&source.ty) as usize;
    let elements = words.chunks_exact(each);
    let scale =
        |element: &[u32]| f32::from_bits(element[each - SCATTER_REFERENCE_WORDS as usize]).abs();
    let largest = elements.clone().map(scale).fold(0.0, f32::max);
    let all: Vec<u32> = elements
        .flat_map(|element| &element[..source.ty.words as usize])
        .copied()
        .collect();
    let (center, radius) = (source.bounds)(&all)?;
    Some((center, radius + reach(spheres) * largest))
}

/// What Godot culls by, `EMPTY` at the origin. Never flat, or there is nothing to
/// cull by.
pub(super) fn aabb(bounds: Bounds) -> Aabb {
    let bounds = match bounds.is_empty() {
        true => Bounds::around([Vec3::ZERO]),
        false => bounds.grown(1e-3),
    };
    let [corner, size] = [bounds.min, bounds.size()].map(|of| Vector3::from_array(of.to_array()));
    Aabb::new(corner, size)
}

/// How far what is in `spheres` is from its origin at most.
pub(super) fn reach(spheres: &[[f32; 4]]) -> f32 {
    let present = spheres.iter().filter(|sphere| sphere[3] >= 0.0);
    let reach = |[x, y, z, radius]: &[f32; 4]| Vec3::new(*x, *y, *z).length() + radius;
    present.map(reach).fold(0.0, f32::max)
}

/// A sphere around all `references` of groups within `spheres`.
fn around(references: ReferenceTable<'_>, spheres: &[[f32; 4]]) -> Option<(Vec3, f32)> {
    let mut all = Bounds::EMPTY;
    for row in references.rows {
        let [x, y, z, radius] = *spheres.get(row.group as usize)?;
        if radius < 0.0 {
            continue;
        }
        let transform = &row.transform;
        let turn = Quat::from_array(transform.rotation);
        let center = turn * Vec3::new(x, y, z) * transform.scale + transform.offset;
        let reach = Vec3::splat(radius * transform.scale.abs());
        all = all.union(Bounds::centered(reach).plus(Bounds::around([center])));
    }
    for places in [references.places, references.outer] {
        if !places.is_empty() {
            let within = std::mem::replace(&mut all, Bounds::EMPTY);
            for place in places {
                let Similarity {
                    rotation,
                    offset,
                    scale,
                } = place.transform;
                let turn = Quat::from_array(rotation);
                let at =
                    Affine3A::from_scale_rotation_translation(Vec3::splat(scale), turn, offset);
                all = all.union(within.transformed(&at));
            }
        }
    }
    (!all.is_empty()).then(|| ((all.min + all.max) * 0.5, all.size().length() * 0.5))
}
