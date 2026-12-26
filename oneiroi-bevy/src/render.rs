//! Draws what instances show in the main pass of Bevy: into the same colour
//! and depth as its meshes, lit by the same lights.

use std::{ops::Range, sync::Arc, time::Duration};

use bevy::{
    camera::{MainPassResolutionOverride, Viewport, visibility::RenderLayers},
    core_pipeline::{Core3d, Core3dSystems, core_3d::main_opaque_pass_3d},
    light::NotShadowCaster,
    pbr::{MeshPipeline, MeshViewBindGroup, ViewKeyCache},
    platform::collections::HashMap,
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        camera::ExtractedCamera,
        diagnostic::RecordDiagnostics,
        render_asset::RenderAssets,
        render_resource::{PipelineCache, RenderPassDescriptor, StoreOp, TextureFormat},
        renderer::{
            RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue, ViewQuery,
        },
        texture::GpuImage,
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};
use oneiroi::{
    glam as math,
    gpu::{
        AutoDetail, DrawSource, DrawStage, DrawView, HeldBudget, HostLight, SharedMaterial,
        SharedPipelines, ViewMaterial, ViewSlice, images::ImageId,
    },
    material::{AlphaMode, MaterialSettings, default_material, standard_material},
    node::{Drawable, Topology},
    shaders::{HOST_LIGHT_GROUPS, LodColors},
};

use crate::{
    Oneiroi, OneiroiInstance,
    bakes::Bakes,
    light::BevyLight,
    references::{self, DrawGroup, References, images_of},
    shown::{Drawn, DrawnMaterial, DrawnView},
    sight::{Complete, Sight},
    textures::{GpuTextures, ImageOf, StageTextures},
};

/// How many steps every piece of a line is drawn with.
const LINE_STEPS: u32 = 64;

/// A patch of a surface gets at most `2^MAX_DETAIL_LEVEL` steps along a side.
const MAX_DETAIL_LEVEL: u32 = 6;

/// What lines are drawn in.
const LINE_COLOR: math::Vec3 = math::Vec3::new(1.0, 0.75, 0.3);

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<Extracted>()
        .init_resource::<Stages>()
        .init_resource::<Budget>()
        .add_systems(ExtractSchedule, (extract, find_references).chain())
        .add_systems(
            Render,
            (upload, hold_budget, prepare)
                .chain()
                .in_set(RenderSystems::PrepareResources),
        )
        // Before the meshes of Bevy: what they hide of the skybox is not
        // shaded, and their pass resolves the samples of both.
        .add_systems(
            Core3d,
            draw.in_set(Core3dSystems::MainPass)
                .before(main_opaque_pass_3d),
        )
        .add_systems(
            RenderGraph,
            (
                begin_frame.in_set(RenderGraphSystems::Begin),
                end_frame
                    .after(RenderGraphSystems::Render)
                    .before(RenderGraphSystems::Submit),
            ),
        );
}

/// Holds [`Oneiroi::frame_budget`] for all cameras together.
#[derive(Resource, Default)]
pub struct Budget {
    held: HeldBudget,
    pub strain: f32,
}

fn hold_budget(
    mut budget: ResMut<Budget>,
    extracted: Res<Extracted>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let device = device.wgpu_device();
    let budget = &mut *budget;
    budget.strain = budget.held.update(device, &queue, extracted.budget);
}

fn begin_frame(mut budget: ResMut<Budget>, extracted: Res<Extracted>, mut context: RenderContext) {
    // An encoder of its own only if there is something to record.
    if extracted.budget.is_some() {
        budget.held.begin(context.command_encoder());
    }
}

fn end_frame(mut budget: ResMut<Budget>, extracted: Res<Extracted>, mut context: RenderContext) {
    if extracted.budget.is_some() {
        budget.held.end(context.command_encoder());
    }
}

