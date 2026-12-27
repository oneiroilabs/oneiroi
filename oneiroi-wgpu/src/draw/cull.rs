//! Finding the references worth drawing.

use oneiroi_core::{node::ShapeQuad, wgsl::ShaderError};
use oneiroi_shaders::{
    CULL_WORDS, CullArgs, Culled, Grids, LOD_GRIDS, NO_GRIDS, QUAD_BINDING, Sight, VISIBLE_HEADER,
};

use std::sync::{Arc, OnceLock};

use super::{
    DrawStage,
    blocks::BlockPipelines,
    bound::whole,
    grids::most_looked_at,
    occlusion::occlusion_layout,
    pipelines::Job,
    prepare::Preparing,
    references::{Referenced, ReferencesAre},
    uniforms::UniformSlot,
    view::{CullBy, CullKey, CullWork, Draw, EachWork},
};
use crate::background::PipelineCache;

/// References fewer pixels across are thinned out, see
/// [`CullArgs::thin_pixels`]: about where references on points fade out as well.
const THIN_PIXELS: f32 = 6.0;

/// Fewer references than that are all drawn. They take little time, and are more
/// often things of their own, like the posts of a fence, than leaves.
pub(super) const THIN_REFERENCES: u32 = 1 << 13;

/// See [`CullArgs::thin_pixels`].
pub(super) fn thin_pixels(preparing: &Preparing<'_>, referenced: &Referenced<'_>) -> f32 {
    match preparing.auto() {
        Some(_) if referenced.together() >= THIN_REFERENCES => THIN_PIXELS,
        _ => 0.0,
    }
}

/// The pipelines which find the references worth drawing, see
/// [`cull`](oneiroi_shaders::cull). The same for every type.
#[derive(Clone)]
pub(super) struct CullPipelines {
    pub(super) layout: wgpu::BindGroupLayout,
    each: EachPipelines,
    /// Those which leave out what is hidden. Compiled when a view does so for the first time,
    /// so that no host waits for them which never does.
    each_occluded: Arc<OnceLock<EachPipelines>>,
    pub(super) finish: wgpu::ComputePipeline,
    /// For references which are places of a block.
    pub(super) blocks: BlockPipelines,
    /// What `cull_clustered` reads besides: the clusters.
    pub(super) clusters_layout: wgpu::BindGroupLayout,
    /// Finds the clusters of references.
    pub(super) find_clusters: wgpu::ComputePipeline,
    pub(super) find_layout: wgpu::BindGroupLayout,
    /// Works out the quads of the smallest references, see [`quads`](fn@oneiroi_shaders::quads).
    pub(super) quads: wgpu::ComputePipeline,
    pub(super) quads_layout: wgpu::BindGroupLayout,
}

/// What culls references one by one, for each way they are kept.
#[derive(Clone)]
pub(super) struct EachPipelines {
    pub(super) rows: wgpu::ComputePipeline,
    /// For references whose clusters are known.
    pub(super) clustered: wgpu::ComputePipeline,
    /// For [placed](oneiroi_core::node::Drawable::placed) references.
    pub(super) placed: wgpu::ComputePipeline,
}

impl EachPipelines {
    fn new(
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        layout: &wgpu::BindGroupLayout,
        clusters_layout: &wgpu::BindGroupLayout,
        occlusion: bool,
    ) -> Self {
        let tests = occlusion.then(|| occlusion_layout(device));
        let pipeline = |culled| {
            let wgsl = oneiroi_shaders::cull(culled, occlusion);
            let clusters = (culled == Culled::Clustered).then_some(clusters_layout);
            let layouts = [Some(layout), clusters, tests.as_ref()];
            let used = layouts
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |last| last + 1);
            compute_pipeline(
                device,
                cache,
                &module(device, wgsl),
                &layouts[..used],
                "cs_cull",
            )
        };
        Self {
            rows: pipeline(Culled::Rows),
            clustered: pipeline(Culled::Clustered),
            placed: pipeline(Culled::Placed),
        }
    }
}

/// A shader of the culling, and what it was written as.
fn module(
    device: &wgpu::Device,
    wgsl: Result<String, ShaderError>,
) -> (String, wgpu::ShaderModule) {
    let wgsl = wgsl.expect("the cull shader is valid, a test checks it");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Oneiroi Cull"),
        source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
    });
    (wgsl, module)
}

