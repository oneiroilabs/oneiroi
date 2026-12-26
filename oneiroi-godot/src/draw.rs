//! Draws what graphs make with the light, the shadows and the passes of Godot.

mod blocks;
mod draw_group;
mod grid;
mod images;
mod lines;
mod own_values;
mod passes;
mod pick;
mod scatter;
pub mod shader;
mod surface;
mod value;
mod words;

use std::collections::{BTreeMap, HashMap, hash_map::Entry};

use godot::{
    classes::{ArrayMesh, Camera3D, RenderingDevice, Shader, ShaderMaterial},
    prelude::*,
};
use oneiroi::{
    engine::{Engine, Instance},
    glam::{Mat4, Vec2},
    node::{Drawable, NodeRegistry, Topology},
    shaders::{
        PieceRows,
        items::{DrawItems, ItemMaterial, placed_alone},
    },
    wgsl::ShaderError,
};

use self::{
    draw_group::{DrawGroup, Likeness, Member, ShaderKey, View},
    grid::Meshes,
    images::Images,
    lines::Lines,
    passes::Passes,
    pick::Picker,
    surface::{Finds, STEPS, Step},
    value::{Summaries, Value},
    words::Words,
};
use crate::device::{GodotExecutor, pipelines::Pass};

/// The timestamps before and after our passes, as the visual profiler of Godot shows them.
pub const DETAIL: &str = "Oneiroi Detail";
pub const END: &str = "Oneiroi End";

/// How far a surface may be off on screen, in pixels, and what casts shadows: those have
/// soft edges.
const ERRORS: [f32; 2] = [0.5, 1.0];

/// Everything which is shown on the device Godot draws with.
///
/// Each frame, compute passes find what there is to see of each surface and how fine
/// it has to be, and Godot draws that in its own passes with an indirect MultiMesh.
/// Nothing is computed again while neither the surface nor the camera changes.
///
/// Everything has to be called on the render thread, like the [`GodotExecutor`].
pub struct SurfaceStage {
    rd: Gd<RenderingDevice>,
    grids: Meshes,
    words: Words,
    /// Of what the camera sees and of the shadows.
    cull: [Pass; 2],
    picker: Picker,
    /// By the name of the type, `None` where Godot refused them.
    passes: HashMap<&'static str, Option<Passes>>,
    /// Of references which are places of a block, once there are some.
    blocks: Option<Option<[blocks::Passes; 2]>>,
    /// What makes references on points, by the name of the type those are spread over.
    scatters: HashMap<&'static str, Option<[scatter::Passes; 2]>>,
    /// Copies the material values.
    gather: Pass,
    /// Whether they cast shadows as well.
    shaders: HashMap<(ShaderKey, bool), Option<Gd<Shader>>>,
    /// By the name of the type of their references, `None` where there is none.
    line_shaders: HashMap<&'static str, Option<Gd<Shader>>>,
    steps: Gd<ArrayMesh>,
    images: Images,
    /// In the order they were added, so that the same are drawn together again.
    shown: BTreeMap<ShownId, Shown>,
    summaries: Summaries,
    groups: Vec<DrawGroup>,
    /// What changed since [`SurfaceStage::settle`].
    changed: Changed,
    next: u32,
}

/// What an instance shows, and where.
#[derive(Default)]
struct Shown {
    values: Vec<Value>,
    lines: Vec<Lines>,
    scenario: Option<Rid>,
    world: Transform3D,
    visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Changed {
    Nothing,
    /// Only where some of it is.
    Places,
    /// What is drawn.
    Values,
}

/// What [`SurfaceStage::show`] shows, to change it or to take it away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShownId(u32);

impl SurfaceStage {
    pub fn new(executor: &GodotExecutor) -> Result<Self, ShaderError> {
        let mut rd = executor.rendering_device();
        Ok(Self {
            grids: Meshes::default(),
            words: Words::new(&mut rd)?,
            cull: passes::culling(&mut rd)?,
            blocks: None,
            gather: own_values::gather(&mut rd)?,
            images: Images::default(),
            picker: Picker::default(),
            passes: HashMap::new(),
            scatters: HashMap::new(),
            shaders: HashMap::new(),
            line_shaders: HashMap::new(),
            steps: lines::steps(),
            shown: BTreeMap::new(),
            summaries: Summaries::new(),
            groups: Vec::new(),
            changed: Changed::Nothing,
            next: 0,
            rd,
        })
    }