/// What the render world draws this frame.
#[derive(Resource, Default)]
pub struct Extracted {
    pub instances: Vec<Placement>,
    references: References,
    /// See [`Oneiroi::coarseness`].
    coarseness: f32,
    /// See [`Oneiroi::frame_budget`].
    budget: Option<Duration>,
    /// The scale of the window or image each camera draws into.
    scales: Vec<(Entity, f32)>,
    /// See [`Oneiroi::bake_bytes`].
    pub bake_bytes: u64,
    /// Every type there is to draw, whose shaders a new camera compiles.
    pub drawables: Vec<Drawable>,
}

pub struct Placement {
    pub drawn: Arc<Drawn>,
    pub world: math::Affine3A,
    pub layers: RenderLayers,
    /// Whether it throws shadows.
    pub casts: bool,
    /// Whether everything which can be is drawn baked.
    pub baked: bool,
}

#[expect(clippy::type_complexity, reason = "queries are")]
pub fn extract(
    mut extracted: ResMut<Extracted>,
    oneiroi: Extract<Res<Oneiroi>>,
    instances: Extract<
        Query<(
            &OneiroiInstance,
            &GlobalTransform,
            &InheritedVisibility,
            Option<&RenderLayers>,
            Has<NotShadowCaster>,
        )>,
    >,
    cameras: Extract<Query<(Entity, &Camera), With<Camera3d>>>,
) {
    let extracted = &mut *extracted;
    let instances = instances
        .iter()
        .filter_map(|(instance, at, seen, layers, spared)| {
            let drawn = instance.shown.drawn.as_ref().filter(|_| seen.get())?;
            Some(Placement {
                drawn: drawn.clone(),
                world: math::Affine3A::from_cols_array(&at.affine().to_cols_array()),
                layers: layers.cloned().unwrap_or_default(),
                casts: !spared,
                baked: false,
            })
        });
    extracted.instances.clear();
    extracted.instances.extend(instances);
    extracted.coarseness = oneiroi.coarseness;
    extracted.budget = oneiroi.frame_budget;
    extracted.scales.clear();
    let scales = cameras
        .iter()
        .filter_map(|(entity, camera)| Some((entity, camera.target_scaling_factor()?)));
    extracted.scales.extend(scales);
    extracted.bake_bytes = oneiroi.bake_bytes;
    let drawables = || oneiroi.registry().drawables();
    if drawables().count() != extracted.drawables.len() {
        extracted.drawables = drawables().copied().collect();
    }
}

pub fn find_references(mut extracted: ResMut<Extracted>, bakes: Res<Bakes>) {
    let extracted = &mut *extracted;
    extracted.references.find(&extracted.instances, &bakes);
}

/// What draws into each camera, by its entity in the main world.
#[derive(Resource, Default)]
pub struct Stages {
    cameras: HashMap<Entity, Stage>,
    /// What every shader is compiled into once for all cameras with the same
    /// target.
    shared: HashMap<Target, SharedPipelines>,
}

impl Stages {
    /// What draws into each camera.
    pub fn all(&mut self) -> impl Iterator<Item = &mut DrawStage> {
        self.cameras.values_mut().map(|stage| &mut stage.stage)
    }

    /// The shared pipelines of any camera, and what it draws into.
    pub fn any_shared(&self) -> Option<(Target, &SharedPipelines)> {
        let of = self.shared.iter().next()?;
        Some((*of.0, of.1))
    }
}

/// The format of what a camera draws into, and its samples.
pub type Target = (TextureFormat, u32);

struct Stage {
    stage: DrawStage,
    textures: StageTextures,
    /// What lights it, see [`HostLight::id`].
    light: u64,
    target: Target,
    complete: Complete,
    /// How many of the errors of `stage` were logged.
    logged: usize,
}

