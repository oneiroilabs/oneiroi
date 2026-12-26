//! What an instance shows on the GPU: found in the main world, where the
//! engine is, and drawn in the render world, which may be a frame behind.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Weak},
};

use bevy::prelude::{Handle, Image};
use oneiroi::{
    engine::{Engine, Instance},
    gpu::{
        DeferredExecutor, DrawItem, DrawItems, GpuExecutor, ItemMaterial, Likeness, PlaceableValue,
        Placed, ShapeSummary,
        items::{slices_of, values_of},
        wgpu::Buffer,
    },
    material::{BakeDomain, BakePlan, MaterialSettings, TextureDecl},
    node::NodeRegistry,
    program::ProgramId,
    shaders::Images,
    store::{self, ContentKey, Store},
    types::{Bounds, ReferenceTotal},
};

use crate::bakes;

/// The elements and offsets of a shape which is referenced.
type ShapeKey = (ContentKey, ContentKey);

/// Such a shape, and whether it is referenced by places of a block: only those are drawn as
/// quads, which take a while to work out.
type ReferencedAs = (ShapeKey, bool);

/// The values an instance shows, and the shapes they refer to.
type ValueKeys = Vec<(Option<ContentKey>, Option<ShapeKey>)>;

/// What entities have to have in common to be drawn in one view: all but where
/// they are, the elements of their shapes and the values of their materials. Of
/// each value they show, in the order of [`DrawnLikeness::members`].
#[derive(PartialEq, Eq, Hash)]
struct LikenessKey(Vec<(Likeness, Option<LikenessMaterial>)>);

#[derive(PartialEq, Eq, Hash)]
enum LikenessMaterial {
    Live(MaterialKey),
    /// All of them share a shader, whatever they were baked from.
    Baked {
        settings: MaterialSettings,
        domain: BakeDomain,
        /// Which it is, where images are bound with each draw.
        key: Option<u64>,
    },
}

#[derive(PartialEq, Eq, Hash)]
struct MaterialKey {
    structure: u64,
    settings: MaterialSettings,
    /// Only the pages the values are in: where in them is up to each shape.
    pages: Vec<u32>,
    /// Where they are bound with each draw. Else each value has its own.
    images: Option<Box<[Option<Handle<Image>>]>>,
}

/// Says who looks alike: the same one is the same likeness.
pub struct LikenessId;

/// What is drawn, for as long as anything draws it.
#[derive(Default)]
pub struct Known {
    /// Of the shapes which are referenced.
    summaries: HashMap<ReferencedAs, Weak<ShapeSummary>>,
    /// The same for all instances which show the same. Another program with the
    /// same values can still have other materials.
    drawn: HashMap<(ProgramId, ValueKeys), Weak<Drawn>>,
    likenesses: HashMap<LikenessKey, Weak<LikenessId>>,
    /// How shaders get at images.
    pub images: Images,
}

impl Drawn {
    pub fn material(&self, at: Option<u32>) -> Option<&DrawnMaterial> {
        self.materials[at? as usize].as_ref()
    }

    /// The views of what is no references itself.
    pub fn plain_views(&self) -> impl Iterator<Item = &DrawnView> {
        self.views
            .iter()
            .filter(|view| !view.placed.is_references())
    }
}

impl Known {
    pub fn drop_unused(&mut self) {
        self.summaries
            .retain(|_, summary| summary.strong_count() > 0);
        self.drawn.retain(|_, drawn| drawn.strong_count() > 0);
        self.likenesses
            .retain(|_, likeness| likeness.strong_count() > 0);
    }
}

/// Everything it takes to draw what an instance showed at one time. Its
/// values stay in the store while it is there, so the render world can draw
/// it while the main world is at the next frame.
pub struct Drawn {
    pub views: Vec<DrawnView>,
    pub materials: Vec<Option<DrawnMaterial>>,
    /// The values of all materials, one after the other.
    pub values: Vec<(Buffer, store::Location)>,
    /// How it is drawn together with others, if it can be.
    pub likeness: Option<DrawnLikeness>,
    /// Whether any of the materials has a [`DrawnMaterial::bake`].
    pub can_be_baked: bool,
    /// The box all of it is in, if the nodes which made it can say.
    pub bounds: Option<Bounds>,
    _holder: Arc<()>,
}

pub struct DrawnView {
    pub placed: Placed,
    /// The material of each slice, in [`Drawn::materials`].
    pub materials: Vec<Option<u32>>,
}

/// How what looks alike is drawn at once.
pub struct DrawnLikeness {
    pub likeness: Arc<LikenessId>,
    /// Once every material which can be is baked.
    pub baked: Arc<LikenessId>,
    /// Another view for each.
    pub members: Vec<DrawnMember>,
}