    /// A place for what an instance shows, with nothing in it yet.
    pub fn add(&mut self) -> ShownId {
        self.next += 1;
        ShownId(self.next)
    }

    /// Shows the surfaces among the outputs of `instance`, which was evaluated, in
    /// place of what `id` showed before, once the stage is [settled](Self::settle).
    pub fn show(
        &mut self,
        id: ShownId,
        engine: &mut Engine<GodotExecutor>,
        registry: &NodeRegistry,
        instance: &Instance,
        scenario: Rid,
    ) {
        let items = DrawItems::of(engine, registry, instance);
        let (store, executor) = engine.parts_mut();
        executor.sync(store);
        let mut values = Vec::new();
        // Those of the same type keep what draws them.
        let mut before = std::mem::take(&mut self.shown.entry(id).or_default().lines);
        let mut lines = Vec::new();
        for item in &items.drawn {
            let material = item
                .material
                .and_then(|at| items.materials[at as usize].as_ref());
            let drawable = match item.shape {
                Some(_) => Some(item.drawable.drawn().placed()),
                None => placed_alone(registry, &item.drawable.ty),
            };
            let Some(drawable) = drawable else {
                continue;
            };
            if drawable.topology == Topology::Line {
                // There is no shader for those scattered over a surface.
                let whole = item.source.map_or(drawable, |_| item.drawable);
                let Some(shader) = self.line_shader(&whole) else {
                    continue;
                };
                let summaries = &mut self.summaries;
                let value = Value::new(item, drawable, None, store, executor, summaries);
                let same = before
                    .iter()
                    .position(|lines| lines.ty() == drawable.ty.name);
                lines.push(match same {
                    Some(at) => {
                        let mut same = before.remove(at);
                        same.show(value);
                        same
                    }
                    None => Lines::new(&self.steps, &self.words, &shader, value),
                });
                continue;
            }
            if !self.can_draw(&drawable, item.source.as_ref(), material) {
                continue;
            }
            if value::total(item, store).places > 0 && !self.can_cull_blocks() {
                continue;
            }
            for texture in material.iter().flat_map(|material| &material.textures) {
                self.images.ask(&texture.path);
            }
            let summaries = &mut self.summaries;
            values.push(Value::new(
                item, drawable, material, store, executor, summaries,
            ));
        }
        let shown = self.shown.entry(id).or_default();
        shown.values = values;
        shown.lines = lines;
        shown.scenario = Some(scenario);
        self.changed = Changed::Values;
    }

    /// Makes the shaders of `drawable` with `material` unless they are there. Whether
    /// Godot took them, which is said once if not.
    fn can_draw(
        &mut self,
        drawable: &Drawable,
        source: Option<&Drawable>,
        material: Option<&ItemMaterial>,
    ) -> bool {
        if let Some(source) = source {
            let scatter = self.scatters.entry(source.ty.name).or_insert_with(|| {
                scatter::passes(&mut self.rd, source)
                    .inspect_err(|error| godot_error!("oneiroi: {error}"))
                    .ok()
            });
            if scatter.is_none() {
                return false;
            }
        }
        let rows = match source {
            Some(_) => PieceRows::View,
            None => PieceRows::Values,
        };
        let ty = drawable.ty.name;
        if let Entry::Vacant(entry) = self.passes.entry(ty) {
            let made = Passes::new(&mut self.rd, drawable)
                .inspect_err(|error| godot_error!("oneiroi: {error}"));
            entry.insert(made.ok());
        }
        self.passes[ty].is_some()
            && [false, true]
                .into_iter()
                .all(|shadows| self.shader(drawable, rows, material, shadows).is_some())
    }

    /// Makes the passes for references which are places of a block, once somebody has some.
    fn can_cull_blocks(&mut self) -> bool {
        let made = self.blocks.get_or_insert_with(|| {
            blocks::passes(&mut self.rd)
                .inspect_err(|error| godot_error!("oneiroi: {error}"))
                .ok()
        });
        made.is_some()
    }

    /// `None` for lines which can't be drawn, which is said once.
    fn line_shader(&mut self, drawable: &Drawable) -> Option<Gd<Shader>> {
        let shader = self
            .line_shaders
            .entry(drawable.ty.name)
            .or_insert_with(|| {
                lines::shader(drawable)
                    .inspect_err(|error| godot_error!("oneiroi: {error}"))
                    .ok()
            });
        shader.clone()
    }