impl Stage {
    fn new(
        device: &RenderDevice,
        drawables: &[Drawable],
        target @ (format, samples): Target,
        light: &HostLight,
        shared: &SharedPipelines,
    ) -> Self {
        let device = device.wgpu_device();
        let drawables = &shaders_for(drawables);
        let mut stage = DrawStage::new(device, format)
            .with_samples(samples)
            .sharing_pipelines(shared);
        stage.use_host_light(Some(light.clone()));
        stage.compile_in_background(device, drawables);
        let (default, settings) = (default_material(), MaterialSettings::default());
        stage.compile_materials_in_background(
            device,
            drawables,
            &[
                SharedMaterial {
                    wgsl: default.wgsl.clone(),
                    structure: default.structure,
                    settings: default.settings,
                    values: 0,
                    textures: 0,
                },
                SharedMaterial::new(&standard_material(&settings), settings),
            ],
        );
        Self {
            stage,
            textures: StageTextures::default(),
            light: light.id(),
            target,
            complete: Complete::default(),
            logged: 0,
        }
    }

    /// Logs every shader which did not compile, once.
    fn log_errors(&mut self) {
        let errors = self.stage.errors();
        for error in &errors[self.logged..] {
            error!("{error}");
        }
        self.logged = errors.len();
    }
}

/// The ways `drawables` are drawn whose shaders are worth having before anything
/// needs them: references in the places entities are at, see [`References`]. Only those a
/// view makes on points are drawn without one, once there are any.
pub fn shaders_for(drawables: &[Drawable]) -> Vec<Drawable> {
    let placed = |drawable: &Drawable| match drawable.ty.prototype {
        Some(_) if drawable.scatter.is_none() => drawable.placed(),
        _ => *drawable,
    };
    drawables.iter().map(placed).collect()
}

/// Whether a stage can draw into a target of `format`: that of `Hdr`, or what
/// the hardware encodes for the screen.
fn can_draw_into(format: TextureFormat) -> bool {
    format == TextureFormat::Rgba16Float || format.is_srgb()
}

/// Hands over where the entities which are drawn together are.
fn upload(mut extracted: ResMut<Extracted>, device: Res<RenderDevice>, queue: Res<RenderQueue>) {
    extracted.references.upload(&device, &queue);
}

pub fn prepare(
    mut stages: ResMut<Stages>,
    mut light: ResMut<BevyLight>,
    (mut textures, loaded): (ResMut<GpuTextures>, Res<RenderAssets<GpuImage>>),
    (extracted, bakes, budget): (Res<Extracted>, Res<Bakes>, Res<Budget>),
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    (keys, meshes, layouts): (Res<ViewKeyCache>, Res<MeshPipeline>, Res<PipelineCache>),
    cameras: Query<
        (
            &ExtractedView,
            &Msaa,
            Option<&RenderLayers>,
            Option<&MainPassResolutionOverride>,
        ),
        With<Camera3d>,
    >,
) {
    let mains = || cameras.iter().map(|(view, ..)| main_entity(view));
    let Stages {
        cameras: stages,
        shared,
    } = &mut *stages;
    stages.retain(|camera, _| mains().any(|main| main == *camera));
    for (view, msaa, layers, resolution) in &cameras {
        let main = main_entity(view);
        let layers = layers.cloned().unwrap_or_default();
        let seen = |instance: &Placement| instance.layers.intersects(&layers);
        if !extracted.instances.iter().any(seen) {
            if let Some(stage) = stages.get_mut(&main) {
                stage.stage.clear();
            }
            continue;
        }
        if !can_draw_into(view.target_format) {
            warn_once!("oneiroi does not draw into {:?}", view.target_format);
            stages.remove(&main);
            continue;
        }
        let Some(light) = light.of(view, &keys, &meshes, &layouts, &device) else {
            if let Some(stage) = stages.get_mut(&main) {
                stage.stage.clear();
            }
            continue;
        };
        let target = (view.target_format, msaa.samples());
        let shared = shared.entry(target).or_default();
        let drawables = &extracted.drawables;
        let new = || Stage::new(&device, drawables, target, &light, shared);
        let stage = stages.entry(main).or_insert_with(new);
        if stage.target != target {
            *stage = new();
        }
        if stage.light != light.id() {
            stage.light = light.id();
            stage.complete.clear();
            stage.stage.use_host_light(Some(light));
        }

        stage.log_errors();
        let shown = view.viewport.zw();
        let size = resolution.map_or(shown, |resolution| resolution.0);
        let scale = extracted.scales.iter().find(|(camera, _)| *camera == main);
        let scale = scale.map_or(1.0, |(_, scale)| *scale);
        let area = area(size, shown, scale, extracted.coarseness * budget.strain);
        let from = seen_from(view, area, AutoDetail::ERROR);
        let Stage {
            stage,
            textures: known,
            complete,
            ..
        } = stage;
        let mut image = |stage: &mut DrawStage, image: ImageOf| {
            let images = stage.images(device.wgpu_device(), &queue);
            let from = (&mut *textures, &*loaded, Some(&*bakes));
            known.id(image, images, from, (&device, &queue))
        };
        stage.clear();
        let on = (&*device, &*queue);
        stage.share_split_room(extracted.views(&seen));
        let from = Seen {
            from: &from,
            kind: ViewKind::Camera,
            bakes: &bakes,
            sight: sight_of(&from, size),
        };
        complete.drop_unused();
        extracted.prepare(stage, (&mut 0, complete), on, &seen, from, &mut image);
        known.drop_unused(stage.images(device.wgpu_device(), &queue));
    }
}

