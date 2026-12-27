//! Draws values of the store as they are, without a mesh in between.

mod blocks;
mod bound;
mod clusters;
mod counts;
mod cull;
mod grids;
mod lod;
mod material;
mod occlusion;
mod pipelines;
mod prepare;
mod references;
mod render;
mod scatter;
mod slices;
mod times;
mod uniforms;
mod view;
mod work;

pub use clusters::ReferencesKey;
pub use material::{SharedMaterial, ViewMaterial};
pub use pipelines::{HostLight, SharedPipelines};
pub use prepare::DrawSource;
pub use references::{Places, Prototype, References};
pub use scatter::Scattered;
pub use slices::ViewSlice;
pub use times::{PassKind, PassTime};

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use glam::{Affine3A, Mat4, Vec3};
use oneiroi_core::{background::Background, node::Drawable, wgsl::ShaderError};

use crate::{background::PipelineCache, images::Images};
use oneiroi_shaders::{LodColors, LodMethod};

use self::{
    counts::Counts,
    cull::CullPipelines,
    lod::{LOD_LEAST_SPLIT, LOD_SPLIT_CAPACITY, PrepassViews},
    material::UsedMaterial,
    pipelines::{Built, DrawKey, GridBuffers, Job, MaterialJob, MaterialKey, Pipeline, Target},
    scatter::ScatterPipelines,
    view::View,
};

/// From where and how finely something is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawView {
    /// From the world to clip space.
    pub view_projection: Mat4,
    /// Where what is drawn is in the world.
    pub world: Affine3A,
    /// Points towards the light, in the world. For what has no material.
    pub light: Vec3,
    pub color: Vec3,
    /// Steps along every element.
    pub rings: u32,
    /// Steps across every patch of a surface.
    pub sides: u32,
    /// Lets a surface choose its own steps by how large it appears. `rings`
    /// and `sides` are then only for what can not do that, like a line. Until the
    /// shader for that is there, every patch gets a few fixed ones.
    pub auto: Option<AutoDetail>,
}

/// As much detail as there is to see: every patch of a surface gets as many
/// steps as it takes to look round, more of them as it comes closer. What
/// is flat takes a single one, however large it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoDetail {
    /// How far what is drawn may be off from the surface on screen, in
    /// pixels: with half a pixel the outline of a sphere looks round.
    /// What is tighter than a circle with a radius of 16 pixels may be off
    /// further: it gets steps no shorter than such a circle does.
    pub error: f32,
    /// A piece of a patch never gets more than `2^max_detail_level` steps along a
    /// side. Where a patch needs more and its type allows it, it is cut
    /// into pieces, see [`Drawable::split`](oneiroi_core::node::Drawable::split).
    pub max_detail_level: u32,
    /// The size of the area which is drawn into, in the pixels someone sees, see
    /// [`AutoDetail::area`]. All limits are in these: how far off a surface may be,
    /// and how small a reference is to be a quad, thinned out or left out.
    pub viewport: (f32, f32),
    /// How the surfaces are coloured: by how fine they are drawn, or by
    /// what they are drawn in.
    pub colors: LodColors,
    /// Counts the triangles this makes, see [`DrawStage::triangles`].
    pub count: bool,
}

impl AutoDetail {
    /// The [`error`](Self::error) which nobody notices on a screen: half a pixel.
    pub const ERROR: f32 = 0.5;

    /// The size of an area of `drawn` pixels on a screen whose windows have this
    /// `scale`: 1.5 where a pixel is a third smaller than one at arm's length on a
    /// usual screen. What is too small to see there is as much larger in pixels.
    ///
    /// On a scale below 1 pixels stay what they are, as nothing smaller is drawn.
    pub fn area(drawn: (f32, f32), scale: f32) -> (f32, f32) {
        let scale = scale.max(1.0);
        (drawn.0 / scale, drawn.1 / scale)
    }
}

