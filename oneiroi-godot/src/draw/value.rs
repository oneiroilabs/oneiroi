//! A value of a graph which is drawn: what it is, and where in the arena.

use std::{collections::HashMap, sync::Arc};

use godot::prelude::*;
use oneiroi::{
    glam::{Quat, Vec3},
    material::Faces,
    node::Drawable,
    shaders::items::{DrawItem, ItemMaterial, JoinedShape, ShapeSummary},
    store::{ContentKey, Store},
    types::{CopyRow, DataType},
};

use crate::device::GodotExecutor;

/// How far something reaches of which only the device knows how large it is.
const UNKNOWN: f32 = 1000.0;

/// What is known of the shapes which are drawn. Many values have the same one.
pub(super) type Summaries = HashMap<(ContentKey, ContentKey), Arc<ShapeSummary>>;

/// Where in the arena a value is, and all it takes to draw it.
pub(super) struct Ready {
    /// Its elements, those of its shape if it is copies.
    elements: u32,
    /// Where the rows of its copies start and how many there are.
    rows: Option<(u32, u32)>,
    summary: Arc<ShapeSummary>,
    /// Center and radius.
    pub bounds: (Vec3, f32),
    /// The words each constant of its material starts at.
    pub constants: Vec<u32>,
    /// The words it reads, where each starts and how many.
    pub ranges: Vec<(u32, u32)>,
}

impl Ready {
    pub fn joined(&self) -> JoinedShape<'_> {
        JoinedShape {
            elements: self.elements,
            rows: self.rows,
            summary: &self.summary,
        }
    }

    /// How many copies a place needs room for, and how many patches each of them has.
    pub fn room(&self) -> (u32, u32) {
        (self.rows.map_or(1, |(_, count)| count), self.summary.slots)
    }
}

pub(super) struct Value {
    pub item: DrawItem,
    /// How it is drawn, see [`Drawable::placed`].
    pub drawable: Drawable,
    /// The structure of its material and the constants that reads.
    pub material: Option<(u64, Vec<ContentKey>)>,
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
        let constants = material.map_or(&[][..], |material| &material.constants);
        let shape = item.shape.into_iter().flat_map(|(a, b)| [a, b]);
        let keys = || std::iter::once(item.key).chain(shape.clone());
        let holder = Arc::new(());
        store.hold_all(keys().chain(constants.iter().copied()), &holder);
        Self {
            item: *item,
            drawable,
            material: material.map(|material| (material.structure, material.constants.clone())),
            faces: material.map_or(Faces::Front, |material| material.settings.faces),
            ready: ready(item, &drawable, constants, store, executor, summaries),
            _holder: holder,
        }
    }
}

fn ready(
    item: &DrawItem,
    drawable: &Drawable,
    constants: &[ContentKey],
    store: &Store,
    executor: &GodotExecutor,
    summaries: &mut Summaries,
) -> Option<Ready> {
    let place = |key: ContentKey| {
        let handle = store.get(key)?;
        match handle.len {
            // What is empty may be in no page.
            0 => Some((0, 0)),
            len => Some((executor.place(&handle)?, len)),
        }
    };
    let words = |key: ContentKey| store.read::<u32>(key);
    let value = place(item.key)?;
    let stride = drawable.ty.prototype?.words;
    let key = item.shape.unwrap_or((item.key, item.key));
    let elements = place(key.0)?;
    let mut ranges = vec![value];
    let offsets = match item.shape {
        Some((_, offsets)) => {
            let at = place(offsets)?;
            ranges.extend([elements, at]);
            Some((words(offsets), at.1))
        }
        None => None,
    };
    let summary = match summaries.get(&key) {
        Some(summary) => summary.clone(),
        None => {
            let (offsets, groups) = offsets.unwrap_or((Some(&[]), 0));
            let summary = match (words(key.0), offsets) {
                (Some(words), Some(offsets)) => ShapeSummary::new(drawable, key, words, offsets)?,
                (None, Some(offsets)) => unknown_in(key, elements.1 / stride, offsets),
                (_, None) if groups <= 2 => ShapeSummary::unknown(key, elements.1 / stride),
                _ => {
                    // No node makes them there today.
                    godot_error!("oneiroi: only the device knows which shape is copied where");
                    return None;
                }
            };
            let summary = Arc::new(summary);
            summaries.insert(key, summary.clone());
            summary
        }
    };
    let rows = item.shape.map(|_| (value.0, value.1 / drawable.ty.words));
    if summary.slots == 0 || rows.is_some_and(|(_, count)| count == 0) {
        return None;
    }
    let bounds = match rows {
        Some(_) => words(item.key).and_then(|rows| around(rows, &summary.spheres)),
        None => words(item.key).and_then(|words| (item.drawable.bounds)(words)),
    };
    let constants: Vec<_> = constants
        .iter()
        .map(|key| place(*key))
        .collect::<Option<_>>()?;
    ranges.extend(&constants);
    Some(Ready {
        elements: elements.0,
        rows,
        summary,
        bounds: bounds.unwrap_or((Vec3::ZERO, UNKNOWN)),
        constants: constants.iter().map(|(start, _)| *start).collect(),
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

/// A sphere around all copies `rows` make of groups within `spheres`.
fn around(rows: &[u32], spheres: &[[f32; 4]]) -> Option<(Vec3, f32)> {
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for row in rows.as_chunks::<{ CopyRow::INFO.words as usize }>().0 {
        let row: CopyRow = bytemuck::pod_read_unaligned(bytemuck::cast_slice(row));
        let [x, y, z, radius] = *spheres.get(row.group as usize)?;
        if radius < 0.0 {
            continue;
        }
        let transform = row.transform;
        let turn = Quat::from_array(transform.rotation);
        let offset = transform.offset;
        let center = turn * Vec3::new(x, y, z) * transform.scale + offset;
        let reach = Vec3::splat(radius * transform.scale.abs());
        low = low.min(center - reach);
        high = high.max(center + reach);
    }
    (low.x <= high.x).then(|| ((low + high) * 0.5, (high - low).length() * 0.5))
}
