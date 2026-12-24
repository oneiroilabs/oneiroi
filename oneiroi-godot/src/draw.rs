//! Draws what graphs make with the light, the shadows and the passes of Godot.

mod grid;
mod passes;
pub mod shader;
mod surface;
mod value;
mod words;

use std::collections::{HashMap, hash_map::Entry};

use godot::{
    classes::{ArrayMesh, Camera3D, RenderingDevice, Shader, ShaderMaterial},
    prelude::*,
};
use oneiroi::{
    engine::{Engine, Instance},
    glam::Mat4,
    node::{Drawable, NodeRegistry, Topology},
    shaders::items::{DrawItems, ItemMaterial},
    wgsl::ShaderError,
};

use self::{
    passes::Passes,
    surface::STEPS,
    value::{Value, View},
    words::Words,
};
use crate::device::{GodotExecutor, pipelines::Pass};

/// How far a surface may be off on screen, in pixels, and its shadow: that is soft at
/// its edges.
const ERROR: f32 = 0.5;
const SHADOW_ERROR: f32 = 1.0;

/// Everything which is shown on the device Godot draws with.
///
/// Each frame, compute passes find what there is to see of each surface and how fine
/// it has to be, and Godot draws that in its own passes with an indirect MultiMesh.
/// Nothing is computed again while neither the surface nor the camera changes.
///
/// Everything has to be called on the render thread, like the [`GodotExecutor`].
pub struct SurfaceStage {
    rd: Gd<RenderingDevice>,
    grids: Gd<ArrayMesh>,
    words: Words,
    /// Of what the camera sees and of the shadows.
    cull: [Pass; 2],
    /// By the name of the type, `None` where Godot refused them.
    passes: HashMap<&'static str, Option<Passes>>,
    /// By the type, the structure of the material, and whether they cast shadows.
    shaders: HashMap<(&'static str, Option<u64>, bool), Option<Gd<Shader>>>,
    values: HashMap<ShownId, Vec<Value>>,
    next: u32,
}

/// What [`SurfaceStage::show`] shows, to change it or to take it away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShownId(u32);

impl SurfaceStage {
    pub fn new(executor: &GodotExecutor) -> Result<Self, ShaderError> {
        let mut rd = executor.rendering_device();
        Ok(Self {
            grids: grid::grids(),
            words: Words::new(&mut rd)?,
            cull: passes::culling(&mut rd)?,
            passes: HashMap::new(),
            shaders: HashMap::new(),
            values: HashMap::new(),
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
    /// place of what `id` showed before. What stayed the same is kept.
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
        let mut before = self.values.remove(&id).unwrap_or_default();
        let mut values = Vec::new();
        for item in &items.drawn {
            // Scattered copies and lines are not drawn yet.
            if item.source.is_some() || item.drawable.topology != Topology::Surface {
                continue;
            }
            let material = item
                .material
                .and_then(|at| items.materials[at as usize].as_ref());
            let kept = before
                .iter_mut()
                .position(|value| value.fits(item, material));
            let value = kept.map(|at| before.swap_remove(at));
            let ty = item.drawable.ty.name;
            if let Entry::Vacant(entry) = self.passes.entry(ty) {
                let made = Passes::new(&mut self.rd, &item.drawable)
                    .inspect_err(|error| godot_error!("oneiroi: {error}"));
                entry.insert(made.ok());
            }
            if self.passes[ty].is_none() {
                continue;
            }
            let value = match value {
                Some(value) => value,
                None => {
                    let looks = [false, true].map(|shadows| {
                        let shader = self.shader(&item.drawable, material, shadows)?;
                        let mut look = ShaderMaterial::new_gd();
                        look.set_shader(&shader);
                        look.set_shader_parameter(
                            shader::WORDS,
                            &self.words.texture().to_variant(),
                        );
                        Some(look)
                    });
                    let [Some(seen), Some(shadow)] = looks else {
                        continue;
                    };
                    Value::new(item, material, [seen, shadow])
                }
            };
            values.push(value);
        }
        for mut value in before {
            value.free(&mut self.rd);
        }
        for value in &mut values {
            value.place(&mut self.rd, store, executor, &self.grids, scenario);
        }
        self.values.insert(id, values);
    }

    /// `None` for one which can't be written, which is said once.
    fn shader(
        &mut self,
        drawable: &Drawable,
        material: Option<&ItemMaterial>,
        shadows: bool,
    ) -> Option<Gd<Shader>> {
        let structure = material.map(|material| material.structure);
        let key = (drawable.ty.name, structure, shadows);
        let shader = self.shaders.entry(key).or_insert_with(|| {
            let code = shader::of(drawable, material, shadows)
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
        for value in self.values.get_mut(&id).into_iter().flatten() {
            value.set_world(world, visible);
        }
    }

    /// Takes away what `id` shows.
    pub fn remove(&mut self, id: ShownId) {
        for mut value in self.values.remove(&id).into_iter().flatten() {
            value.free(&mut self.rd);
        }
    }

    /// Finds what `camera` sees, before Godot draws the frame.
    pub fn prepare(&mut self, executor: &GodotExecutor, camera: &Gd<Camera3D>, viewport: Vector2) {
        let arena = executor.arena();
        if arena.is_invalid() {
            return;
        }
        let rd = &mut self.rd;
        let anew = self.words.fit(rd, arena, executor.arena_words());
        let view = View {
            clip_from_world: clip_from_world(camera),
            viewport: [viewport.x, viewport.y],
        };
        let mut seen = Vec::new();
        for value in self.values.values_mut().flatten() {
            value.copy_words(&mut self.words, anew);
            let Some(passes) = &self.passes[value.ty()] else {
                continue;
            };
            value.look(
                rd,
                &view,
                passes,
                &self.cull,
                arena,
                |surface, passes, cull| {
                    seen.push((surface, passes, cull));
                },
            );
        }
        if seen.is_empty() && self.words.is_empty() {
            return;
        }
        // As the visual profiler of Godot shows it.
        rd.capture_timestamp("Oneiroi Detail");
        for (at, steps) in STEPS.into_iter().enumerate() {
            if at > 0 {
                for (surface, ..) in &seen {
                    surface.copy_dispatches(rd, steps[0]);
                }
            }
            let list = rd.compute_list_begin();
            if at == 0 {
                self.words.record(rd, list);
            }
            for (index, step) in steps.iter().enumerate() {
                if index > 0 {
                    // RDNA Performance Guide: one for all surfaces together.
                    rd.compute_list_add_barrier(list);
                }
                for (surface, passes, cull) in &seen {
                    surface.record(rd, list, passes, cull, *step);
                }
            }
            rd.compute_list_end();
        }
        rd.capture_timestamp("Oneiroi End");
    }

    /// How many pieces the camera sees of everything `id` shows, how many triangles
    /// they are, and then both for the shadows. Waits for the device: for checks only.
    #[cfg(feature = "check")]
    pub fn drawn(&mut self, id: ShownId) -> [u32; 4] {
        let mut sum = [0; 4];
        for value in &self.values[&id] {
            for (sums, drawn) in sum.chunks_mut(2).zip(value.drawn(&mut self.rd)) {
                for (size, count) in drawn.into_iter().enumerate() {
                    sums[0] += count;
                    sums[1] += count * (2 << size);
                }
            }
        }
        sum
    }
}

impl Drop for SurfaceStage {
    fn drop(&mut self) {
        for mut value in std::mem::take(&mut self.values).into_values().flatten() {
            value.free(&mut self.rd);
        }
        self.words.free(&mut self.rd);
        let passes = self.passes.values().flatten().flat_map(Passes::each);
        for pass in passes.chain(self.cull) {
            self.rd.free_rid(pass.shader);
        }
    }
}

/// How `camera` sees the world, with reversed depth like everything the shaders are
/// written for.
fn clip_from_world(camera: &Gd<Camera3D>) -> Mat4 {
    let projection = camera.get_camera_projection();
    let columns = projection.cols.map(|column| {
        // From -1 near and 1 far to 1 near and 0 far.
        [column.x, column.y, (column.w - column.z) * 0.5, column.w]
    });
    Mat4::from_cols_array_2d(&columns) * matrix(camera.get_camera_transform()).inverse()
}

fn matrix(transform: Transform3D) -> Mat4 {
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