/// Draws the elements of a [`Drawable`](oneiroi_core::node::Drawable) type
/// straight out of the page they are stored in. Every vertex is computed in the
/// shader from the element and its index, so only the elements themselves are
/// ever stored or uploaded.
///
/// It can draw the same elements into several views, like a camera and the
/// shadow map of a light.
///
/// It has no passes, no light and no shadow map of its own: it records its
/// compute work with [`DrawStage::record_before`] and draws into the passes of
/// whoever has them, like the renderer of `oneiroi-render` or a game engine,
/// with reversed depth.
pub struct DrawStage {
    target: Target,
    /// See [`DrawStage::share_split_room`].
    split_room: u32,
    /// By the name of the data type and the kind of shader. `None` when
    /// the shader is broken.
    pipelines: HashMap<DrawKey, Option<Pipeline>>,
    /// The pipelines of materials, `None` where one is broken: what it is
    /// on is then drawn as if it had none.
    materials: HashMap<MaterialKey, Option<Pipeline>>,
    /// The materials being compiled on another thread, apart from the
    /// shaders of the types, which are all known up front.
    material_background: Option<Background<MaterialJob, Result<Pipeline, ShaderError>>>,
    /// What every view is drawn with, see [`DrawStage::use_material`].
    used: Vec<Option<UsedMaterial>>,
    /// What every view drawn in slices is drawn with, see
    /// [`DrawStage::use_slices`].
    slices: Vec<Vec<slices::UsedSlice>>,
    /// What lights materials, see [`DrawStage::use_host_light`].
    host: Option<HostLight>,
    /// The images materials read, made the first time they are needed.
    images: Option<Images>,
    /// The bind group of [`MATERIALS_GROUP`](oneiroi_shaders::MATERIALS_GROUP).
    materials_bound: Option<(material::MaterialsKey, wgpu::BindGroup)>,
    /// Every page values of materials are read from, which that group binds
    /// for devices with binding arrays.
    pages: material::Pages,
    /// Which views are drawn into a shadow map, see
    /// [`DrawStage::shadow_view`].
    shadow_views: Vec<bool>,
    errors: Vec<ShaderError>,
    /// Whether the device can run task and mesh shaders.
    mesh_shaders: bool,
    views: Vec<View>,
    /// What the prepass of every view counted.
    counts: Counts,
    bind_groups: usize,
    /// How many times where the values of materials are was written.
    table_writes: usize,
    cull: Option<CullPipelines>,
    /// See [`DrawStage::cull_occluded`].
    occlusion: Option<occlusion::Occlusion>,
    /// The clusters of the references views show.
    clusters: Vec<std::sync::Weak<clusters::Clusters>>,
    /// The generators of references on points, by the name of the type of
    /// surface they are spread over. `None` where it is broken.
    scatter: HashMap<&'static str, Option<ScatterPipelines>>,
    /// The types whose shaders are compiled on another thread, by their names.
    drawables: Arc<HashMap<&'static str, Drawable>>,
    /// The shaders still being compiled on another thread.
    background: Option<Background<Job, Built>>,
    /// See [`DrawStage::wake_when_compiled`].
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    cache: Option<PipelineCache>,
    /// Where pipelines other stages compiled are taken from.
    shared: Option<SharedPipelines>,
    /// What every multi draw of buckets is made of, made once.
    grid_buffers: Option<GridBuffers>,
    /// The device views are prepared with, which the bind groups of their LOD
    /// prepass are made on.
    device: Option<wgpu::Device>,
    /// The queue views are prepared with, which writes their uniforms once
    /// a frame before their work is recorded.
    queue: Option<wgpu::Queue>,
    /// The arguments of every view, uploaded together.
    uniforms: Mutex<uniforms::Uniforms>,
    /// The views which went through the LOD prepass together last time, and those which did
    /// so again after the first draw of a frame.
    kept_prepasses: [Mutex<Vec<PrepassViews>>; 2],
    /// How long each pass takes, while benchmarks measure it.
    times: Option<times::PassTimes>,
}