/// A slice of a [`DrawnView`], since what is drawn at once has one material.
pub struct DrawnMember {
    pub value: PlaceableValue,
    pub material: Option<u32>,
}

pub struct DrawnMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
    /// Where its values are in [`Drawn::values`].
    pub values: Range<usize>,
    /// The images it reads, `None` where it names none.
    pub images: Box<[Option<Handle<Image>>]>,
    /// How it is baked, if it is worth it.
    pub bake: Option<DrawnBake>,
}

#[derive(Debug, Clone, Copy)]
pub struct DrawnBake {
    /// The same for whatever looks the same baked.
    pub key: u64,
    pub plan: BakePlan,
}

/// Loads the image a material names.
pub type LoadImage<'a> = &'a mut dyn FnMut(&TextureDecl) -> Option<Handle<Image>>;

struct Scene {
    key: (ProgramId, ValueKeys),
    items: DrawItems,
    holder: Arc<()>,
}

/// What an instance shows and is about to.
#[derive(Default)]
pub struct Shown {
    /// What the latest scene is of.
    program: Option<ProgramId>,
    keys: ValueKeys,
    /// The scene of the last change, until it is waited for.
    latest: Option<Scene>,
    /// The scene whose shapes are on their way from the GPU. It is finished
    /// before `latest` is begun, or something which changes every frame
    /// would never be seen.
    awaited: Option<Scene>,
    /// What is drawn meanwhile.
    pub drawn: Option<Arc<Drawn>>,
}

impl Shown {
    /// Takes over what `instance` has become. Returns whether there is
    /// anything of it the GPU can draw.
    pub fn follow(
        &mut self,
        engine: &mut Engine<DeferredExecutor>,
        registry: &NodeRegistry,
        instance: &Instance,
    ) -> bool {
        let outputs = engine.programs().get(instance.program()).outputs.len();
        let keys = (0..outputs).map(|index| {
            (
                engine.output_key_at(instance, index),
                engine.prototype_keys_at(instance, index),
            )
        });
        let program = instance.program();
        if self.program != Some(program) || !self.keys.iter().copied().eq(keys.clone()) {
            self.program = Some(program);
            self.keys.clear();
            self.keys.extend(keys);
            let items = DrawItems::of(engine, registry, instance);
            let holder = Arc::new(());
            engine.parts_mut().0.hold_all(items.keys(), &holder);
            if items.drawn.is_empty() {
                (self.latest, self.awaited, self.drawn) = (None, None, None);
            } else {
                self.latest = Some(Scene {
                    key: (program, self.keys.clone()),
                    items,
                    holder,
                });
            }
        }
        self.drawn.is_some() || self.awaited.is_some() || self.latest.is_some()
    }

    /// Asks for what the CPU has to know before the next scene is drawn.
    /// Never waits for it.
    pub fn request(&mut self, store: &Store, gpu: &mut GpuExecutor, known: &Known) {
        if self.awaited.is_none() {
            self.awaited = self.latest.take();
        }
        let Some(scene) = &self.awaited else {
            return;
        };
        let shapes = scene.items.drawn.iter();
        let shapes = shapes.filter_map(|item| referenced_as(store, item));
        let keys: Vec<ContentKey> = shapes
            .filter(|referenced| !known.summaries.contains_key(referenced))
            .flat_map(|((elements, groups), _)| [elements, groups])
            .collect();
        if !keys.is_empty() {
            gpu.request(store, &keys);
        }
    }

    /// Draws the next scene from now on if all it needs is there. Goes after
    /// [`GpuExecutor::sync`], which makes the buffers it is drawn from.
    pub fn place(
        &mut self,
        store: &Store,
        gpu: &GpuExecutor,
        known: &mut Known,
        registry: &NodeRegistry,
        load: LoadImage<'_>,
    ) {
        let Some(scene) = &self.awaited else {
            return;
        };
        let same = known.drawn.get(&scene.key).and_then(Weak::upgrade);
        let drawn = same.or_else(|| {
            let drawn = Arc::new(place(store, gpu, known, registry, scene, load)?);
            known
                .drawn
                .insert(scene.key.clone(), Arc::downgrade(&drawn));
            Some(drawn)
        });
        if drawn.is_some() {
            self.drawn = drawn;
            self.awaited = None;
        }
    }
}

fn referenced_as(store: &Store, item: &DrawItem) -> Option<ReferencedAs> {
    let total = item.total.and_then(|total| store.read(total));
    let in_places = total.is_some_and(|total| ReferenceTotal::of_words(total).places > 0);
    Some((item.shape?, in_places))
}