/// See [`AutoDetail::viewport`]. What is enlarged from `size` to `shown` pixels has
/// larger ones than the screen.
fn area(size: UVec2, shown: UVec2, scale: f32, coarseness: f32) -> (f32, f32) {
    let enlarged = shown.y as f32 / size.y.max(1) as f32;
    let area = AutoDetail::area((size.x as f32, size.y as f32), scale / enlarged);
    (area.0 / coarseness, area.1 / coarseness)
}

/// What is seen from `view`, whose [`AutoDetail::viewport`] is `area`, `error` of its
/// pixels off what it is.
pub fn seen_from(view: &ExtractedView, area: (f32, f32), error: f32) -> DrawView {
    let clip_from_world = view
        .clip_from_world
        .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
    DrawView {
        view_projection: math::Mat4::from_cols_array(&clip_from_world.to_cols_array()),
        world: math::Affine3A::IDENTITY,
        // Only until the shader of a material is there.
        light: math::Vec3::Y,
        color: LINE_COLOR,
        rings: LINE_STEPS,
        sides: 1,
        auto: Some(AutoDetail {
            error,
            max_detail_level: MAX_DETAIL_LEVEL,
            viewport: area,
            colors: LodColors::Shaded,
            count: false,
        }),
    }
}

/// What is in the picture of `view`, which has `size` pixels.
pub fn sight_of(view: &DrawView, size: UVec2) -> Sight {
    Sight::new(view.view_projection, (size.x as f32, size.y as f32))
}

/// What a view of a stage draws into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    Camera,
    /// A shadow map, which has only surfaces. The generator of references on points
    /// makes them for one camera and leaves out what is small to it, so those
    /// throw no shadow yet.
    Shadow,
}

impl ViewKind {
    fn draws(self, drawable: &Drawable) -> bool {
        match self {
            Self::Camera => true,
            Self::Shadow => drawable.topology == Topology::Surface && drawable.scatter.is_none(),
        }
    }
}

/// From where something is drawn, and into what.
#[derive(Clone, Copy)]
pub struct Seen<'a> {
    pub from: &'a DrawView,
    pub kind: ViewKind,
    pub bakes: &'a Bakes,
    pub sight: Sight,
}