impl DrawStage {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        Self {
            target: Target {
                format: surface_format.add_srgb_suffix(),
                samples: 1,
            },
            split_room: LOD_SPLIT_CAPACITY,
            pipelines: HashMap::new(),
            materials: HashMap::new(),
            material_background: None,
            used: Vec::new(),
            slices: Vec::new(),
            host: None,
            images: None,
            materials_bound: None,
            pages: Default::default(),
            shadow_views: Vec::new(),
            errors: Vec::new(),
            // `ONEIROI_MESH_SHADERS=off` draws with vertex shaders anyway.
            mesh_shaders: device
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER)
                && !std::env::var("ONEIROI_MESH_SHADERS")
                    .is_ok_and(|value| value.eq_ignore_ascii_case("off")),
            views: Vec::new(),
            counts: Counts::new(device, 1),
            bind_groups: 0,
            table_writes: 0,
            cull: None,
            occlusion: None,
            clusters: Vec::new(),
            scatter: HashMap::new(),
            drawables: Arc::default(),
            background: None,
            wake: None,
            cache: None,
            shared: None,
            grid_buffers: None,
            device: None,
            queue: None,
            uniforms: Mutex::new(uniforms::Uniforms::new()),
            kept_prepasses: Default::default(),
            times: None,
        }
    }

    /// How many bind groups were made. While the same value is drawn from
    /// the same view, this does not grow.
    pub fn bind_groups(&self) -> usize {
        self.bind_groups
    }

    /// How many times a view wrote where the values of its materials
    /// are. Materials read their values right where they are, so this
    /// grows only when a value moves, a new value of it computed, or the
    /// images of a material change; never for what a value holds.
    pub fn table_writes(&self) -> usize {
        self.table_writes
    }

    /// How many draws view `index` makes: one for each pipeline of its
    /// slices, see [`DrawStage::use_slices`], and one else.
    pub fn draws(&self, index: usize) -> usize {
        let Some(prepared) = self
            .views
            .get(index)
            .and_then(|view| view.prepared.as_ref())
        else {
            return 0;
        };
        prepared
            .draw_batches
            .as_ref()
            .map_or(1, |draw_batches| draw_batches.draws.len())
    }

    /// How many writes of the arguments of views there were, and how many
    /// bytes they took. One at most for each recording of their work, none
    /// while no view's arguments change.
    pub fn uniform_uploads(&self) -> (usize, u64) {
        self.uniforms.lock().expect("never poisoned").uploads()
    }

    /// The types whose shader did not compile. They are not drawn.
    pub fn errors(&self) -> &[ShaderError] {
        &self.errors
    }

    /// Whether surfaces which choose their own detail are drawn with task
    /// and mesh shaders. That is the case when the device has them.
    pub fn uses_mesh_shaders(&self) -> bool {
        self.mesh_shaders
    }

    /// How surfaces which choose their own detail are drawn: `references` of a shape
    /// always with vertex shaders. Most of them are a few triangles, and mesh
    /// shaders take almost three times as long for those.
    pub(crate) fn lod_method(&self, references: bool) -> LodMethod {
        match self.mesh_shaders && !references {
            true => LodMethod::MeshShader,
            false => LodMethod::VertexPulling,
        }
    }

    /// Draws with vertex shaders only, also where there are mesh shaders.
    pub fn without_mesh_shaders(mut self) -> Self {
        self.mesh_shaders = false;
        self
    }

    /// Draws into passes with `samples` for each pixel, instead of one.
    pub fn with_samples(mut self, samples: u32) -> Self {
        self.target.samples = samples;
        self
    }

    /// Leaves each of `views` views its share of the room for the pieces of
    /// patches which are cut, from when it is prepared next on. A view needs
    /// 40 bytes for every piece it may have, so a stage with a view for each
    /// of many objects would take gigabytes otherwise. A patch which finds
    /// no room is not cut, and coarser up close.
    pub fn share_split_room(&mut self, views: u32) {
        self.split_room = (LOD_SPLIT_CAPACITY / views.max(1)).max(LOD_LEAST_SPLIT);
    }

    /// The rows a view made of references on points, which of them are seen,
    /// and the work it made them with, where tests can copy them from.
    #[doc(hidden)]
    pub fn scattered_buffers(&self, index: usize) -> Option<[wgpu::Buffer; 3]> {
        let view = self.views.get(index)?;
        let scattering = view.scattering.as_ref()?;
        Some([
            scattering.rows.clone(),
            view.culling.as_ref()?.visible.clone(),
            scattering.work.clone(),
        ])
    }

    /// Whether view `index` is drawn as it is meant to be from here on: every
    /// shader it takes is there, those of its materials too.
    pub fn is_complete(&self, index: usize) -> bool {
        let view = self.views.get(index);
        let Some(prepared) = view.and_then(|view| view.prepared.as_ref()) else {
            return false;
        };
        let wanted = self.has_slices(index) || self.used(index).is_some();
        !wanted
            || prepared.material.is_some()
            || prepared.draw_batches.as_ref().is_some_and(|draw_batches| {
                let mut draws = draw_batches.draws.iter();
                draws.all(|batch| batch.material.is_some())
            })
    }

    /// Whether anything is prepared to be drawn.
    pub fn has_prepared(&self) -> bool {
        self.views.iter().any(|view| view.prepared.is_some())
    }

    /// Whether anything is prepared to be drawn into view `index`.
    pub fn is_prepared(&self, index: usize) -> bool {
        let view = self.views.get(index);
        view.is_some_and(|view| view.prepared.is_some())
    }

    /// Draws nothing into view `index` until it is prepared again.
    pub fn clear_view(&mut self, index: usize) {
        if let Some(view) = self.views.get_mut(index) {
            view.prepared = None;
            view.lacks_shader = false;
        }
    }

    /// Draws nothing into any view until something is prepared again. Takes the
    /// shaders which were compiled by now, also if nothing is.
    pub fn clear(&mut self) {
        self.receive_pipelines();
        for view in &mut self.views {
            view.prepared = None;
            view.lacks_shader = false;
        }
    }
}
