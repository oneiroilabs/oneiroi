//! Bakes the materials of instances into images, once for all cameras and shadow
//! maps, see [`oneiroi::gpu::bake`]. A material is drawn live until it is baked and
//! every shader for that is there, so nothing waits for it.

use std::hash::{DefaultHasher, Hash, Hasher};

use bevy::{
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::{
        ExtractSchedule, RenderApp,
        render_asset::RenderAssets,
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
    },
};
use oneiroi::{
    gpu::{
        SharedMaterial,
        bake::{BakeMaterial, Baker},
        images::{ImageId, Images, image_access},
        shader::{self, Looks},
        wgpu::{self, TextureView},
    },
    material::{AlphaMode, BAKED_ORDER, BakeDomain, BakePlan, MaterialSettings, baked_material},
    node::{Drawable, Topology},
    store,
};

use crate::{
    render::{self, Extracted, Placement, Stages},
    shadows::Shadows,
    shown::{Drawn, DrawnMaterial},
    textures::{GpuTextures, ImageOf, StageTextures},
};

/// For how many frames a material has to stay as it is to be baked. One which is
/// animated never does.
const STILL: u32 = 10;

/// For how many frames the bake of a material nothing shows is kept.
const KEPT: u32 = 120;

/// How much is baked in a frame at most, unless a single bake is more: as many
/// texels as 1024² are in each of its three images, which take 1.3 ms.
const TEXELS: u64 = 3 << 20;
/// And how many bakes: each has passes of its own for its images and their mips.
const BAKES: usize = 8;

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<Bakes>().add_systems(
        ExtractSchedule,
        update.after(render::extract).before(render::find_copies),
    );
}

/// The materials which are baked, or will be.
#[derive(Resource, Default)]
pub struct Bakes {
    baker: Option<Baker>,
    /// What bakes read and what they are baked into. Every camera has the latter
    /// among its own images as well.
    images: Option<Images>,
    textures: StageTextures,
    /// By [`DrawnBake::key`](crate::shown::DrawnBake::key).
    known: HashMap<u64, Known>,
    /// Which bakes had their say when room was given out the last time, and how
    /// much there was.
    admitted: (Vec<(u64, BakePlan)>, u64),
    shaders: HashMap<(MaterialSettings, BakeDomain), SharedMaterial>,
    /// The shaders which are there.
    ready: HashSet<Shader>,
    /// Counts up with every material which is baked for the first time.
    changes: u64,
}

struct Known {
    plan: BakePlan,
    /// For how many frames it was shown, and since when it is not.
    still: u32,
    unused: u32,
    has_room: bool,
    baked: Option<Baked>,
}

struct Baked {
    /// In the order the shader of baked materials reads them.
    views: [TextureView; 3],
    /// See [`Bakes::changes`].
    change: u64,
    /// The changes the images it was baked from are of.
    from: Vec<u64>,
}

/// A shader which draws something with a baked material.
#[derive(PartialEq, Eq, Hash)]
struct Shader {
    drawable: (&'static str, bool),
    material: (MaterialSettings, BakeDomain),
    looks: Looks,
}

impl Bakes {
    /// Image `at` of the bake `key`, and the number of the change it is from.
    pub fn view(&self, key: u64, at: u8) -> Option<(u64, Option<TextureView>)> {
        let baked = self.known.get(&key)?.baked.as_ref()?;
        Some((baked.change, Some(baked.views[at as usize].clone())))
    }

    /// The shader baked materials with the settings of `material` share.
    pub fn shader(&self, material: &DrawnMaterial) -> Option<&SharedMaterial> {
        let domain = material.bake.as_ref()?.plan.domain;
        self.shaders.get(&(material.settings, domain))
    }

    /// Where the constant the shader of a baked `material` reads is, if it reads
    /// one.
    pub fn constant(&self, material: &DrawnMaterial) -> Option<(wgpu::Buffer, store::Handle)> {
        let bake = material.bake.as_ref()?;
        match bake.plan.domain {
            BakeDomain::SurfaceUv => None,
            BakeDomain::Meters => self.baker.as_ref()?.period(bake.key),
        }
    }

    /// Whether nothing is about to be baked.
    #[cfg(test)]
    pub fn rest(&self) -> bool {
        self.known
            .values()
            .all(|known| known.unused > 0 || known.still >= STILL + 2)
            && self
                .known
                .values()
                .all(|known| known.unused > 0 || !known.has_room || known.baked.is_some())
    }

    /// Counts what `instances` show, and forgets what nothing did for long.
    fn see(&mut self, instances: &[Placement]) {
        for known in self.known.values_mut() {
            known.unused += 1;
        }
        for drawn in distinct(instances) {
            for bake in drawn.materials.iter().flatten().filter_map(|of| of.bake) {
                let known = self.known.entry(bake.key).or_insert(Known {
                    plan: bake.plan,
                    still: 0,
                    unused: 1,
                    has_room: false,
                    baked: None,
                });
                // Many instances show it.
                if known.unused > 0 {
                    known.unused = 0;
                    known.still = known.still.saturating_add(1);
                }
            }
        }
        // One which is animated is another in every frame.
        self.known.retain(|_, known| match known.still < STILL {
            true => known.unused == 0,
            false => known.unused < KEPT,
        });
    }