impl Seen<'_> {
    /// Whether anything of `instance` may be in the picture.
    fn sees(&self, instance: &Placement) -> bool {
        let bounds = instance.drawn.bounds.as_ref();
        bounds.is_none_or(|bounds| self.sight.sees(bounds, &instance.world))
    }

    /// Whether anything reads the images of `material`: a shadow map only for where
    /// its holes are.
    fn reads_images(&self, material: Option<&DrawnMaterial>) -> bool {
        match self.kind {
            ViewKind::Camera => true,
            ViewKind::Shadow => {
                material.is_some_and(|of| of.settings.alpha_mode == AlphaMode::Mask)
            }
        }
    }
}

/// Sets the images of a material up for a stage.
pub trait StageImage: FnMut(&mut DrawStage, ImageOf) -> ImageId {}

impl<F: FnMut(&mut DrawStage, ImageOf) -> ImageId> StageImage for F {}

impl Extracted {
    /// How many views it takes to draw what is `seen`, as long as no shader for
    /// drawing it together is missing.
    pub fn views(&self, seen: &impl Fn(&Placement) -> bool) -> u32 {
        let alone = self.references.alone.iter().map(|&at| &self.instances[at]);
        let alone = alone.filter(|instance| seen(instance));
        let groups = self.references.draw_groups.iter();
        let groups = groups.filter(|group| seen(&self.instances[self.references.of(group)[0]]));
        let views = alone
            .map(|instance| instance.drawn.views.len())
            .sum::<usize>()
            + groups.map(|group| self.views_of(group)).sum::<usize>();
        views as u32
    }

    fn views_of(&self, group: &DrawGroup) -> usize {
        let one_by_one = match group.together {
            true => 0,
            false => self.plain_views(group),
        };
        group.members.len() + one_by_one
    }

    /// How many of [`Extracted::views_of`] a view of `kind` draws.
    fn views_drawn(&self, group: &DrawGroup, kind: ViewKind) -> usize {
        let members = group.members.iter();
        let members = members.filter(|member| kind.draws(&member.values.drawable));
        let plain = self.references.of(group).iter();
        let plain = plain.flat_map(|&at| self.instances[at].drawn.plain_views());
        let one_by_one = match group.together {
            true => 0,
            false => plain
                .filter(|view| kind.draws(&view.placed.drawable))
                .count(),
        };
        members.count() + one_by_one
    }

    /// How many views it takes to draw what is no references one by one.
    fn plain_views(&self, group: &DrawGroup) -> usize {
        let drawn = self.references.of(group).iter();
        let views = drawn.map(|&at| self.instances[at].drawn.plain_views().count());
        views.sum()
    }

