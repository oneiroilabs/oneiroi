//! Preparing what a view draws.

use glam::{Affine3A, Mat4};
use oneiroi_core::{
    node::{Drawable, Topology},
    store::Location,
};

use oneiroi_shaders::{DrawArgs, LodColors, LodMethod, QUAD_BINDING, draws_quads};

use super::{
    AutoDetail, DrawStage, DrawView,
    bound::whole,
    grids::{grids_of, most_looked_at},
    lod::ViewPrepass,
    material::UsedMaterial,
    pipelines::{DrawKey, Kind, MaterialKey, Pass},
    references::{OwnValuesTable, Places, ReferenceBindings, Referenced, References},
    scatter::Scattered,
    slices::DrawBatches,
    uniforms::{BufferRange, UniformSlot},
    view::{BindKey, Draw, Prepared, View, Work},
};

/// The steps along and across every patch of a surface which would pick them
/// itself, while the shader for that compiles: enough to look round, and fewer where there
/// are many patches. With less than two a tube has no width.
const STAND_IN_STEPS: [u32; 3] = [8, 4, 2];

/// How many triangles stand in for a view at most. A scene can have dozens of views with its
/// shadows, and the driver is reset after a frame of two seconds.
const MOST_STANDING_IN: u64 = 1 << 19;

/// The steps which stand in for `patches`, `None` if they are too many for any.
fn stand_in_steps(patches: u64) -> Option<u32> {
    let fits = |steps: &u32| {
        let triangles = u64::from(steps * steps * 2);
        patches.saturating_mul(triangles) <= MOST_STANDING_IN
    };
    STAND_IN_STEPS.into_iter().find(fits)
}