    /// `None` for one which can't be written, which is said once.
    fn shader(
        &mut self,
        drawable: &Drawable,
        rows: PieceRows,
        material: Option<&ItemMaterial>,
        shadows: bool,
    ) -> Option<Gd<Shader>> {
        let key = (
            ShaderKey::of(drawable, material, rows == PieceRows::View),
            shadows,
        );
        let shader = self.shaders.entry(key).or_insert_with(|| {
            let code = shader::of(drawable, rows, material, shadows)
                .inspect_err(|error| godot_error!("oneiroi: {error}"))
                .ok()?;
            let mut shader = Shader::new_gd();
            shader.set_code(&code);
            Some(shader)
        });
        shader.clone()
    }

    /// Moves everything `id` shows, and hides it unless it is `visible`. Nothing is
    /// computed for what is hidden.
    pub fn place(&mut self, id: ShownId, world: Transform3D, visible: bool) {
        let Some(shown) = self.shown.get_mut(&id) else {
            return;
        };
        let changed = match (shown.visible != visible, shown.world != world) {
            (true, _) => Changed::Values,
            (false, true) if visible => Changed::Places,
            (false, _) => Changed::Nothing,
        };
        self.changed = self.changed.max(changed);
        (shown.world, shown.visible) = (world, visible);
    }

    /// Takes away what `id` shows.
    pub fn remove(&mut self, id: ShownId) {
        if self.shown.remove(&id).is_some() {
            self.changed = Changed::Values;
        }
    }

    /// Follows all changes since the last time: what looks alike is drawn as one.
    pub fn settle(&mut self) {
        if self.changed != Changed::Nothing {
            for shown in self.shown.values() {
                let Some(scenario) = shown.scenario else {
                    continue;
                };
                for lines in &shown.lines {
                    lines.place(scenario, shown.world, shown.visible);
                }
            }
        }
        match std::mem::replace(&mut self.changed, Changed::Nothing) {
            Changed::Nothing => {}
            Changed::Places => {
                for group in &mut self.groups {
                    let shown = group.shown.iter();
                    let worlds: Vec<_> = shown.map(|(id, _)| self.shown[id].world).collect();
                    group.place(&mut self.rd, &worlds, false);
                }
            }
            Changed::Values => self.group(),
        }
    }

    /// Whether images are on their way, see [`SurfaceStage::follow_images`].
    pub fn awaits_images(&self) -> bool {
        self.images.loading()
    }

    /// Shows the images which arrived since the last time.
    pub fn follow_images(&mut self) {
        if self.images.arrive() {
            for group in &mut self.groups {
                group.set_images(&self.images);
            }
        }
    }