fn compute_pipeline(
    device: &wgpu::Device,
    cache: Option<&PipelineCache>,
    (wgsl, module): &(String, wgpu::ShaderModule),
    layouts: &[Option<&wgpu::BindGroupLayout>],
    entry: &str,
) -> wgpu::ComputePipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: layouts,
        immediate_size: 0,
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(&layout),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: cache.map(|cache| cache.get((&**wgsl, entry))),
    })
}

/// What a view needs to cull references: where the visible ones go, the
/// arguments of the draw after it, and the spheres around the shape. Its
/// own arguments are a slot of [`Uniforms`](super::uniforms::Uniforms).
pub(super) struct Culling {
    pub(super) spheres: wgpu::Buffer,
    /// What `spheres` holds, so they are only uploaded when they change.
    uploaded: Vec<[f32; 4]>,
    pub(super) quad: wgpu::Buffer,
    /// What `quad` holds.
    uploaded_quad: Option<ShapeQuad>,
    pub(super) visible: wgpu::Buffer,
    pub(super) indirect: wgpu::Buffer,
}

/// Which lists of visible references a view has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lists {
    /// Of those whose patches are looked at.
    Looked,
    /// One for each grid as well, which take twice the room, see `visible.wgsl`.
    Grids,
    /// The same, with the quads of the smallest ones behind them, see
    /// [`quads`](fn@oneiroi_shaders::quads).
    Quads,
}

impl Lists {
    pub(super) fn of(grids: Option<&Grids>) -> Self {
        match grids {
            None => Self::Looked,
            Some(grids) if grids.quads => Self::Quads,
            Some(_) => Self::Grids,
        }
    }

    /// How many words they have for each reference: 2 for each entry of a list, and 4 for
    /// a quad.
    fn words(self) -> u64 {
        match self {
            Self::Looked => 2,
            Self::Grids => 4,
            Self::Quads => 8,
        }
    }
}

impl CullPipelines {
    pub(super) fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let plain = module(device, oneiroi_shaders::cull(Culled::Rows, false));
        let find = module(device, oneiroi_shaders::clusters());
        let quads = module(device, oneiroi_shaders::quads());
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Cull"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(1, wgpu::BufferBindingType::Uniform),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(3, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(4, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(5, wgpu::BufferBindingType::Storage { read_only: true }),
            ],
        });
        let clusters_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Clusters"),
            entries: &[buffer(
                0,
                wgpu::BufferBindingType::Storage { read_only: true },
            )],
        });
        let find_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Find Clusters"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(1, wgpu::BufferBindingType::Uniform),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(6, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let quads_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Quads"),
            entries: &[
                buffer(3, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(5, wgpu::BufferBindingType::Uniform),
                buffer(6, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(QUAD_BINDING, wgpu::BufferBindingType::Uniform),
            ],
        });
        let pipeline =
            |module, layout, entry| compute_pipeline(device, cache, module, &[Some(layout)], entry);
        Self {
            each: EachPipelines::new(device, cache, &layout, &clusters_layout, false),
            each_occluded: Default::default(),
            blocks: BlockPipelines::new(device, cache),
            finish: pipeline(&plain, &layout, "cs_finish"),
            find_clusters: pipeline(&find, &find_layout, "cs_clusters"),
            quads: pipeline(&quads, &quads_layout, "cs_quads"),
            quads_layout,
            clusters_layout,
            find_layout,
            layout,
        }
    }

    /// Those which cull references one by one, with `occlusion` the ones which leave out what
    /// is hidden, once a view was prepared for that.
    pub(super) fn each(&self, occlusion: bool) -> &EachPipelines {
        match occlusion {
            true => self.each_occluded.get().expect("made with the work"),
            false => &self.each,
        }
    }
}

