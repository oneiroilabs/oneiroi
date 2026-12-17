//! Preparing what a view draws.

use oneiroi_core::{
    node::{Drawable, Topology},
    shader::{
        CullArgs, DrawArgs, InstanceArgs, LodArgs, LodMethod, LodShader, MAX_LOD_LEVEL, eye_of,
    },
    store::Handle,
};

use super::{
    DrawStage, DrawView,
    cull::{CullPipelines, Culling},
    instanced::{Instanced, instanced_bindings},
    lod::{LOD_EXTRA_RECORDS, LodBuffers, ViewPrepass},
    pipelines::{Job, Kind, bucket_vertices, compile},
    view::{BindKey, Draw, Prepared, View, Work},
};

impl DrawStage {
    /// [`DrawStage::prepare_view`] for the first view.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        view: &DrawView,
    ) {
        self.prepare_view(0, device, queue, target_size, drawable, page, handle, view);
    }

    /// Call once per frame before [`DrawStage::render_view`], with the
    /// value to draw: `handle` says where its elements are inside `page`,
    /// the buffer which mirrors that page of the store. `target_size` is
    /// the size of the whole target in pixels. Views are numbered from 0.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        view: &DrawView,
    ) {
        self.prepare_any(
            index,
            device,
            queue,
            target_size,
            drawable,
            page,
            handle,
            None,
            view,
        );
    }

    /// [`DrawStage::prepare_view`] for instances, whose `drawable` is the
    /// one of their type: `page` and `handle` are where the elements of
    /// their shape are, `instanced` where the rows and the groups of the
    /// shape are. Every instance is drawn where it is, with the detail it
    /// needs there.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_instances_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        instanced: Instanced<'_>,
        view: &DrawView,
    ) {
        self.prepare_any(
            index,
            device,
            queue,
            target_size,
            drawable,
            page,
            handle,
            Some(instanced),
            view,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_any(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        instanced: Option<Instanced<'_>>,
        view: &DrawView,
    ) {
        self.receive_pipelines();
        if self.gpu.is_none() {
            self.gpu = Some((device.clone(), queue.clone()));
        }
        self.counts.receive();
        self.counts.fit(device, index + 1);
        let size = (target_size.0.max(1), target_size.1.max(1));
        while self.views.len() <= index {
            let depth = self.depth(device, size);
            self.views.push(View::new(device, depth));
        }
        self.views[index].prepared = None;
        let texture = self.views[index].depth.texture();
        if (texture.width(), texture.height()) != size {
            self.views[index].depth = self.depth(device, size);
        }

        // A surface picks its own detail if it is asked to, with mesh
        // shaders where the device has them.
        let auto = view.auto.filter(|_| drawable.topology == Topology::Surface);
        let kind = loop {
            let kind = match auto {
                Some(_) if self.mesh_shaders => Kind::Lod(LodMethod::MeshShader),
                Some(_) => Kind::Lod(LodMethod::VertexPulling),
                None => Kind::Fixed,
            };
            let key = (drawable.ty.name, kind);
            if self.pipelines.contains_key(&key) {
                break kind;
            }
            if self.is_pending(Job::Draw(key.0, kind)) {
                // What is on screen is compiled before everything else: the
                // shader of fixed steps, then the one which picks its own
                // detail.
                self.hurry(Job::Draw(key.0, kind));
                self.hurry(Job::Draw(key.0, Kind::Fixed));
                // While the shader which picks its own detail compiles, the
                // one of fixed steps draws. Until that one is there as well,
                // nothing is drawn.
                if kind != Kind::Fixed && self.pipelines.contains_key(&(key.0, Kind::Fixed)) {
                    break Kind::Fixed;
                }
                return;
            }
            match compile(device, self.format, self.cache.as_ref(), drawable, kind) {
                Ok(pipeline) => {
                    self.pipelines.insert(key, Some(pipeline));
                    break kind;
                }
                // Where the backend can not take the mesh shaders, every
                // surface is drawn with vertex shaders instead.
                Err(error) if kind == Kind::Lod(LodMethod::MeshShader) => {
                    eprintln!("oneiroi: drawing without mesh shaders: {error}");
                    self.errors.push(error);
                    self.mesh_shaders = false;
                }
                Err(error) => {
                    self.errors.push(error);
                    self.pipelines.insert(key, None);
                    break kind;
                }
            }
        };
        if instanced.is_some() && self.cull.is_none() {
            if self.is_pending(Job::Cull) {
                self.hurry(Job::Cull);
                return;
            }
            self.cull = Some(CullPipelines::new(device, self.cache.as_ref()));
        }
        let key = (drawable.ty.name, kind);
        let Some(pipeline) = &self.pipelines[&key] else {
            return;
        };
        let slot = &mut self.views[index];

        let instances = match &instanced {
            Some(instanced) => match instanced.slots {
                0 => 0,
                _ => instanced.rows.1.len / drawable.ty.words,
            },
            None => handle.len / drawable.ty.words,
        };
        if instances == 0 {
            return;
        }
        // Where the rows of instances and the groups of their shape are,
        // and where the culling puts the visible ones.
        let extra = instanced.map(|instanced| {
            let args = InstanceArgs {
                rows_offset: instanced.rows.1.offset,
                rows: instances,
                groups_offset: instanced.groups.1.offset,
                groups: instanced.groups.1.len,
                elements: instanced.elements,
                slots: instanced.slots,
                _padding: [0; 2],
            };
            queue.write_buffer(&slot.instance_uniform, 0, bytemuck::bytes_of(&args));
            let culling = slot.culling.get_or_insert_with(|| Culling::new(device));
            culling.fit(device, instances, instanced.spheres.len());
            (
                instanced.rows.0.clone(),
                instanced.groups.0.clone(),
                culling.visible.clone(),
            )
        });
        let view_projection = view.view_projection.to_cols_array_2d();
        let light = view.light.extend(0.0).to_array();
        let color = view.color.extend(1.0).to_array();

        // How many patches there can be, each with a record of its own.
        let capacity = instanced.map_or(instances, |instanced| instances * instanced.slots);
        let (uniform, mut draw, vertices, count) = match (kind, auto) {
            (Kind::Lod(method), Some(auto)) => {
                // What one task workgroup asks of mesh shaders has to fit
                // into its payload.
                let max_level = auto.max_level.min(match method {
                    LodMethod::MeshShader => LodShader::MESH_MAX_LEVEL,
                    LodMethod::VertexPulling => MAX_LOD_LEVEL,
                });
                // Room for the pieces of patches which are cut: a patch
                // which has none left stays whole.
                let (extra, max_split) = match drawable.split {
                    true => (LOD_EXTRA_RECORDS, LodShader::MAX_SPLIT),
                    false => (0, 1),
                };
                let args = LodArgs {
                    view_projection,
                    light,
                    color,
                    eye: eye_of(view.view_projection),
                    viewport: [auto.viewport.0.max(1.0), auto.viewport.1.max(1.0)],
                    pixels: auto.pixels,
                    offset: handle.offset,
                    max_level,
                    debug: auto.colors.word(),
                    patches: instances,
                    capacity,
                    extra,
                    max_split,
                    _padding: [0; 2],
                };
                queue.write_buffer(&slot.lod_uniform, 0, bytemuck::bytes_of(&args));
                let buffers = slot.lod.get_or_insert_with(|| LodBuffers::new(device));
                buffers.fit(device, capacity + extra);
                let state = buffers.state.clone();
                let draw = match method {
                    LodMethod::MeshShader => Draw::Tasks { state },
                    LodMethod::VertexPulling => Draw::Buckets {
                        state,
                        vertices: self
                            .bucket_vertices
                            .get_or_insert_with(|| bucket_vertices(device))
                            .clone(),
                    },
                };
                (&slot.lod_uniform, draw, 0, auto.count)
            }
            _ => {
                let (rings, sides) = (view.rings.max(1), view.sides.max(1));
                let args = DrawArgs {
                    view_projection,
                    light,
                    color,
                    offset: handle.offset,
                    rings,
                    sides,
                    _padding: 0,
                };
                queue.write_buffer(&slot.uniform, 0, bytemuck::bytes_of(&args));
                let vertices = match drawable.topology {
                    Topology::Surface => rings * sides * 6,
                    Topology::Line => rings * 2,
                };
                (
                    &slot.uniform,
                    Draw::Vertices {
                        vertices,
                        instances,
                    },
                    vertices,
                    false,
                )
            }
        };

        // Instances are culled first, and then drawn as many as are left.
        let mut cull = None;
        if let (Some(instanced), Some(culling), Some(pipelines)) =
            (instanced, &mut slot.culling, &self.cull)
        {
            let viewport = view
                .auto
                .map_or((target_size.0 as f32, target_size.1 as f32), |auto| {
                    auto.viewport
                });
            let args = CullArgs {
                view_projection,
                viewport: [viewport.0.max(1.0), viewport.1.max(1.0)],
                min_pixels: instanced.min_pixels,
                rows_offset: instanced.rows.1.offset,
                rows: instances,
                slots: instanced.slots,
                vertices,
                _padding: 0,
            };
            queue.write_buffer(&culling.uniform, 0, bytemuck::bytes_of(&args));
            // The shape of instances seldom changes while they are drawn.
            if !instanced.spheres.is_empty() && culling.uploaded != instanced.spheres {
                queue.write_buffer(&culling.spheres, 0, bytemuck::cast_slice(instanced.spheres));
                culling.uploaded.clear();
                culling.uploaded.extend_from_slice(instanced.spheres);
            }
            let key = [
                instanced.rows.0.clone(),
                culling.spheres.clone(),
                culling.visible.clone(),
            ];
            let bind_group = match &slot.cull_bound {
                Some((bound, bind_group)) if *bound == key => bind_group.clone(),
                _ => {
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Oneiroi Cull"),
                        layout: &pipelines.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: instanced.rows.0.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: culling.uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: culling.spheres.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: culling.visible.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: culling.indirect.as_entire_binding(),
                            },
                        ],
                    });
                    self.bind_groups += 1;
                    slot.cull_bound = Some((key, bind_group.clone()));
                    bind_group
                }
            };
            cull = Some((bind_group, instances));
            if let Draw::Vertices { .. } = draw {
                draw = Draw::Indirect {
                    buffer: culling.indirect.clone(),
                };
            }
        }

        let lod = pipeline.lod.as_ref().zip(slot.lod.as_ref());
        let bind_key = BindKey {
            pipeline: key,
            page: page.clone(),
            lod: std::ptr::eq(uniform, &slot.lod_uniform),
            instanced: extra.clone(),
            records: lod.map(|(_, buffers)| buffers.records.clone()),
        };
        let bind_group = match &slot.bound {
            Some((bound, bind_group)) if *bound == bind_key => bind_group.clone(),
            _ => {
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: page.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                ];
                if let Some((rows, groups, visible)) = &extra {
                    entries.extend(instanced_bindings(
                        rows,
                        groups,
                        &slot.instance_uniform,
                        visible,
                    ));
                }
                if let Some((_, buffers)) = lod {
                    entries.extend(buffers.entries());
                }
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(key.0),
                    layout: &pipeline.layout,
                    entries: &entries,
                });
                self.bind_groups += 1;
                slot.bound = Some((bind_key, bind_group.clone()));
                bind_group
            }
        };

        // Which pieces every patch is cut into, how fine each is drawn and
        // which are seen, sorted into buckets: recorded with the draw.
        let prepass = lod.map(|(_, buffers)| {
            let mut bound = vec![slot.lod_uniform.clone()];
            if let Some((rows, groups, visible)) = &extra {
                bound.extend([
                    rows.clone(),
                    groups.clone(),
                    slot.instance_uniform.clone(),
                    visible.clone(),
                ]);
            }
            bound.extend(buffers.buffers().map(Clone::clone));
            ViewPrepass {
                page: page.clone(),
                buffers: bound,
            }
        });
        let count = prepass.is_some() && count && self.counts.mark(index);
        self.views[index].prepared = Some(Prepared {
            key,
            bind_group,
            draw,
            work: Work {
                cull,
                prepass,
                count,
            },
        });
    }
}