    fn group(&mut self) {
        let mut alike: Vec<(Likeness, Vec<Member<'_>>)> = Vec::new();
        let mut known: HashMap<Likeness, usize> = HashMap::new();
        for (id, shown) in self.shown.iter().filter(|(_, shown)| shown.visible) {
            let Some(scenario) = shown.scenario else {
                continue;
            };
            for (at, value) in shown.values.iter().enumerate() {
                let Some(likeness) = Likeness::of(value, scenario) else {
                    continue;
                };
                let member = Member {
                    shown: (*id, at),
                    value,
                    world: shown.world,
                };
                let next = alike.len();
                let at = known.entry(likeness).or_insert(next);
                match alike.get_mut(*at) {
                    Some((likeness, members)) if members.len() < likeness.most() => {
                        members.push(member);
                    }
                    full => {
                        let likeness = match full {
                            Some((likeness, _)) => likeness.clone(),
                            None => Likeness::of(value, scenario).expect("there was one"),
                        };
                        *at = next;
                        alike.push((likeness, vec![member]));
                    }
                }
            }
        }
        // Whoever drew the same goes on with it, and what is left can become another one
        // with the same shader: like that a value which changes keeps its buffers.
        let mut before: Vec<_> = std::mem::take(&mut self.groups)
            .into_iter()
            .map(Some)
            .collect();
        let mut kept: Vec<Option<DrawGroup>> = alike
            .iter()
            .map(|(likeness, members)| {
                let same = |group: &&mut Option<DrawGroup>| {
                    group.as_ref().is_some_and(|group| {
                        group.likeness == *likeness && group.shown[0] == members[0].shown
                    })
                };
                before.iter_mut().find(same)?.take()
            })
            .collect();
        for ((likeness, members), kept) in alike.into_iter().zip(&mut kept) {
            let kept = kept.take().or_else(|| {
                let same = |group: &&mut Option<DrawGroup>| {
                    let group = group.as_ref();
                    group.is_some_and(|group| group.likeness.shader == likeness.shader)
                };
                before.iter_mut().find(same)?.take()
            });
            let mut group = kept.unwrap_or_else(|| {
                let materials = [false, true].map(|shadows| {
                    let shader = self.shaders[&(likeness.shader, shadows)].as_ref();
                    let mut material = ShaderMaterial::new_gd();
                    material.set_shader(shader.expect("checked before"));
                    material
                        .set_shader_parameter(shader::WORDS, &self.words.texture().to_variant());
                    material
                });
                DrawGroup::new(likeness.clone(), materials)
            });
            group.show(&mut self.rd, &self.grids, likeness, &members);
            group.set_images(&self.images);
            self.groups.push(group);
        }
        for mut group in before.into_iter().flatten() {
            group.free(&mut self.rd);
        }
        // Those which are left are of the values.
        self.summaries
            .retain(|_, summary| std::sync::Arc::strong_count(summary) > 1);
        let values = self.shown.values().flat_map(|shown| &shown.values);
        let materials = values.filter_map(|value| value.material.as_ref());
        let textures = materials.flat_map(|material| &material.textures);
        self.images.retain(textures.map(|texture| &texture.path));
    }

    /// Finds what `camera` sees, before Godot draws the frame. `area` is the size of the
    /// picture in pixels of a usual screen: what is smaller than those can't be seen.
    pub fn prepare(&mut self, executor: &GodotExecutor, camera: &Gd<Camera3D>, area: Vector2) {
        // What moved since the last change was followed, like in a signal of this frame.
        self.settle();
        let arena = executor.arena();
        if arena.is_invalid() {
            return;
        }
        let rd = &mut self.rd;
        let anew = self.words.fit(rd, arena, executor.arena_words());
        let view = View {
            clip_from_world: clip_from_world(camera),
            viewport: [area.x, area.y],
        };
        let due = self.groups.iter().any(|group| group.own_values.is_due());
        if due {
            let words = executor.arena_words();
            let list = rd.compute_list_begin();
            for group in &mut self.groups {
                group
                    .own_values
                    .record(rd, list, &self.gather, arena, words);
            }
            rd.compute_list_end();
        }
        for lines in self.shown.values_mut().flat_map(|shown| &mut shown.lines) {
            lines.copy_words(&mut self.words, anew);
        }
        let mut seen = Vec::new();
        for group in &mut self.groups {
            group.copy_words(&mut self.words, anew);
            let Some(passes) = &self.passes[group.likeness.shader.ty] else {
                continue;
            };
            let likeness = &group.likeness;
            let scatter = likeness
                .source
                .and_then(|source| self.scatters[source].as_ref());
            let blocks = self.blocks.as_ref().and_then(Option::as_ref);
            let blocks = blocks.filter(|_| likeness.block);
            let steps = [&passes.camera, &passes.shadows];
            let finds = [0, 1].map(|at| Finds {
                steps: steps[at],
                cull: &self.cull[at],
                scatter: scatter.map(|passes| &passes[at]),
                blocks: blocks.map(|passes| &passes[at]),
            });
            group.look(rd, &view, finds, arena, |surface| seen.push(surface));
        }
        if seen.is_empty() && self.words.is_empty() {
            return;
        }
        // As the visual profiler of Godot shows it.
        rd.capture_timestamp(DETAIL);
        for (at, steps) in STEPS.into_iter().enumerate() {
            // Those which only find what is around a block once are most often not needed.
            let has = |step: &&Step| seen.iter().any(|seen| seen.surface.has(**step));
            let steps: Vec<Step> = steps.iter().filter(has).copied().collect();
            if steps.is_empty() && self.words.is_empty() {
                continue;
            }
            for seen in &seen {
                seen.surface.copy_dispatches(rd, STEPS[at][0]);
            }
            let list = rd.compute_list_begin();
            self.words.record(rd, list);
            for (index, step) in steps.iter().enumerate() {
                if index > 0 {
                    // RDNA Performance Guide: one for all surfaces together.
                    rd.compute_list_add_barrier(list);
                }
                for seen in &seen {
                    seen.surface.record(rd, list, seen.finds, *step);
                }
            }
            rd.compute_list_end();
        }
        rd.capture_timestamp(END);
        for group in &self.groups {
            group.draw_again();
        }
    }

    /// Whether nothing is left to compile for a [`SurfaceStage::pick`] of what is drawn.
    pub fn is_ready_to_pick(&self) -> bool {
        self.picker.is_ready(&self.groups)
    }

    /// Compiles some of that, so that not the first pick has to wait for it.
    pub fn get_ready_to_pick(&mut self) {
        self.picker.get_ready(&mut self.rd, &self.groups);
    }

    /// Finds what is drawn at `at` in the picture of `camera` and hands the closest to
    /// `found` some frames later, with where in the world it was hit. Lines are not found.
    ///
    /// This is the only thing the device is asked for: a word for each place, once for a click,
    /// and nothing waits for it.
    pub fn pick(
        &mut self,
        camera: &Gd<Camera3D>,
        viewport: Vector2,
        at: Vector2,
        found: impl FnOnce(Option<(ShownId, Vector3)>) + 'static,
    ) {
        let scenario = camera.get_world_3d().map(|world| world.get_scenario());
        let seen = self
            .shown
            .iter()
            .filter(|(_, shown)| shown.visible && shown.scenario == scenario);
        let seen = seen.map(|(id, _)| *id).collect();
        let clip = clip_from_world(camera);
        let ndc = Vec2::new(at.x / viewport.x, at.y / viewport.y) * 2.0 - 1.0;
        let point = pick::Point {
            clip_from_world: clip,
            ndc: ndc * Vec2::new(1.0, -1.0),
        };
        let words = self.words.image();
        self.picker
            .pick(&mut self.rd, &self.groups, &seen, words, point, found);
    }

    /// How many rows the references `id` shows first are kept in: places which others are in,
    /// places of a block, and the rows of the block. For checks only.
    #[cfg(feature = "check")]
    pub fn kept(&self, id: ShownId) -> [u32; 3] {
        let shown = &self.shown[&id];
        let lines = shown.lines.iter().map(Lines::value);
        let ready = shown
            .values
            .iter()
            .chain(lines)
            .find_map(|value| value.ready.as_ref());
        let rows = |ready: &value::Ready| match &ready.block {
            Some(block) => block.kept(),
            None => [0, 0, ready.rows.map_or(0, |(_, rows)| rows)],
        };
        ready.map_or([0; 3], rows)
    }

    /// How many pieces and whole references the camera sees of everything `id` shows and what is
    /// drawn with it, how many triangles they are, and then both for the shadows. Waits for the device: for checks only.
    #[cfg(feature = "check")]
    pub fn drawn(&mut self, id: ShownId) -> [u32; 4] {
        self.settle();
        let mut sum = [0; 4];
        let shows = |group: &&DrawGroup| group.shown.iter().any(|(shown, _)| *shown == id);
        for group in self.groups.iter().filter(shows) {
            for (sums, drawn) in sum.chunks_mut(2).zip(group.drawn(&mut self.rd)) {
                for [count, triangles] in drawn {
                    sums[0] += count;
                    sums[1] += count * triangles;
                }
            }
        }
        sum
    }
}

impl Drop for SurfaceStage {
    fn drop(&mut self) {
        for mut group in std::mem::take(&mut self.groups) {
            group.free(&mut self.rd);
        }
        self.words.free(&mut self.rd);
        self.picker.free(&mut self.rd);
        let passes = self.passes.values().flatten().flat_map(Passes::each);
        let scatters = self
            .scatters
            .values()
            .flatten()
            .flatten()
            .flatten()
            .copied();
        let blocks = self.blocks.iter().flatten().flat_map(blocks::each);
        let passes = passes.chain(scatters).chain(blocks);
        for pass in passes.chain(self.cull).chain([self.gather]) {
            self.rd.free_rid(pass.shader);
        }
    }
}

/// How `camera` sees the world, with reversed depth like everything the shaders are
/// written for.
pub fn clip_from_world(camera: &Gd<Camera3D>) -> Mat4 {
    let projection = camera.get_camera_projection();
    let columns = projection.cols.map(|column| {
        // From -1 near and 1 far to 1 near and 0 far.
        [column.x, column.y, (column.w - column.z) * 0.5, column.w]
    });
    Mat4::from_cols_array_2d(&columns) * matrix(camera.get_camera_transform()).inverse()
}

pub fn matrix(transform: Transform3D) -> Mat4 {
    let basis = transform.basis;
    let (x, y, z) = (basis.col_a(), basis.col_b(), basis.col_c());
    let at = transform.origin;
    Mat4::from_cols_array_2d(&[
        [x.x, x.y, x.z, 0.0],
        [y.x, y.y, y.z, 0.0],
        [z.x, z.y, z.z, 0.0],
        [at.x, at.y, at.z, 1.0],
    ])
}