    /// Prepares every view of what is `seen`, from `index` on. What is out of the
    /// picture has nothing prepared, but keeps its views: if they moved up, all
    /// after them would have to set up theirs again whenever the camera turns.
    pub fn prepare(
        &self,
        stage: &mut DrawStage,
        (index, complete): (&mut usize, &mut Complete),
        on: (&RenderDevice, &RenderQueue),
        seen: &impl Fn(&Placement) -> bool,
        from: Seen<'_>,
        image: &mut impl StageImage,
    ) {
        for &at in &self.references.alone {
            let instance = &self.instances[at];
            if !seen(instance) {
                continue;
            }
            let views = instance.drawn.views.iter();
            if !from.sees(instance) && complete.has(instance) {
                let drawn = views.filter(|view| from.kind.draws(&view.placed.drawable));
                *index += drawn.count();
                instance.keep_images(stage, from, image);
                continue;
            }
            let first = *index;
            instance.prepare(stage, index, on, views, from, image);
            if (first..*index).all(|index| stage.is_complete(index)) {
                complete.add(instance);
            }
        }
        for group in &self.references.draw_groups {
            let same = self.references.of(group);
            let instance = &self.instances[same[0]];
            if !seen(instance) {
                continue;
            }
            // Those out of the picture among others in it cost the GPU little: they
            // are in the same view.
            let sees = same.iter().any(|&at| from.sees(&self.instances[at]));
            if !sees && complete.has(instance) {
                *index += self.views_drawn(group, from.kind);
                for &at in same {
                    self.instances[at].keep_images(stage, from, image);
                }
                continue;
            }
            let start = *index;
            let (references, plain): (Vec<_>, Vec<_>) = group
                .members
                .iter()
                .partition(|member| member.values.is_references());
            for member in references {
                self.prepare_references(stage, index, on, (group, member), from, image);
            }
            let first = *index;
            let ids = plain
                .iter()
                .map(|member| self.images_of(stage, (group, member), from, image));
            let ids: Vec<Vec<ImageId>> = ids.collect();
            let plain = plain.into_iter().zip(&ids).filter_map(|(member, ids)| {
                let source = self.references.source(
                    group,
                    member,
                    0..same.len(),
                    &member.own_values,
                    ids,
                )?;
                Some(Member::whole(
                    &member.values.drawable,
                    source,
                    member.material,
                ))
            });
            prepare_members(stage, index, on, instance, plain, from, image);
            if group.together {
                if (first..*index).all(|index| stage.is_complete(index)) {
                    if (start..first).all(|index| stage.is_complete(index)) {
                        complete.add(instance);
                    }
                    continue;
                }
                // One by one until the shaders for drawing them together are there.
                for index in first..*index {
                    stage.clear_view(index);
                }
                *index = first;
                stage.share_split_room((first + self.plain_views(group)) as u32);
            }
            for &at in same {
                let instance = &self.instances[at];
                let views = instance.drawn.plain_views();
                instance.prepare(stage, index, on, views, from, image);
            }
            if !group.together && (start..*index).all(|index| stage.is_complete(index)) {
                complete.add(instance);
            }
        }
    }

    /// The images each value of `member` of `group` reads, if they have other ones and
    /// anything reads them.
    fn images_of(
        &self,
        stage: &mut DrawStage,
        (group, member): (&DrawGroup, &references::Member),
        from: Seen<'_>,
        image: &mut impl StageImage,
    ) -> Vec<ImageId> {
        let drawn = &self.instances[self.references.of(group)[0]].drawn;
        match from.reads_images(drawn.material(member.material)) {
            true => member.images.iter().map(|&of| image(stage, of)).collect(),
            false => Vec::new(),
        }
    }

    /// Prepares the view of `member` of `group`, which is references, at `index`. As long
    /// as the shader for the materials of all its values is missing, each value has
    /// a view if the shader for a single material is there: another tree does not
    /// take the material of those which were there before.
    fn prepare_references(
        &self,
        stage: &mut DrawStage,
        index: &mut usize,
        on: (&RenderDevice, &RenderQueue),
        (group, member): (&DrawGroup, &references::Member),
        from: Seen<'_>,
        image: &mut impl StageImage,
    ) {
        let same = self.references.of(group);
        let ids = self.images_of(stage, (group, member), from, image);
        type Own<'a> = (&'a [u32], &'a [ImageId]);
        let mut prepare =
            |stage: &mut DrawStage, index: &mut usize, run: Range<usize>, own: Own| {
                let instance = &self.instances[same[run.start]];
                let likeness = instance.drawn.likeness.as_ref();
                let material = likeness.and_then(|likeness| likeness.members[member.at].material);
                let source = self.references.source(group, member, run, own.0, own.1);
                let drawable = &member.values.drawable;
                let members = source.map(|source| Member::whole(drawable, source, material));
                let members = members.into_iter();
                prepare_members(stage, index, on, instance, members, from, image);
            };
        let first = *index;
        let own = (&*member.own_values, &*ids);
        prepare(stage, index, 0..same.len(), own);
        let is_same = member.own_values.is_empty() && ids.is_empty();
        if is_same || *index == first || stage.is_complete(first) {
            return;
        }
        *index = first;
        for run in &group.runs {
            prepare(stage, index, run.clone(), (&[], &[]));
            if !stage.is_complete(*index - 1) {
                // Neither shader is there.
                for index in first..*index {
                    stage.clear_view(index);
                }
                *index = first;
                prepare(stage, index, 0..same.len(), own);
                return;
            }
        }
    }
}

