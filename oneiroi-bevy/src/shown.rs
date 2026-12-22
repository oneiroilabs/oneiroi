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
        DeferredExecutor, DrawItems, GpuExecutor, ItemMaterial, Placed, ShapeSummary,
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

/// What is known of the shapes which are copied, for as long as anything
/// drawn copies them.
#[derive(Default)]
pub struct Summaries(HashMap<ShapeKey, Weak<ShapeSummary>>);

impl Summaries {
    pub fn drop_unused(&mut self) {
        self.0.retain(|_, summary| summary.strong_count() > 0);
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
    _holder: Arc<()>,
}

pub struct DrawnView {
    pub placed: Placed,
    /// The material of each slice, in [`Drawn::materials`].
    pub materials: Vec<Option<u32>>,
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
    items: DrawItems,
    holder: Arc<()>,
}

/// What an instance shows and is about to.
#[derive(Default)]
pub struct Shown {
    /// What the latest scene is of: another program with the same values can
    /// still have other materials.
    program: Option<ProgramId>,
    /// The values the latest scene is made of, and the shapes they copy.
    keys: Vec<(Option<ContentKey>, Option<ShapeKey>)>,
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
        let program = Some(instance.program());
        if self.program != program || !self.keys.iter().copied().eq(keys.clone()) {
            self.program = program;
            self.keys.clear();
            self.keys.extend(keys);
            let items = DrawItems::of(engine, registry, instance);
            let holder = Arc::new(());
            engine.parts_mut().0.hold_all(items.keys(), &holder);
            if items.drawn.is_empty() {
                (self.latest, self.awaited, self.drawn) = (None, None, None);
            } else {
                self.latest = Some(Scene { items, holder });
            }
        }
        self.drawn.is_some() || self.awaited.is_some() || self.latest.is_some()
    }

    /// Asks for what the CPU has to know before the next scene is drawn.
    /// Never waits for it.
    pub fn request(&mut self, store: &Store, gpu: &mut GpuExecutor, summaries: &Summaries) {
        if self.awaited.is_none() {
            self.awaited = self.latest.take();
        }
        let Some(scene) = &self.awaited else {
            return;
        };
        let keys: Vec<ContentKey> = shapes_of(&scene.items)
            .filter(|key| !summaries.0.contains_key(key))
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
        summaries: &mut Summaries,
        load: LoadImage<'_>,
    ) {
        let Some(scene) = &self.awaited else {
            return;
        };
        if let Some(drawn) = place(store, gpu, summaries, scene, load) {
            self.drawn = Some(Arc::new(drawn));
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
    summaries: &mut Summaries,
    scene: &Scene,
    load: LoadImage<'_>,
) -> Option<Drawn> {
    let items = &scene.items;
    let mut found: Vec<Arc<ShapeSummary>> = Vec::new();
    for item in &items.drawn {
        let Some(key) = item.shape else {
            continue;
        };
        let known = summaries.0.get(&key).and_then(Weak::upgrade);
        let summary = match known {
            Some(summary) => summary,
            None => {
                let (words, offsets) = (store.read::<u32>(key.0)?, store.read::<u32>(key.1)?);
                Arc::new(ShapeSummary::new(&item.drawable, key, words, offsets)?)
            }
        };
        summaries.0.insert(key, Arc::downgrade(&summary));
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
    Some(Drawn {
        views,
        materials,
        constants,
        _holder: scene.holder.clone(),
    })
}