impl Culling {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            spheres: Self::storage(device, "Oneiroi Spheres", 16),
            uploaded: Vec::new(),
            quad: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Quad"),
                size: size_of::<ShapeQuad>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            uploaded_quad: None,
            visible: Self::storage(device, "Oneiroi Visible", 4 * (VISIBLE_HEADER + 2)),
            indirect: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Indirect"),
                size: CULL_WORDS * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            }),
        }
    }

    fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    /// Makes the buffers large enough for the `lists` of `rows` references and `spheres`.
    pub(super) fn fit(&mut self, device: &wgpu::Device, rows: u32, lists: Lists, spheres: usize) {
        let visible = 4 * (VISIBLE_HEADER + lists.words() * u64::from(rows));
        if self.visible.size() < visible {
            self.visible = Self::storage(device, "Oneiroi Visible", visible.next_power_of_two());
        }
        let spheres = 16 * spheres.max(1) as u64;
        if self.spheres.size() < spheres {
            self.spheres = Self::storage(device, "Oneiroi Spheres", spheres.next_power_of_two());
            self.uploaded.clear();
        }
    }

    /// Uploads the spheres of a shape, unless it still is the last one: it
    /// seldom changes while its references are drawn.
    pub(super) fn upload(&mut self, queue: &wgpu::Queue, spheres: &[[f32; 4]]) {
        if !spheres.is_empty() && self.uploaded != spheres {
            queue.write_buffer(&self.spheres, 0, bytemuck::cast_slice(spheres));
            self.uploaded.clear();
            self.uploaded.extend_from_slice(spheres);
        }
    }

    /// The same for how the smallest references to the shape are drawn.
    pub(super) fn upload_quad(&mut self, queue: &wgpu::Queue, quad: &ShapeQuad) {
        if self.uploaded_quad.as_ref() != Some(quad) {
            queue.write_buffer(&self.quad, 0, bytemuck::bytes_of(quad));
            self.uploaded_quad = Some(*quad);
        }
    }
}

impl DrawStage {
    /// Whether references can be culled. Compiles what does it, at once if
    /// no other thread is at it already.
    pub(super) fn cull_ready(&mut self, device: &wgpu::Device) -> bool {
        if self.cull.is_none() {
            if self.is_pending(Job::Cull) {
                self.hurry(Job::Cull);
                return false;
            }
            self.cull = Some(self.source().cull(device));
        }
        true
    }

    /// What finds the ones worth drawing among `referenced`, for `draw`.
    pub(super) fn cull_work(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
    ) -> CullWork {
        let occlusion = self.occlusion_bound(preparing, referenced, draw);
        if referenced.are == ReferencesAre::Blocks {
            return CullWork::Blocks(
                self.block_work(preparing, referenced, grids, draw, occlusion),
            );
        }
        let index = preparing.index;
        let clusters = self.clusters(preparing, referenced);
        let args = CullArgs {
            view_projection: preparing.view.view_projection.to_cols_array_2d(),
            grid_scales: grids.map_or(NO_GRIDS, Grids::scales),
            most_looked_at: most_looked_at(referenced, grids),
            finest_list: LOD_GRIDS as u32,
            viewport: preparing.viewport(),
            min_pixels: referenced.min_pixels,
            rows_offset: referenced.rows.1,
            rows: referenced.count,
            slots: referenced.slots,
            vertices: draw.vertices(),
            thin_pixels: thin_pixels(preparing, referenced),
            places_offset: referenced.places_offset,
            values_offset: referenced.values_offset,
            rows_each: referenced.rows_each,
            _padding: [0; 3],
            sight: Sight::of(preparing.view.view_projection),
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let cache = self.source().cache;
        let pipelines = self.cull.as_ref().expect("the view waited for it");
        if occlusion.is_some() {
            pipelines.each_occluded.get_or_init(|| {
                let (each, clusters) = (&pipelines.layout, &pipelines.clusters_layout);
                EachPipelines::new(preparing.device, cache, each, clusters, true)
            });
        }
        let slot = &mut self.views[index];
        let culling = slot.culling.as_ref().expect("made with the references");
        let key = CullKey {
            rows: referenced.rows.0.clone(),
            table: referenced.groups.0.clone(),
            args,
            spheres: culling.spheres.clone(),
            visible: culling.visible.clone(),
        };
        let (args, spheres) = (key.args.clone(), key.spheres.clone());
        let bind_group = slot.cull_bound.get(key, &mut self.bind_groups, |key| {
            preparing
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Cull"),
                    layout: &pipelines.layout,
                    entries: &[
                        key.rows.entry(0),
                        key.args.entry(1),
                        whole(2, &key.spheres),
                        whole(3, &key.visible),
                        whole(4, &culling.indirect),
                        whole(5, &key.table),
                    ],
                })
        });
        let by = match (referenced.are, clusters) {
            (ReferencesAre::Placed, _) => CullBy::Places,
            (ReferencesAre::Rows, None) => CullBy::Rows,
            (ReferencesAre::Rows, Some(clusters)) => CullBy::Clusters(self.use_clusters(
                preparing.device,
                referenced,
                clusters,
                &args,
                &spheres,
            )),
            (ReferencesAre::Blocks, _) => unreachable!("blocks have shaders of their own"),
        };
        CullWork::Each(EachWork {
            bind_group,
            occlusion,
            by,
            references: referenced.count,
            finishes: draw.is_fixed(),
        })
    }
}