fn place(
    store: &Store,
    gpu: &GpuExecutor,
    known: &mut Known,
    registry: &NodeRegistry,
    scene: &Scene,
    load: LoadImage<'_>,
) -> Option<Drawn> {
    let items = &scene.items;
    let mut found: Vec<Arc<ShapeSummary>> = Vec::new();
    for item in &items.drawn {
        let Some(referenced @ (key, in_places)) = referenced_as(store, item) else {
            continue;
        };
        let same = known.summaries.get(&referenced).and_then(Weak::upgrade);
        let summary = match same {
            Some(summary) => summary,
            None => {
                let (words, offsets) = (store.read::<u32>(key.0)?, store.read::<u32>(key.1)?);
                let summary = ShapeSummary::new(&item.drawable, key, words, offsets)?;
                Arc::new(match in_places {
                    true => summary.with_quad(&item.drawable, words),
                    false => summary,
                })
            }
        };
        known.summaries.insert(referenced, Arc::downgrade(&summary));
        found.push(summary);
    }

    let mut values = Vec::new();
    let mut material = |material: &ItemMaterial| {
        let first = values.len();
        values.extend(values_of(store, gpu, material)?);
        let images: Box<[_]> = material.textures.iter().map(&mut *load).collect();
        // How large images are is not known, so a bake might be coarser.
        let plan = material.bake;
        let plan = plan.filter(|plan| plan.forced || images.is_empty());
        let bake = plan.map(|plan| DrawnBake {
            key: bakes::key(material.structure, &material.values, &images, &plan),
            plan,
        });
        Some(DrawnMaterial {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            values: first..values.len(),
            images,
            bake,
        })
    };
    let materials = items.materials.iter();
    let materials = materials
        .map(|of| of.as_ref().and_then(&mut material))
        .collect();
    let views = slices_of(&items.drawn, |key| store.get(key))
        .into_iter()
        .map(|span| {
            let slices = &items.drawn[span];
            let summary = slices[0]
                .shape
                .and_then(|shape| found.iter().find(|summary| summary.key == shape));
            let shards = Placed::of(store, gpu, slices, summary)?.shards();
            Some(shards.map(|placed| DrawnView {
                placed,
                materials: slices.iter().map(|slice| slice.material).collect(),
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let views = views.into_iter().flatten().collect();
    let materials: Vec<Option<DrawnMaterial>> = materials;
    let members = items.drawn.iter().map(|item| {
        let summary = found.iter().find(|summary| Some(summary.key) == item.shape);
        Some(DrawnMember {
            value: PlaceableValue::of(store, gpu, registry, item, summary)?,
            material: item.material,
        })
    });
    let members = members.collect::<Option<Vec<_>>>();
    let likeness = members.map(|members| likeness_of(known, members, (&materials, &values)));
    let can_be_baked = materials.iter().flatten().any(|of| of.bake.is_some());
    let mut bounds = items.drawn.iter().map(|item| store.bounds(item.key));
    let bounds = bounds.try_fold(Bounds::EMPTY, |all, bounds| Some(all.union(bounds?)));
    Some(Drawn {
        likeness,
        can_be_baked,
        bounds,
        views,
        materials,
        values,
        _holder: scene.holder.clone(),
    })
}

fn likeness_of(
    known: &mut Known,
    members: Vec<DrawnMember>,
    (materials, values): (&[Option<DrawnMaterial>], &[(Buffer, store::Location)]),
) -> DrawnLikeness {
    let slots = match known.images {
        Images::Bindless => false,
        Images::Slots => true,
    };
    let mut likeness = |baked: bool| {
        let key = members.iter().map(|DrawnMember { value, material }| {
            let drawn = material.and_then(|at| materials[at as usize].as_ref());
            let material = drawn.map(|drawn| match drawn.bake.filter(|_| baked) {
                Some(bake) => LikenessMaterial::Baked {
                    settings: drawn.settings,
                    domain: bake.plan.domain,
                    key: slots.then_some(bake.key),
                },
                None => {
                    let values = values[drawn.values.clone()].iter();
                    LikenessMaterial::Live(MaterialKey {
                        structure: drawn.structure,
                        settings: drawn.settings,
                        pages: values.map(|(_, at)| at.page).collect(),
                        images: slots.then(|| drawn.images.clone()),
                    })
                }
            });
            (value.likeness(), material)
        });
        let key = LikenessKey(key.collect());
        let likeness = known.likenesses.get(&key).and_then(Weak::upgrade);
        likeness.unwrap_or_else(|| {
            let likeness = Arc::new(LikenessId);
            known.likenesses.insert(key, Arc::downgrade(&likeness));
            likeness
        })
    };
    let (live, baked) = (likeness(false), likeness(true));
    DrawnLikeness {
        likeness: live,
        baked,
        members,
    }
}