    /// Finds which bakes have room, and drops the images of the others.
    fn admit(&mut self, budget: u64) {
        let (Some(baker), Some(images)) = (&mut self.baker, &mut self.images) else {
            return;
        };
        let wanted = self.known.iter().filter(|(_, known)| known.still >= STILL);
        let mut wanted: Vec<(u64, BakePlan)> =
            wanted.map(|(&key, known)| (key, known.plan)).collect();
        wanted.sort_unstable_by_key(|&(key, _)| key);
        if self.admitted.0 == wanted && self.admitted.1 == budget {
            return;
        }
        baker.set_budget(budget);
        let room = baker.admit(images, &wanted);
        for ((key, _), has_room) in wanted.iter().zip(room) {
            let known = self.known.get_mut(key).expect("it is from there");
            known.has_room = has_room;
            if !has_room {
                known.baked = None;
            }
        }
        self.admitted = (wanted, budget);
    }

    /// Bakes what has room and is not baked yet, or from images which are others
    /// now.
    fn bake(
        &mut self,
        instances: &[Placement],
        textures: &mut GpuTextures,
        loaded: &RenderAssets<GpuImage>,
        (device, queue): (&RenderDevice, &RenderQueue),
    ) {
        let (Some(baker), Some(images)) = (&mut self.baker, &mut self.images) else {
            return;
        };
        struct Todo<'a> {
            key: u64,
            of: (&'a Drawn, &'a DrawnMaterial),
            constants: Vec<(&'a wgpu::Buffer, store::Handle)>,
            images: Vec<ImageId>,
            from: Vec<u64>,
        }
        let mut todo: Vec<Todo> = Vec::new();
        let mut texels = 0;
        for drawn in distinct(instances) {
            for material in drawn.materials.iter().flatten() {
                let Some(bake) = material.bake else {
                    continue;
                };
                let Some(known) = self.known.get(&bake.key).filter(|known| known.has_room) else {
                    continue;
                };
                if known.baked.is_some() && material.images.is_empty() {
                    continue;
                }
                if baker.is_broken(material.structure) || todo.iter().any(|of| of.key == bake.key) {
                    continue;
                }
                // Not before all of them are loaded. The checker stands in for one
                // materials can not read.
                let mut from = Vec::with_capacity(material.images.len());
                let ids = material.images.iter().map(|image| {
                    let image = ImageOf::from(image);
                    from.push(textures.change(image, loaded, (device, queue))?);
                    let on = (device, queue);
                    let all = &mut *images;
                    let from = (&mut *textures, loaded, None);
                    Some(self.textures.id(image, all, from, on))
                });
                let Some(ids) = ids.collect::<Option<Vec<_>>>() else {
                    continue;
                };
                if known.baked.as_ref().is_some_and(|baked| baked.from == from) {
                    continue;
                }
                let sizes = bake.plan.sizes.iter();
                let more: u64 = sizes.map(|&size| u64::from(size) * u64::from(size)).sum();
                if !todo.is_empty() && (texels + more > TEXELS || todo.len() == BAKES) {
                    continue;
                }
                texels += more;
                let constants = drawn.constants[material.constants.clone()].iter();
                todo.push(Todo {
                    key: bake.key,
                    of: (drawn, material),
                    constants: constants.map(|(page, at)| (page, *at)).collect(),
                    images: ids,
                    from,
                });
            }
        }
        if !todo.is_empty() {
            let materials: Vec<BakeMaterial> = todo
                .iter()
                .map(|todo| BakeMaterial {
                    key: todo.key,
                    wgsl: &todo.of.1.wgsl,
                    structure: todo.of.1.structure,
                    plan: todo.of.1.bake.expect("only those which can be").plan,
                    constants: &todo.constants,
                    images: &todo.images,
                })
                .collect();
            let baked = baker.bake(device.wgpu_device(), queue, images, &materials);
            for (todo, ids) in todo.into_iter().zip(baked) {
                let known = self.known.get_mut(&todo.key).expect("it has room");
                let Some(ids) = ids else {
                    continue;
                };
                match &mut known.baked {
                    // Into the images it has.
                    Some(baked) => baked.from = todo.from,
                    None => {
                        self.changes += 1;
                        let views = BAKED_ORDER.map(|image| ids[image as usize]);
                        known.baked = Some(Baked {
                            views: views.map(|id| images.view(id).clone()),
                            change: self.changes,
                            from: todo.from,
                        });
                    }
                }
            }
            for error in baker.take_errors() {
                error!("{error}");
            }
        }
        // Which images are read is only known where all bakes were looked at.
        self.textures.drop_unused(images);
    }

