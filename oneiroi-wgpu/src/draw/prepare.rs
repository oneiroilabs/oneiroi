//! Preparing what a view draws.

use glam::{Affine3A, Mat4};
use oneiroi_core::{
    node::{Drawable, Topology},
    shader::{DrawArgs, LodColors, eye_of},
    store::Handle,
};

use super::{
    AutoDetail, DrawStage, DrawView,
    bound::whole,
    copies::{CopiedShape, Copies, CopyBindings},
    lod::ViewPrepass,
    material::UsedMaterial,
    pipelines::{DrawKey, Kind, MaterialKey, Pass},
    scatter::Scattered,
    slices::DrawBatches,
    uniforms::{BufferRange, UniformSlot},
    view::{BindKey, Draw, Prepared, View, Work},
};

/// What a view draws, and where that is.
#[derive(Debug, Clone, Copy)]
pub enum DrawSource<'a> {
    /// Elements of the type of the drawable, in the buffer which mirrors
    /// their page of the store.
    Elements(&'a wgpu::Buffer, Handle),
    /// Copies of a shape, of the type of the drawable. Each is drawn
    /// with the detail it needs where it is.
    Copies(Copies<'a>),
    /// Copies of a shape on points spread over another, whose drawable has
    /// [`Drawable::scatter`]. Every view makes its own, as many as can be
    /// seen and the budget allows, and draws them like [`Self::Copies`].
    Scattered(Scattered<'a>),
}

impl<'a> DrawSource<'a> {
    fn shape(&self) -> Option<CopiedShape<'a>> {
        match self {
            Self::Elements(..) => None,
            Self::Copies(copies) => Some(copies.shape),
            Self::Scattered(scattered) => Some(scattered.shape),
        }
    }

    /// The elements which are drawn, those of the shape if there is one.
    fn elements(&self) -> (&'a wgpu::Buffer, Handle) {
        match self {
            Self::Elements(page, handle) => (page, *handle),
            Self::Copies(copies) => copies.shape.elements,
            Self::Scattered(scattered) => scattered.shape.elements,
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
    /// Where the camera is in the world, see [`eye_of`].
    pub(super) eye: [f32; 4],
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

    /// The size of the area which is drawn into, in pixels.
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
    pub(super) batches: Option<DrawBatches>,
    /// Whether what faces away from the camera may be skipped.
    pub(super) one_sided: bool,
}

impl ViewMaterials {
    fn any(&self) -> bool {
        self.key.is_some() || self.batches.as_ref().is_some_and(DrawBatches::has_material)
    }

    pub(super) fn batch_count(&self) -> u32 {
        self.batches.as_ref().map_or(1, DrawBatches::count)
    }
}

impl DrawStage {
    /// Prepares view `index`, numbered from 0, to draw `source`: once a
    /// frame before [`DrawStage::render_view`]. `target_size` is the size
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
        let seen = &local(view);
        let preparing = &Preparing {
            index,
            device,
            queue,
            target_size,
            drawable: drawable.drawn(),
            view: seen,
            eye: eye_of(view.view_projection),
        };
        self.fit_view(preparing);
        self.redraw_while_compiling(index);
        let Some(kind) = self.pick_kind(preparing) else {
            return;
        };
        let ready = match &source {
            DrawSource::Elements(..) => true,
            DrawSource::Copies(_) => self.cull_ready(device),
            DrawSource::Scattered(scattered) => self.scatter_ready(device, scattered.source),
        };
        let key = DrawKey::new(&preparing.drawable, kind);
        if !ready || self.pipelines[&key].is_none() {
            return;
        }
        let in_slices = matches!(source, DrawSource::Elements(..));
        let materials = self.view_materials(preparing, kind, in_slices);
        // The shader of a mask may have been asked for right there.
        self.redraw_while_compiling(index);

        // Copies on points are copies whose rows the view makes.
        let made;
        let copies = match &source {
            DrawSource::Elements(..) => None,
            DrawSource::Copies(copies) => Some(*copies),
            DrawSource::Scattered(scattered) => {
                made = self.fit_scattering(preparing, scattered);
                Some(Copies {
                    rows: (&made.0, made.1),
                    shape: scattered.shape,
                    min_pixels: scattered.min_pixels,
                })
            }
        };
        let (page, elements) = source.elements();
        let count = match &copies {
            Some(copies) if copies.shape.slots == 0 => 0,
            Some(copies) => copies.rows.1.len / preparing.drawable.ty.words,
            None => elements.len / preparing.drawable.ty.words,
        };
        if count == 0 {
            return;
        }
        let scattered = matches!(source, DrawSource::Scattered(_));
        let copy_bindings = copies
            .as_ref()
            .map(|copies| self.bind_copies(preparing, copies, count, scattered));

        let (args, draw) = match (kind.lod(), preparing.auto()) {
            (Some(method), Some(auto)) => {
                let capacity = count * source.shape().map_or(1, |shape| shape.slots);
                let patches = (count, capacity);
                self.lod_draw(
                    preparing,
                    method,
                    auto,
                    &materials,
                    elements.offset,
                    patches,
                )
            }
            _ => self.fixed_draw(preparing, elements.offset, count),
        };
        let vertices = match draw {
            Draw::Vertices { vertices, .. } => vertices,
            _ => 0,
        };
        let (cull, scatter) = match &source {
            DrawSource::Elements(..) => (None, None),
            DrawSource::Copies(copies) => {
                let cull = self.cull_work(preparing, copies, count, vertices);
                (Some((cull, count)), None)
            }
            DrawSource::Scattered(scattered) => (
                None,
                Some(self.scatter_work(preparing, scattered, vertices)),
            ),
        };
        let draw = match (draw, &self.views[index].culling) {
            (Draw::Vertices { .. }, Some(culling)) if copy_bindings.is_some() => Draw::Indirect {
                buffer: culling.indirect.clone(),
            },
            (draw, _) => draw,
        };
        let work = Work {
            cull,
            scatter,
            prepass: None,
            count: false,
            batches: materials.batch_count(),
        };
        self.bind_view(
            preparing,
            key,
            page,
            args,
            copy_bindings,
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
            target_size,
            ..
        } = *preparing;
        self.receive_pipelines();
        self.device.get_or_insert_with(|| device.clone());
        self.queue.get_or_insert_with(|| queue.clone());
        self.counts.receive();
        self.counts.fit(device, index + 1);
        // The depth of a host stands in for one of its own.
        let size = match self.hosted {
            true => (1, 1),
            false => (target_size.0.max(1), target_size.1.max(1)),
        };
        // A view of the shadow map draws into it, with no depth of its own. A
        // host has its own shadow maps.
        let shadow_map = (self.is_shadow_view(index) && !self.hosted)
            .then(|| self.lighting(device, queue).shadow_map().clone());
        while self.views.len() <= index {
            let depth = match &shadow_map {
                Some(shadow_map) if self.views.len() == index => shadow_map.clone(),
                _ => self.depth(device, size),
            };
            self.views.push(View::new(depth));
        }
        let views = self.views.len();
        self.uniforms
            .get_mut()
            .expect("never poisoned")
            .fit(device, views);
        self.views[index].prepared = None;
        match shadow_map {
            Some(shadow_map) => self.views[index].depth = shadow_map,
            None => {
                let texture = self.views[index].depth.texture();
                if (texture.width(), texture.height()) != size {
                    self.views[index].depth = self.depth(device, size);
                }
            }
        }
    }

    /// The materials a view is drawn with, and what lights them. Slices are
    /// sorted into the batches of their pipelines by the LOD prepass:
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
            eye,
            ..
        } = *preparing;
        let casting = self.is_shadow_view(index);
        let has_slices = self.has_slices(index);
        // Only in its own colours: the colours of LOD are of the type. A
        // view of the shadow map draws only depth, which a material needs a
        // pipeline of its own for.
        let in_colors = preparing
            .auto()
            .is_none_or(|auto| auto.colors == LodColors::Shaded);
        let pass = match (casting, in_colors) {
            (true, _) => Some(Pass::Depth),
            (false, true) => Some(Pass::Color),
            (false, false) => None,
        };
        let (key, batches) = match (pass, kind) {
            (None, _) => (None, None),
            (Some(pass), Kind::Lod(_)) if in_slices && has_slices => {
                let batches = self.batches(index, device, drawable, kind, pass);
                (None, Some(batches))
            }
            (Some(pass), _) => (
                self.material_pipeline(index, device, drawable, kind, pass),
                None,
            ),
        };
        let materials = ViewMaterials {
            key,
            batches,
            one_sided: match has_slices {
                true => self.slices_one_sided(index),
                false => UsedMaterial::one_sided(self.used(index)),
            },
        };
        match (materials.any(), casting) {
            (true, false) => {
                self.environment(device, queue, eye);
            }
            // A mask reads its images for its holes too.
            (true, true) => {
                self.bind_lighting(device, queue);
            }
            (false, _) => {}
        }
        materials
    }

    /// Draws `count` elements from `offset` on with the steps of the view.
    fn fixed_draw(
        &mut self,
        preparing: &Preparing<'_>,
        offset: u32,
        count: u32,
    ) -> (BufferRange, Draw) {
        let view = preparing.view;
        let (rings, sides) = (view.rings.max(1), view.sides.max(1));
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
        copy_bindings: Option<CopyBindings>,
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
            copy_bindings: copy_bindings.clone(),
            records: lod_buffers
                .as_ref()
                .map(|buffers| (buffers.records.clone(), buffers.state.clone())),
        };
        let mut entries = vec![whole(0, page), args.entry(1)];
        if let Some(copy_bindings) = &copy_bindings {
            entries.extend(copy_bindings.entries());
        }
        if let Some(buffers) = &lod_buffers {
            entries.extend(buffers.entries());
        }
        let made = &mut self.bind_groups;
        let bind_group = slot.bound.get(bind_key.clone(), made, |_| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(key.ty),
                layout: &pipeline.layout,
                entries: &entries,
            })
        });
        let material = materials.key.and_then(|material| {
            self.material_draw(index, device, queue, material, &entries, &bind_key)
        });
        let batches = match (&materials.batches, &lod_buffers) {
            (Some(batches), Some(buffers)) => Some(self.batch_draws(
                index,
                device,
                queue,
                batches,
                &entries,
                &bind_key,
                &buffers.state,
            )),
            _ => None,
        };
        // Pages constants are read from first, in the array of the lighting.
        if materials.any() {
            self.bind_lighting(device, queue);
        }

        work.prepass = lod_buffers.map(|buffers| {
            let mut bound = vec![args.clone()];
            bound.extend(copy_bindings.iter().flat_map(CopyBindings::slices));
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
            batches,
            draw,
            work,
        });
    }
}