/// What a view draws, and where that is.
#[derive(Debug, Clone, Copy)]
pub enum DrawSource<'a> {
    /// Elements of the type of the drawable, in the buffer which mirrors
    /// their page of the store.
    Elements(&'a wgpu::Buffer, Location),
    /// References to a shape, of the type of the drawable. Each is drawn
    /// with the detail it needs where it is.
    References(References<'a>),
    /// References to a shape on points spread over another, whose drawable has
    /// [`Drawable::scatter`]. Every view makes its own, as many as can be
    /// seen and its room allows, and draws them like [`Self::References`].
    Scattered(Scattered<'a>),
    /// Many values in places of their own, of a drawable which is
    /// [`Drawable::placed`].
    Places(Places<'a>),
}

impl<'a> DrawSource<'a> {
    /// The page of the elements which are drawn, those of the shape if there is
    /// one, and where in it they are.
    fn elements(&self) -> (&'a wgpu::Buffer, Location) {
        match self {
            Self::Elements(page, location) => (page, *location),
            Self::References(references) => references.shape.elements,
            Self::Scattered(scattered) => scattered.shape.elements,
            // Each group says itself where it is.
            Self::Places(places) => (places.elements, Location::default()),
        }
    }
}

/// The view being prepared, the same for every step.
pub(super) struct Preparing<'a> {
    pub(super) index: usize,
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    /// How large the whole target is, in pixels.
    pub(super) target_size: (u32, u32),
    /// What is drawn in the end, see [`Drawable::drawn`].
    pub(super) drawable: Drawable,
    /// Seen from where what is drawn is itself: its `view_projection` has
    /// `world` in it already, and its light is turned back.
    pub(super) view: &'a DrawView,
    /// See [`Places::own_values`].
    pub(super) own_values: OwnValuesTable<'a>,
}

/// `view` as it is seen from where what is drawn is itself.
fn local(view: &DrawView) -> DrawView {
    DrawView {
        view_projection: view.view_projection * view.world,
        light: view.world.inverse().transform_vector3(view.light),
        ..*view
    }
}

/// The rows of `transform`, as shaders take it.
pub(super) fn rows(transform: Affine3A) -> [[f32; 4]; 3] {
    let [x, y, z, _] = Mat4::from(transform).transpose().to_cols_array_2d();
    [x, y, z]
}

impl Preparing<'_> {
    /// The detail it picks itself, which only surfaces do.
    pub(super) fn auto(&self) -> Option<AutoDetail> {
        self.view
            .auto
            .filter(|_| self.drawable.topology == Topology::Surface)
    }

    /// The size of the area which is drawn into, see [`AutoDetail::viewport`].
    pub(super) fn viewport(&self) -> [f32; 2] {
        let (width, height) = match self.view.auto {
            Some(auto) => auto.viewport,
            None => (self.target_size.0 as f32, self.target_size.1 as f32),
        };
        [width.max(1.0), height.max(1.0)]
    }
}

/// The materials of a view, as far as their pipelines are ready.
pub(super) struct ViewMaterials {
    /// The pipeline of the one material of all of it.
    key: Option<MaterialKey>,
    /// How its slices are drawn instead, if it has any.
    pub(super) draw_batches: Option<DrawBatches>,
    /// Whether what faces away from the camera may be skipped.
    pub(super) one_sided: bool,
}

impl ViewMaterials {
    fn any(&self) -> bool {
        self.key.is_some()
            || self
                .draw_batches
                .as_ref()
                .is_some_and(DrawBatches::has_material)
    }

    pub(super) fn draw_batch_count(&self) -> u32 {
        self.draw_batches.as_ref().map_or(1, DrawBatches::count)
    }
}

impl DrawStage {
    /// Prepares view `index`, numbered from 0, to draw `source`: once a
    /// frame before [`DrawStage::record_before`]. `target_size` is the size
    /// of the whole target in pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        source: DrawSource<'_>,
        view: &DrawView,
    ) {
        debug_assert_eq!(
            drawable.placed,
            matches!(source, DrawSource::Places(_)),
            "places are drawn by shaders of their own"
        );
        let seen = &local(view);
        let preparing = &Preparing {
            index,
            device,
            queue,
            target_size,
            drawable: drawable.drawn(),
            view: seen,
            own_values: match &source {
                DrawSource::Places(places) => OwnValuesTable {
                    values: places.own_values,
                    images: places.images,
                },
                DrawSource::Elements(..) | DrawSource::References(_) | DrawSource::Scattered(_) => {
                    OwnValuesTable::default()
                }
            },
        };
        self.fit_view(preparing);
        self.views[index].lacks_shader = self.compiling();
        let kind = self.pick_kind(preparing);
        // It may have been asked for only now.
        self.views[index].lacks_shader |= self.compiling();
        let Some(kind) = kind else {
            return;
        };
        let ready = match &source {
            DrawSource::Elements(..) => true,
            DrawSource::References(_) | DrawSource::Places(_) => self.cull_ready(device),
            // Its quads are worked out by what is compiled with the culling.
            DrawSource::Scattered(scattered) => {
                self.scatter_ready(device, scattered.source) & self.cull_ready(device)
            }
        };
        let key = DrawKey::new(&preparing.drawable, kind);
        if !ready || self.pipelines[&key].is_none() {
            return;
        }
        let in_slices = matches!(source, DrawSource::Elements(..));
        let materials = self.view_materials(preparing, kind, in_slices);
        // The shader of a material may have been asked for right there.
        self.views[index].lacks_shader |= self.compiling();

        // References on points are references whose rows the view makes.
        let made;
        let words = preparing.drawable.ty.prototype.map_or(1, |ty| ty.words);
        let mut referenced = match &source {
            DrawSource::Elements(..) => None,
            DrawSource::References(references) => Some(Referenced::of(
                references,
                words,
                false,
                preparing.auto().is_some(),
            )),
            DrawSource::Scattered(scattered) => {
                made = self.fit_scattering(preparing, scattered);
                let references = References {
                    outer: 0,
                    rows: (&made.0, made.1),
                    places: 0,
                    shape: scattered.shape,
                    min_pixels: scattered.min_pixels,
                    key: None,
                };
                Some(Referenced::of(&references, words, true, true))
            }
            DrawSource::Places(places) => Some(Referenced::placed(places)),
        };
        if let Some(referenced) = &mut referenced {
            let laid = UsedMaterial::laid(self.used(index));
            referenced.detail = referenced.detail.map(|detail| detail.drawn_with(laid));
        }
        let (page, elements) = source.elements();
        let count = match &referenced {
            Some(referenced) if referenced.slots == 0 => 0,
            Some(referenced) => referenced.count,
            None => elements.len / preparing.drawable.ty.words,
        };
        if count == 0 {
            return;
        }
        let (rings, sides) = match (kind.lod(), preparing.auto()) {
            // Nothing is shown until the shader which picks them is there, if there are too
            // many.
            (None, Some(_)) => {
                let (drawn, slots) = match &referenced {
                    Some(referenced) => (referenced.room, referenced.slots),
                    None => (count, 1),
                };
                match stand_in_steps(u64::from(drawn) * u64::from(slots)) {
                    Some(steps) => (steps, steps),
                    None => return,
                }
            }
            _ => (view.rings.max(1), view.sides.max(1)),
        };
        let grids = match (&referenced, kind.lod(), preparing.auto()) {
            (Some(referenced), Some(LodMethod::VertexPulling), Some(auto)) => grids_of(
                referenced,
                auto.error,
                auto.max_detail_level,
                materials.one_sided,
            ),
            _ => None,
        };
        let grids = grids.as_ref();
        let reference_bindings = referenced.as_ref().map(|referenced| {
            self.bind_references(preparing, referenced, grids, materials.one_sided)
        });

        let (args, draw) = match (kind.lod(), preparing.auto()) {
            (Some(method), Some(auto)) => {
                let (count, slots, single_step) = match &referenced {
                    Some(referenced) => {
                        let detail = referenced.detail.as_ref();
                        (
                            most_looked_at(referenced, grids),
                            referenced.slots,
                            detail.is_some_and(|detail| detail.single_step().is_some()),
                        )
                    }
                    None => (count, 1, false),
                };
                let patches = (u64::from(count) * u64::from(slots), single_step);
                self.lod_draw(
                    preparing,
                    method,
                    auto,
                    &materials,
                    elements.offset,
                    patches,
                )
            }
            _ => self.fixed_draw(preparing, elements.offset, count, (rings, sides)),
        };
        let (cull, scatter) = match (&source, &referenced) {
            (DrawSource::Scattered(scattered), Some(referenced)) => (
                None,
                Some(self.scatter_work(preparing, (scattered, referenced), grids, &draw)),
            ),
            (_, Some(referenced)) => {
                let cull = self.cull_work(preparing, referenced, grids, &draw);
                (Some(cull), None)
            }
            (_, None) => (None, None),
        };
        let draw = match (draw, &self.views[index].culling) {
            (Draw::Vertices { .. }, Some(culling)) if reference_bindings.is_some() => {
                Draw::Indirect {
                    buffer: culling.indirect.clone(),
                }
            }
            (draw, _) => draw,
        };
        let work = Work {
            cull,
            scatter,
            prepass: None,
            quads: reference_bindings
                .as_ref()
                .filter(|_| grids.is_some_and(|grids| grids.quads))
                .map(|bindings| self.quad_work(preparing, bindings)),
            count: false,
            draw_batches: materials.draw_batch_count(),
        };
        self.bind_view(
            preparing,
            key,
            page,
            args,
            reference_bindings,
            materials,
            draw,
            work,
        );
    }

    /// Makes what every kind of view needs, and forgets what it drew before.
    fn fit_view(&mut self, preparing: &Preparing<'_>) {
        let Preparing {
            index,
            device,
            queue,
            ..
        } = *preparing;
        self.receive_pipelines();
        self.device.get_or_insert_with(|| device.clone());
        self.queue.get_or_insert_with(|| queue.clone());
        self.counts.receive();
        self.counts.fit(device, index + 1);
        while self.views.len() <= index {
            self.views.push(View::new());
        }
        let views = self.views.len();
        self.uniforms
            .get_mut()
            .expect("never poisoned")
            .fit(device, views);
        self.views[index].prepared = None;
    }

    /// What the material of a view is drawn for, if it is drawn with one. Only
    /// in its own colours: the colours of LOD are of the type. A view of the
    /// shadow map draws only depth, which a material needs a pipeline of its own
    /// for.
    ///
    /// Fixed steps which stand in for a shader which picks its own detail have no
    /// material: compiling it would hold up the one which stays.
    pub(super) fn material_pass(&self, preparing: &Preparing<'_>, kind: Kind) -> Option<Pass> {
        let in_colors = preparing
            .auto()
            .is_none_or(|auto| auto.colors == LodColors::Shaded);
        let stands_in = kind == Kind::Fixed && preparing.auto().is_some();
        match (
            self.is_shadow_view(preparing.index),
            in_colors && !stands_in,
        ) {
            (true, _) => Some(Pass::Depth),
            (false, true) => Some(Pass::Color),
            (false, false) => None,
        }
    }

    /// The materials a view is drawn with. Slices are
    /// sorted into the draw batches of their pipelines by the LOD prepass:
    /// anything else, or what is not `in_slices`, is drawn without the
    /// materials of its slices.
    fn view_materials(
        &mut self,
        preparing: &Preparing<'_>,
        kind: Kind,
        in_slices: bool,
    ) -> ViewMaterials {
        let Preparing {
            index,
            device,
            queue,
            ref drawable,
            ..
        } = *preparing;
        let has_slices = self.has_slices(index);
        let (key, draw_batches) = match (self.material_pass(preparing, kind), kind) {
            (None, _) => (None, None),
            (Some(pass), Kind::Lod(_)) if in_slices && has_slices => {
                let draw_batches = self.draw_batches(index, device, drawable, kind, pass);
                (None, Some(draw_batches))
            }
            (Some(pass), _) => (self.material_pipeline(preparing, kind, pass), None),
        };
        let materials = ViewMaterials {
            key,
            draw_batches,
            one_sided: match has_slices {
                true => self.slices_one_sided(index),
                false => UsedMaterial::one_sided(self.used(index)),
            },
        };
        if materials.any() {
            self.bind_materials(device, queue);
        }
        materials
    }

    /// Draws `count` elements from `offset` on with steps along and across each.
    fn fixed_draw(
        &mut self,
        preparing: &Preparing<'_>,
        offset: u32,
        count: u32,
        (rings, sides): (u32, u32),
    ) -> (BufferRange, Draw) {
        let view = preparing.view;
        let args = DrawArgs {
            view_projection: view.view_projection.to_cols_array_2d(),
            light: view.light.extend(0.0).to_array(),
            color: view.color.extend(1.0).to_array(),
            world: rows(view.world),
            offset,
            rings,
            sides,
            _padding: 0,
        };
        let args = self.set_args(preparing.index, UniformSlot::Args, &args);
        let vertices = match preparing.drawable.topology {
            Topology::Surface => rings * sides * 6,
            Topology::Line => rings * 2,
        };
        let draw = Draw::Vertices {
            vertices,
            instances: count,
        };
        (args, draw)
    }

    /// Sets a slot of the arguments of view `index`.
    pub(super) fn set_args<T: bytemuck::Pod>(
        &mut self,
        index: usize,
        slot: UniformSlot,
        args: &T,
    ) -> BufferRange {
        let uniforms = self.uniforms.get_mut().expect("never poisoned");
        uniforms.set(index, slot, args)
    }

    /// Binds what the steps before made, for the draw and for the LOD
    /// prepass. The view is ready after it.
    #[allow(clippy::too_many_arguments)]
    fn bind_view(
        &mut self,
        preparing: &Preparing<'_>,
        key: DrawKey,
        page: &wgpu::Buffer,
        args: BufferRange,
        reference_bindings: Option<ReferenceBindings>,
        materials: ViewMaterials,
        draw: Draw,
        mut work: Work,
    ) {
        let Preparing {
            index,
            device,
            queue,
            ..
        } = *preparing;
        let Some(pipeline) = &self.pipelines[&key] else {
            return;
        };
        let slot = &mut self.views[index];
        let lod_buffers = pipeline.lod.as_ref().and(slot.lod.clone());
        let bind_key = BindKey {
            pipeline: key,
            page: page.clone(),
            args: args.clone(),
            reference_bindings: reference_bindings.clone(),
            records: lod_buffers
                .as_ref()
                .map(|buffers| (buffers.records.clone(), buffers.state.clone())),
        };
        let mut entries = vec![whole(0, page), args.entry(1)];
        if let Some(reference_bindings) = &reference_bindings {
            entries.extend(reference_bindings.entries());
        }
        if let Some(buffers) = &lod_buffers {
            entries.extend(buffers.entries());
        }
        let quads = key
            .kind
            .lod()
            .is_some_and(|method| draws_quads(&preparing.drawable, method));
        if let Some(reference_bindings) = reference_bindings.as_ref().filter(|_| quads) {
            entries.push(whole(QUAD_BINDING, &reference_bindings.quad));
        }
        let made = &mut self.bind_groups;
        let bind_group = slot.bound.get(bind_key.clone(), made, |_| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(key.ty),
                layout: &pipeline.layout,
                entries: &entries,
            })
        });
        let material = materials
            .key
            .and_then(|material| self.material_draw(preparing, material, &entries, &bind_key));
        let draw_batches = match (&materials.draw_batches, &lod_buffers) {
            (Some(draw_batches), Some(buffers)) => Some(self.draws_of_batches(
                index,
                device,
                queue,
                draw_batches,
                &entries,
                &bind_key,
                &buffers.state,
            )),
            _ => None,
        };
        // Pages constants are read from first, in the array of all materials.
        if materials.any() {
            self.bind_materials(device, queue);
        }

        work.prepass = lod_buffers.map(|buffers| {
            let mut bound = vec![args.clone()];
            bound.extend(
                reference_bindings
                    .iter()
                    .flat_map(ReferenceBindings::slices),
            );
            bound.extend(buffers.buffers().map(BufferRange::whole));
            ViewPrepass {
                page: page.clone(),
                buffers: bound,
            }
        });
        work.count = work.prepass.is_some()
            && preparing.auto().is_some_and(|auto| auto.count)
            && !self.is_shadow_view(index)
            && self.counts.mark(index);
        self.views[index].prepared = Some(Prepared {
            key,
            bind_group,
            material,
            draw_batches,
            draw,
            work,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_in_is_never_too_much() {
        assert_eq!(stand_in_steps(1), Some(8));
        assert_eq!(stand_in_steps(4096), Some(8));
        assert_eq!(stand_in_steps(4097), Some(4));
        assert_eq!(stand_in_steps(65536), Some(2));
        // The bricks of a small city.
        assert_eq!(stand_in_steps(1 << 20), None);
        assert_eq!(stand_in_steps(u64::MAX), None);
    }
}