    /// Whether everything `drawn` shows can be drawn baked, where it can be baked
    /// at all, in all of `stages` and `shadows`. Asks for the shaders which are
    /// missing.
    fn can_draw(
        &mut self,
        drawn: &Drawn,
        device: &wgpu::Device,
        stages: &mut Stages,
        shadows: &mut Shadows,
    ) -> bool {
        let materials = || drawn.materials.iter().flatten();
        let baked = |material: &DrawnMaterial| {
            let known = material.bake.and_then(|bake| self.known.get(&bake.key));
            known.is_some_and(|known| known.baked.is_some())
        };
        let mut bakes = materials().filter(|of| of.bake.is_some()).peekable();
        if bakes.peek().is_none() || !bakes.all(baked) {
            return false;
        }
        let one = |drawable: &Drawable, material| (*drawable, material, Looks::Same);
        let alone = drawn.views.iter().flat_map(|view| {
            let drawable = view.placed.drawable.drawn();
            // Copies only have shaders for places, unless they are on points.
            let drawable = match drawn.look.is_some() && drawable.ty.prototype.is_some() {
                true => drawable.placed(),
                false => drawable,
            };
            view.materials.iter().map(move |&of| one(&drawable, of))
        });
        let together = drawn.look.iter().flat_map(|look| &look.parts);
        let together = together.flat_map(|part| {
            [Looks::Same, Looks::Images].map(|looks| (part.value.drawable, part.material, looks))
        });
        let slots = image_access(device) == shader::Images::Slots;
        let mut all = true;
        for (drawable, material, looks) in alone.chain(together) {
            let material = material.and_then(|at| drawn.materials[at as usize].as_ref());
            let Some((material, bake)) = material.and_then(|of| Some((of, of.bake?))) else {
                continue;
            };
            if drawable.topology != Topology::Surface {
                continue;
            }
            let key = (material.settings, bake.plan.domain);
            let shader = Shader {
                drawable: (drawable.ty.name, drawable.placed),
                material: key,
                looks,
            };
            if self.ready.contains(&shader) {
                continue;
            }
            let shared = self
                .shaders
                .entry(key)
                .or_insert_with(|| SharedMaterial::new(&baked_material(&key.0, key.1), key.0));
            let ready = |stage: &mut oneiroi::gpu::DrawStage, shadow| {
                // Each has its images bound with it, so nothing is different.
                (looks == Looks::Images && slots)
                    || stage.is_material_ready(device, &drawable, shared, looks, shadow)
            };
            let mut some = false;
            let mut there = true;
            for stage in stages.all() {
                some = true;
                there &= ready(stage, false);
            }
            if material.settings.alpha_mode == AlphaMode::Mask
                && let Some(stage) = shadows.stage()
            {
                there &= ready(stage, true);
            }
            match some && there {
                true => {
                    self.ready.insert(shader);
                }
                false => all = false,
            }
        }
        all
    }
}

/// What a material is baked as: the same wherever it reads the same.
pub fn key(
    structure: u64,
    constants: &[store::ContentKey],
    images: &[Option<Handle<Image>>],
    plan: &BakePlan,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    (structure, constants, images, plan).hash(&mut hasher);
    hasher.finish()
}

/// Whether `plan` is worth it for a material which reads `images` images.
/// A single value for all pixels saves nothing. Images are not known to be coarse
/// enough, and three more of the same size take as long to read, so those are only
/// baked where the graph asks for it.
pub fn is_worth_it(plan: &BakePlan, images: usize) -> bool {
    plan.forced || (images == 0 && plan.sizes.iter().any(|&size| size > 1))
}

/// What `instances` show, most of it once: those which show the same are often one
/// after the other.
fn distinct(instances: &[Placement]) -> impl Iterator<Item = &Drawn> {
    let mut last: Option<&Drawn> = None;
    let shown = instances.iter().map(|instance| &*instance.drawn);
    shown.filter(move |&drawn| {
        let same = last.is_some_and(|last| std::ptr::eq(last, drawn));
        last = Some(drawn);
        !same && drawn.can_be_baked
    })
}

#[expect(clippy::too_many_arguments, reason = "it is a system")]
fn update(
    mut bakes: ResMut<Bakes>,
    mut extracted: ResMut<Extracted>,
    mut stages: ResMut<Stages>,
    mut shadows: ResMut<Shadows>,
    mut textures: ResMut<GpuTextures>,
    loaded: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let (bakes, extracted) = (&mut *bakes, &mut *extracted);
    let instances = &mut extracted.instances;
    bakes.see(instances);
    if bakes.known.is_empty() && bakes.admitted.0.is_empty() {
        return;
    }
    let device_of = device.wgpu_device();
    bakes.baker.get_or_insert_with(|| Baker::new(device_of));
    let images = || Images::new(device_of, &queue);
    bakes.images.get_or_insert_with(images);
    bakes.admit(extracted.bake_bytes);
    bakes.bake(instances, &mut textures, &loaded, (&device, &queue));

    let mut last: Option<(*const Drawn, bool)> = None;
    for instance in instances {
        let drawn = std::sync::Arc::as_ptr(&instance.drawn);
        let known = last.filter(|(last, _)| *last == drawn);
        let baked = match known {
            Some((_, baked)) => baked,
            None if !instance.drawn.can_be_baked => false,
            None => bakes.can_draw(&instance.drawn, device_of, &mut stages, &mut shadows),
        };
        last = Some((drawn, baked));
        instance.baked = baked;
    }
}
