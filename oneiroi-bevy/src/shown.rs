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
        DeferredExecutor, DrawItems, GpuExecutor, ItemMaterial, Placed, PlacedCopies, ShapeSummary,
        items::{constants_of, slices_of},
        wgpu::Buffer,
    },
    material::{MaterialSettings, TextureDecl},
    node::NodeRegistry,
    program::ProgramId,
    store::{self, ContentKey, Store},
};

/// The elements and offsets of a shape which is copied.
type ShapeKey = (ContentKey, ContentKey);

/// The values an instance shows, and the shapes they copy.
type ValueKeys = Vec<(Option<ContentKey>, Option<ShapeKey>)>;

/// What entities have to have in common to be drawn in one view: all but where
/// they are, the elements of their shapes and the values of their materials. Of each value they show, in the
/// order of [`DrawnLook::copies`].
#[derive(PartialEq, Eq, Hash)]
struct LookKey(Vec<(&'static str, u32, u32, Option<MaterialKey>)>);

#[derive(PartialEq, Eq, Hash)]
struct MaterialKey {
    structure: u64,
    settings: MaterialSettings,
    /// Only the pages the constants are in: where in them is up to each shape.
    pages: Vec<u32>,
    images: Box<[Option<Handle<Image>>]>,
}

/// Says who looks alike: the same one is the same look.
pub struct Look;

/// What is drawn, for as long as anything draws it.
#[derive(Default)]
pub struct Known {
    /// Of the shapes which are copied.
    summaries: HashMap<ShapeKey, Weak<ShapeSummary>>,
    /// The same for all instances which show the same. Another program with the
    /// same values can still have other materials.
    drawn: HashMap<(ProgramId, ValueKeys), Weak<Drawn>>,
    looks: HashMap<LookKey, Weak<Look>>,
}

impl Drawn {
    /// Where the constants of `material` are.
    pub fn constants_of(&self, material: Option<u32>) -> &[(Buffer, store::Handle)] {
        let of = material.and_then(|at| self.materials[at as usize].as_ref());
        of.map_or(&[], |of| &self.constants[of.constants.clone()])
    }
}

impl Known {
    pub fn drop_unused(&mut self) {
        self.summaries
            .retain(|_, summary| summary.strong_count() > 0);
        self.drawn.retain(|_, drawn| drawn.strong_count() > 0);
        self.looks.retain(|_, look| look.strong_count() > 0);
    }
}

/// Everything it takes to draw what an instance showed at one time. Its
/// values stay in the store while it is there, so the render world can draw
/// it while the main world is at the next frame.
pub struct Drawn {
    pub views: Vec<DrawnView>,
    pub materials: Vec<Option<DrawnMaterial>>,
    /// The constants of all materials, one after the other.
    pub constants: Vec<(Buffer, store::Handle)>,
    /// How it is drawn together with others, if it can be.
    pub look: Option<DrawnLook>,
    _holder: Arc<()>,
}

pub struct DrawnView {
    pub placed: Placed,
    /// The material of each slice, in [`Drawn::materials`].
    pub materials: Vec<Option<u32>>,
}

/// How what looks alike is drawn at once.
pub struct DrawnLook {
    pub look: Arc<Look>,
    /// Another view for each.
    pub copies: Vec<DrawnCopies>,
}

/// A slice of a [`DrawnView`], since copies have one material each.
pub struct DrawnCopies {
    pub placed: PlacedCopies,
    pub material: Option<u32>,
}

pub struct DrawnMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
    /// Where its constants are in [`Drawn::constants`].
    pub constants: Range<usize>,
    /// The images it reads, `None` where it names none.
    pub images: Box<[Option<Handle<Image>>]>,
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
        let keys: Vec<ContentKey> = shapes_of(&scene.items)
            .filter(|key| !known.summaries.contains_key(key))
            .flat_map(|(elements, groups)| [elements, groups])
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

fn shapes_of(items: &DrawItems) -> impl Iterator<Item = ShapeKey> {
    items.drawn.iter().filter_map(|item| item.shape)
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
        let Some(key) = item.shape else {
            continue;
        };
        let same = known.summaries.get(&key).and_then(Weak::upgrade);
        let summary = match same {
            Some(summary) => summary,
            None => {
                let (words, offsets) = (store.read::<u32>(key.0)?, store.read::<u32>(key.1)?);
                Arc::new(ShapeSummary::new(&item.drawable, key, words, offsets)?)
            }
        };
        known.summaries.insert(key, Arc::downgrade(&summary));
        found.push(summary);
    }

    let mut constants = Vec::new();
    let mut material = |material: &ItemMaterial| {
        let first = constants.len();
        constants.extend(constants_of(store, gpu, material)?);
        Some(DrawnMaterial {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants: first..constants.len(),
            images: material.textures.iter().map(&mut *load).collect(),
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
            Some(DrawnView {
                placed: Placed::of(store, gpu, slices, summary)?,
                materials: slices.iter().map(|slice| slice.material).collect(),
            })
        })
        .collect::<Option<_>>()?;
    let materials: Vec<Option<DrawnMaterial>> = materials;
    let look = look_of(store, gpu, known, registry, items, (&materials, &constants));
    Some(Drawn {
        look,
        views,
        materials,
        constants,
        _holder: scene.holder.clone(),
    })
}

fn look_of(
    store: &Store,
    gpu: &GpuExecutor,
    known: &mut Known,
    registry: &NodeRegistry,
    items: &DrawItems,
    (materials, constants): (&[Option<DrawnMaterial>], &[(Buffer, store::Handle)]),
) -> Option<DrawnLook> {
    let copies = items.drawn.iter().map(|item| {
        let drawable = PlacedCopies::drawable(registry, &item.drawable.ty)?;
        Some(DrawnCopies {
            placed: PlacedCopies::of(store, gpu, item, drawable)?,
            material: item.material,
        })
    });
    let copies: Vec<DrawnCopies> = copies.collect::<Option<_>>()?;
    let key = copies.iter().map(|DrawnCopies { placed, material }| {
        let material = material.and_then(|at| {
            let drawn = materials[at as usize].as_ref()?;
            Some(MaterialKey {
                structure: drawn.structure,
                settings: drawn.settings,
                pages: constants[drawn.constants.clone()]
                    .iter()
                    .map(|(_, at)| at.page)
                    .collect(),
                images: drawn.images.clone(),
            })
        });
        // Every copy of a view has room for as many patches as the largest, so
        // large ones stay among themselves.
        let slots = placed.slots().next_power_of_two();
        (placed.drawable.ty.name, placed.page(), slots, material)
    });
    let key = LookKey(key.collect());
    let look = known.looks.get(&key).and_then(Weak::upgrade);
    let look = look.unwrap_or_else(|| {
        let look = Arc::new(Look);
        known.looks.insert(key, Arc::downgrade(&look));
        look
    });
    Some(DrawnLook { look, copies })
}