impl Placement {
    /// Asks for the images it reads, or the stage would let go of them and set up all
    /// others again.
    fn keep_images(&self, stage: &mut DrawStage, from: Seen<'_>, image: &mut impl StageImage) {
        for of in self.drawn.materials.iter().flatten() {
            if from.reads_images(Some(of)) {
                for of in images_of(of, self.baked) {
                    image(stage, of);
                }
            }
        }
    }

    /// Prepares `views` of it on their own, from `index` on.
    fn prepare<'a>(
        &'a self,
        stage: &mut DrawStage,
        index: &mut usize,
        on: (&RenderDevice, &RenderQueue),
        views: impl Iterator<Item = &'a DrawnView>,
        from: Seen<'_>,
        image: &mut impl StageImage,
    ) {
        let placed = DrawView {
            world: self.world,
            ..*from.from
        };
        let from = Seen {
            from: &placed,
            ..from
        };
        let members = views.map(Member::of);
        prepare_members(stage, index, on, self, members, from, image);
    }
}

/// What a single view draws.
struct Member<'a> {
    drawable: &'a Drawable,
    source: DrawSource<'a>,
    /// Where each slice starts, and its material in [`Drawn::materials`].
    slices: Vec<(u32, Option<u32>)>,
}

impl<'a> Member<'a> {
    /// All of `source` with one material.
    fn whole(drawable: &'a Drawable, source: DrawSource<'a>, material: Option<u32>) -> Self {
        Self {
            drawable,
            source,
            slices: vec![(0, material)],
        }
    }

    fn of(view: &'a DrawnView) -> Self {
        let slices = view.placed.slices.iter().zip(&view.materials);
        Self {
            drawable: &view.placed.drawable,
            source: view.placed.source(),
            slices: slices.map(|(&first, &of)| (first, of)).collect(),
        }
    }
}

/// Prepares a view for each of `members` of what `instance` shows, from `index` on.
fn prepare_members<'a>(
    stage: &mut DrawStage,
    index: &mut usize,
    (device, queue): (&RenderDevice, &RenderQueue),
    instance: &Placement,
    members: impl Iterator<Item = Member<'a>>,
    seen: Seen<'_>,
    image: &mut impl StageImage,
) {
    let (drawn, baked) = (&*instance.drawn, instance.baked);
    let values = drawn.values.iter();
    let values: Vec<_> = values.map(|(page, at)| (page, *at)).collect();
    let default = default_material();
    for member in members.filter(|member| seen.kind.draws(member.drawable)) {
        // The images of the material of each slice, and the value of a baked one.
        let read = member.slices.iter().map(|&(_, material)| {
            let of = drawn.material(material);
            let images = of.iter().flat_map(|of| images_of(of, baked));
            let images: Vec<ImageId> = images.map(|of| image(stage, of)).collect();
            (images, of.and_then(|of| seen.bakes.value(of)))
        });
        let read: Vec<_> = read.collect();
        let periods = read.iter().map(|(_, period)| period.as_ref());
        let periods: Vec<_> = periods
            .map(|period| period.map(|(page, at)| (page, *at)))
            .collect();
        let material = |slice: usize, material: Option<u32>| {
            if member.drawable.topology != Topology::Surface {
                return None;
            }
            let Some(of) = drawn.material(material) else {
                return Some(ViewMaterial {
                    wgsl: &default.wgsl,
                    structure: default.structure,
                    settings: default.settings,
                    values: &[],
                    images: &[],
                });
            };
            let images = &read[slice].0;
            let shader = seen.bakes.shader(of).filter(|_| baked);
            Some(match shader {
                Some(shader) => ViewMaterial {
                    wgsl: &shader.wgsl,
                    structure: shader.structure,
                    settings: shader.settings,
                    values: periods[slice].as_slice(),
                    images,
                },
                None => ViewMaterial {
                    wgsl: &of.wgsl,
                    structure: of.structure,
                    settings: of.settings,
                    values: &values[of.values.clone()],
                    images,
                },
            })
        };
        let slices = member.slices.iter().enumerate();
        let slices = slices.map(|(slice, &(first, of))| ViewSlice {
            first,
            material: material(slice, of),
        });
        let slices: Vec<ViewSlice> = slices.collect();
        stage.shadow_view(*index, seen.kind == ViewKind::Shadow);
        stage.use_slices(*index, &slices);
        stage.prepare_view(
            *index,
            device.wgpu_device(),
            queue,
            // Only for what does not pick its own detail.
            (1, 1),
            member.drawable,
            member.source,
            seen.from,
        );
        *index += 1;
    }
}

