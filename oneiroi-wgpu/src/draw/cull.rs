//! Finding the copies worth drawing.

use oneiroi_core::{node::ShapeQuad, wgsl::ShaderError};
use oneiroi_shaders::{
    CULL_WORDS, CullArgs, Culled, Grids, LOD_GRIDS, NO_GRIDS, Sight, VISIBLE_HEADER,
};

use super::{
    DrawStage,
    blocks::BlockPipelines,
    bound::whole,
    copies::{Copied, CopiesAre},
    grids::most_looked_at,
    pipelines::Job,
    prepare::Preparing,
    uniforms::UniformSlot,
    view::{CullBy, CullKey, CullWork, Draw, EachWork},
};
use crate::background::PipelineCache;

/// Copies fewer pixels across are thinned out, see
/// [`CullArgs::thin_pixels`]: about where copies on points fade out as well.
const THIN_PIXELS: f32 = 6.0;

/// Fewer copies than that are all drawn. They take little time, and are more
/// often things of their own, like the posts of a fence, than leaves.
pub(super) const THIN_COPIES: u32 = 1 << 13;

/// See [`CullArgs::thin_pixels`].
pub(super) fn thin_pixels(preparing: &Preparing<'_>, copied: &Copied<'_>) -> f32 {
    match preparing.auto() {
        Some(_) if copied.together() >= THIN_COPIES => THIN_PIXELS,
        _ => 0.0,
    }
}

/// The pipelines which find the copies worth drawing, see
/// [`cull`](oneiroi_shaders::cull). The same for every type.
#[derive(Clone)]
pub(super) struct CullPipelines {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) cull: wgpu::ComputePipeline,
    /// For [placed](oneiroi_core::node::Drawable::placed) copies.
    pub(super) cull_placed: wgpu::ComputePipeline,
    pub(super) finish: wgpu::ComputePipeline,
    /// For copies whose clusters are known.
    pub(super) cull_clustered: wgpu::ComputePipeline,
    /// For copies which are places of a block.
    pub(super) blocks: BlockPipelines,
    /// What `cull_clustered` reads besides: the clusters.
    pub(super) clusters_layout: wgpu::BindGroupLayout,
    /// Finds the clusters of copies.
    pub(super) find_clusters: wgpu::ComputePipeline,
    pub(super) find_layout: wgpu::BindGroupLayout,
}

/// What a view needs to cull copies: where the visible ones go, the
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

impl CullPipelines {
    pub(super) fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let module = |wgsl: Result<String, ShaderError>| {
            let wgsl = wgsl.expect("the cull shader is valid, a test checks it");
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Oneiroi Cull"),
                source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
            });
            (wgsl, module)
        };
        let plain = module(oneiroi_shaders::cull(Culled::Rows));
        let clustered = module(oneiroi_shaders::cull(Culled::Clustered));
        let placed = module(oneiroi_shaders::cull(Culled::Placed));
        let find = module(oneiroi_shaders::clusters());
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
        let pipeline = |(wgsl, module): &(String, wgpu::ShaderModule),
                        layouts: &[Option<&wgpu::BindGroupLayout>],
                        entry| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&**wgsl, entry))),
            })
        };
        Self {
            cull: pipeline(&plain, &[Some(&layout)], "cs_cull"),
            cull_placed: pipeline(&placed, &[Some(&layout)], "cs_cull"),
            cull_clustered: pipeline(
                &clustered,
                &[Some(&layout), Some(&clusters_layout)],
                "cs_cull",
            ),
            blocks: BlockPipelines::new(device, cache),
            finish: pipeline(&plain, &[Some(&layout)], "cs_finish"),
            find_clusters: pipeline(&find, &[Some(&find_layout)], "cs_clusters"),
            clusters_layout,
            find_layout,
            layout,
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

    /// Makes the buffers large enough for `rows` copies and `spheres`. With `grids`
    /// there are twice as many places for copies, see `visible.wgsl`.
    pub(super) fn fit(&mut self, device: &wgpu::Device, rows: u32, grids: bool, spheres: usize) {
        let places = u64::from(rows) * if grids { 2 } else { 1 };
        let visible = 4 * (VISIBLE_HEADER + 2 * places);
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
    /// seldom changes while its copies are drawn.
    pub(super) fn upload(&mut self, queue: &wgpu::Queue, spheres: &[[f32; 4]]) {
        if !spheres.is_empty() && self.uploaded != spheres {
            queue.write_buffer(&self.spheres, 0, bytemuck::cast_slice(spheres));
            self.uploaded.clear();
            self.uploaded.extend_from_slice(spheres);
        }
    }

    /// The same for how the smallest copies of the shape are drawn.
    pub(super) fn upload_quad(&mut self, queue: &wgpu::Queue, quad: &ShapeQuad) {
        if self.uploaded_quad.as_ref() != Some(quad) {
            queue.write_buffer(&self.quad, 0, bytemuck::bytes_of(quad));
            self.uploaded_quad = Some(*quad);
        }
    }
}

impl DrawStage {
    /// Whether copies can be culled. Compiles what does it, at once if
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

    /// What finds the ones worth drawing among `copied`, for `draw`.
    pub(super) fn cull_work(
        &mut self,
        preparing: &Preparing<'_>,
        copied: &Copied<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
    ) -> CullWork {
        if copied.are == CopiesAre::Blocks {
            return CullWork::Blocks(self.block_work(preparing, copied, grids, draw));
        }
        let index = preparing.index;
        let clusters = self.clusters(preparing, copied);
        let args = CullArgs {
            view_projection: preparing.view.view_projection.to_cols_array_2d(),
            grid_scales: grids.map_or(NO_GRIDS, Grids::scales),
            most_looked_at: most_looked_at(copied, grids),
            finest_list: LOD_GRIDS as u32,
            viewport: preparing.viewport(),
            min_pixels: copied.min_pixels,
            rows_offset: copied.rows.1,
            rows: copied.count,
            slots: copied.slots,
            vertices: draw.vertices(),
            thin_pixels: thin_pixels(preparing, copied),
            places_offset: copied.places_offset,
            values_offset: copied.values_offset,
            rows_each: copied.rows_each,
            _padding: [0; 3],
            sight: Sight::of(preparing.view.view_projection),
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let pipelines = self.cull.as_ref().expect("the view waited for it");
        let slot = &mut self.views[index];
        let culling = slot.culling.as_ref().expect("made with the copies");
        let key = CullKey {
            rows: copied.rows.0.clone(),
            table: copied.groups.0.clone(),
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
        let by = match (copied.are, clusters) {
            (CopiesAre::Placed, _) => CullBy::Places,
            (CopiesAre::Rows, None) => CullBy::Rows,
            (CopiesAre::Rows, Some(clusters)) => CullBy::Clusters(self.use_clusters(
                preparing.device,
                copied,
                clusters,
                &args,
                &spheres,
            )),
            (CopiesAre::Blocks, _) => unreachable!("blocks have shaders of their own"),
        };
        CullWork::Each(EachWork {
            bind_group,
            by,
            copies: copied.count,
            finishes: draw.is_fixed(),
        })
    }
}
