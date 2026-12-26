//! What the outputs of a program show: values which are drawn as they are,
//! without a mesh in between, and the materials they are drawn with.

use std::{ops::Range, sync::Arc};

use oneiroi_core::{
    engine::{Engine, Executor, Instance},
    material::{BakePlan, MaterialSettings, TextureDecl},
    node::{Drawable, NodeRegistry, PatchDetail, ShapeQuad, Topology},
    store::{ContentKey, Location},
    types::TypeInfo,
};

use super::PlacedValue;

/// A value the GPU draws as it is. For references, `key` is their rows and
/// `shape` the elements and offsets of the shape they refer to.
#[derive(Debug, Clone, Copy)]
pub struct DrawItem {
    pub key: ContentKey,
    pub drawable: Drawable,
    pub shape: Option<(ContentKey, ContentKey)>,
    /// For references, how their rows are to be read: the key of their
    /// [`ReferenceTotal`](oneiroi_core::types::ReferenceTotal).
    pub total: Option<ContentKey>,
    /// For references on points, how the shape the points are spread over is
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

/// A material of what is shown: its shader, and where its values are.
#[derive(Debug, Clone)]
pub struct ItemMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
    /// The outputs which are its values, in the order it reads them.
    pub values: Vec<ContentKey>,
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
    /// See [`DrawItem::material`]. `None` where not all of the values of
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
                let values = material
                    .values
                    .iter()
                    .map(|&output| engine.output_key_at(instance, output as usize))
                    .collect::<Option<Vec<_>>>()?;
                Some(ItemMaterial {
                    wgsl: material.wgsl.clone(),
                    structure: material.structure,
                    settings: material.settings,
                    values,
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
                    total: engine.total_key_at(instance, index),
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
        let values = self.materials.iter().flatten();
        self.drawn
            .iter()
            .map(|drawn| drawn.key)
            .chain(shapes.flat_map(|(elements, groups)| [elements, groups]))
            .chain(self.drawn.iter().filter_map(|drawn| drawn.total))
            .chain(values.flat_map(|material| material.values.iter().copied()))
    }
}

/// What drawing references needs to know of the shape they refer to, which is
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
    /// See [`Self::with_quad`].
    pub quad: Option<Box<ShapeQuad>>,
    /// How many elements the longest group has.
    pub slots: u32,
}

impl ShapeSummary {
    /// Of the prototype `drawable` refers to, whose elements are `words` in groups
    /// between `offsets`. `None` if `drawable` refers to nothing.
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
            quad: None,
            slots: slots.unwrap_or(0),
        })
    }

    /// The same with how its smallest references are drawn as a quad each, for the
    /// `words` it was made of: see [`Drawable::quad`]. Only for a shape of a single
    /// group, and only of use where references are drawn on their own: see
    /// [`draws_quads`](crate::draws_quads).
    pub fn with_quad(mut self, drawable: &Drawable, words: &[u32]) -> Self {
        if self.groups.len() == 1 {
            self.quad = (drawable.quad)(words).map(Box::new);
        }
        self
    }
}

/// From how thick a shape is on, see [`ShapeQuad::thickness`], enlarged references would stick out
/// of what they are set into so far that it is worth the time to keep them in it. A brick is
/// 0.3, blossoms, leaves and twigs are thinner.
const THICK: f32 = 0.25;

impl ShapeSummary {
    /// Whether enlarged references to it are to stay in the planes of their surfaces, see
    /// [`ReferenceArgs::settles`](crate::ReferenceArgs::settles). So they do if that is not known.
    pub fn is_thick(&self) -> bool {
        (self.quad.as_ref()).is_none_or(|quad| quad.thickness() > THICK)
    }
}

/// The radius around something nobody knows the size of.
const EVERYWHERE: f32 = 1e18;

impl ShapeSummary {
    /// Of `slots` elements only the device knows. Never read back for it: they are not
    /// culled as a whole, but patch by patch as ever.
    pub fn unknown(key: (ContentKey, ContentKey), slots: u32) -> Self {
        Self {
            key,
            groups: vec![[0, slots]],
            spheres: vec![[0.0, 0.0, 0.0, EVERYWHERE]],
            detail: None,
            quad: None,
            slots,
        }
    }
}

/// How a value of `ty`, which is no references to anything, is drawn together with others,
/// each where a host wants it: as the prototype of the references to its type, see
/// [`Drawable::placed`].
pub fn placed_alone(registry: &NodeRegistry, ty: &TypeInfo) -> Option<Drawable> {
    let references = registry.drawables().find(|drawable| {
        let shape = drawable.ty.prototype;
        drawable.scatter.is_none() && shape.is_some_and(|shape| shape.name == ty.name)
    })?;
    Some(references.placed())
}

/// Where a value is which is drawn together with others, see [`JoinedShapes`].
#[derive(Debug, Clone, Copy)]
pub struct JoinedShape<'a> {
    /// The word the elements start at, those of its shape if it is references.
    pub elements: u32,
    /// The word the rows of its references start at, and how many there are.
    pub rows: Option<(u32, u32)>,
    pub summary: &'a ShapeSummary,
}

/// What the shaders of a [placed](Drawable::placed) drawable know of the values they
/// draw together, all of the same type.
#[derive(Debug, Clone, Default)]
pub struct JoinedShapes {
    pub values: Vec<PlacedValue>,
    /// The words each group starts and ends at.
    pub groups: Vec<[u32; 2]>,
    pub spheres: Vec<[f32; 4]>,
    pub detail: Option<PatchDetail>,
    /// How many references each place has room for, as many as the largest value has.
    pub rows_each: u32,
    /// How many elements the longest group has.
    pub slots: u32,
}

impl JoinedShapes {
    /// Of `values`, whose elements are `words` long.
    pub fn new<'a>(values: impl Iterator<Item = JoinedShape<'a>>, words: u32) -> Self {
        let mut joined = Self::default();
        for value in values {
            let summary = value.summary;
            let (rows, count) = value.rows.unwrap_or((PlacedValue::NO_ROWS, 1));
            // What holds for all of them holds for each.
            joined.detail = match joined.values.is_empty() {
                true => summary.detail,
                false => joined.detail.zip(summary.detail).map(|(a, b)| a.and(&b)),
            };
            joined.values.push(PlacedValue {
                rows,
                count,
                groups: joined.groups.len() as u32,
            });
            let words = |element: u32| value.elements + element * words;
            let groups = summary.groups.iter();
            joined.groups.extend(groups.map(|group| group.map(words)));
            joined.spheres.extend(&summary.spheres);
            joined.rows_each = joined.rows_each.max(count);
            joined.slots = joined.slots.max(summary.slots);
        }
        joined
    }

    /// Adds the values and then the groups to `table`, as the shaders read them.
    pub fn write(&self, table: &mut Vec<u32>) {
        table.extend_from_slice(bytemuck::cast_slice(&self.values));
        table.extend_from_slice(bytemuck::cast_slice(&self.groups));
    }
}

/// The views `drawn` is drawn in: slices of a surface next to each other in
/// the same page, of one value which was joined, share a view; anything
/// else has a view of its own. `location` says where a value is.
pub fn slices_of(
    drawn: &[DrawItem],
    location: impl Fn(ContentKey) -> Option<Location>,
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
                && match (location(before.key), location(next.key)) {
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