fn main_entity(view: &ExtractedView) -> Entity {
    view.retained_view_entity.main_entity.id()
}

fn draw(
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &MeshViewBindGroup,
        Option<&MainPassResolutionOverride>,
    )>,
    stages: Res<Stages>,
    mut context: RenderContext,
) {
    let (camera, view, target, depth, light, resolution) = view.into_inner();
    let Some(Stage { stage, .. }) = stages.cameras.get(&main_entity(view)) else {
        return;
    };
    if !stage.has_prepared() {
        return;
    }
    stage.record_before(context.command_encoder(), false);

    // Nothing without Bevy's `RenderDiagnosticsPlugin`.
    let diagnostics = context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut color = target.get_color_attachment();
    // The pass of Bevy's meshes comes right after and resolves both.
    color.resolve_target = None;
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("Oneiroi Main Pass"),
        color_attachments: &[Some(color)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "oneiroi_main");
    let viewport = camera.viewport.as_ref();
    if let Some(viewport) = Viewport::from_viewport_and_override(viewport, resolution) {
        pass.set_camera_viewport(&viewport);
    }
    let [view, arrays] = HOST_LIGHT_GROUPS.map(|group| group as usize);
    pass.set_bind_group(view, &light.main, &light.main_offsets);
    pass.set_bind_group(arrays, &light.binding_array, &[]);
    stage.draw_in(pass.wgpu_pass());
    span.end(&mut pass);
}

/// Whether anything still waits for shaders.
#[cfg(test)]
pub fn compiling(app: &App) -> bool {
    let Some(app) = app.get_sub_app(RenderApp) else {
        return false;
    };
    let stages = app.world().resource::<Stages>();
    let light = app.world().resource::<BevyLight>();
    let shadows = app.world().resource::<crate::shadows::Shadows>();
    light.joining()
        || !app.world().resource::<Bakes>().rest()
        || shadows.compiling()
        || stages.cameras.values().any(|stage| stage.stage.compiling())
}

/// How many views are drawn into the pictures of cameras.
#[cfg(test)]
pub fn views(app: &App) -> usize {
    let app = app.get_sub_app(RenderApp).expect("it is not pipelined");
    let stages = app.world().resource::<Stages>();
    let views = |stage: &Stage| {
        let drawn = (0..100).filter(|&index| stage.stage.is_complete(index));
        drawn.count()
    };
    stages.cameras.values().map(views).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture which is enlarged for the screen has pixels which are easier to see
    /// than those of the screen. None are finer than what is drawn.
    #[test]
    fn enlarged_pixels_count_as_what_they_are_on_the_screen() {
        let screen = UVec2::new(2560, 1440);
        let half = screen / 2;
        assert_eq!(area(screen, screen, 1.0, 1.0), (2560.0, 1440.0));
        assert_eq!(area(screen, screen, 2.0, 1.0), (1280.0, 720.0));
        assert_eq!(area(half, screen, 2.0, 1.0), (1280.0, 720.0));
        assert_eq!(area(half, screen, 1.0, 1.0), (1280.0, 720.0));
        assert_eq!(area(half, screen, 2.0, 2.0), (640.0, 360.0));
    }
}
