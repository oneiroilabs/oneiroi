//! Preparing what a view draws.

use oneiroi_core::{
    node::{Drawable, Topology},
    shader::{
        CullArgs, DrawArgs, InstanceArgs, LOD_RECORD_WORDS, LodArgs, LodColors, LodMethod,
        LodShader, MAX_LOD_LEVEL, ScatterArgs, eye_of, mirrors,
    },
    store::Handle,
};

use super::{
    DrawStage, DrawView,
    cull::Culling,
    instanced::{Instanced, instanced_bindings},
    lod::{LOD_EXTRA_RECORDS, LodBuffers, ViewPrepass},
    material::UsedMaterial,
    pipelines::{Job, Kind, Pass, bucket_vertices},
    scatter::{ROW_WORDS, Scattered, Scattering, reach, scattered_rows, scattered_words},
    uniforms::{Slice, UniformSlot},
    view::{BindKey, Draw, Prepared, ScatterWork, View, Work},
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
            None,
            view,
        );
    }

    /// [`DrawStage::prepare_view`] for copies of a shape on points spread
    /// over another, see [`Scattered`]. `drawable` is the one of their type,
    /// see [`Drawable::scatter`], `page` and `handle` are where the elements
    /// of the shape are. The copies are made in this view for this view, as many as can
    /// be seen and the budget allows, and then drawn like instances.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_scattered_view(
        &mut self,
        index: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_size: (u32, u32),
        drawable: &Drawable,
        page: &wgpu::Buffer,
        handle: Handle,
        scattered: Scattered<'_>,
        view: &DrawView,
    ) {
        self.prepare_any(
            index,
            device,
            queue,
            target_size,
            &drawable.drawn(),
            page,
            handle,
            None,
            Some(scattered),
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
        scattered: Option<Scattered<'_>>,
        view: &DrawView,
    ) {
        self.receive_pipelines();
        if self.device.is_none() {
            self.device = Some(device.clone());
        }
        if self.queue.is_none() {
            self.queue = Some(queue.clone());
        }
        self.counts.receive();
        self.counts.fit(device, index + 1);
        let size = (target_size.0.max(1), target_size.1.max(1));
        // A view of the shadow map draws into it, with no depth of its own.
        let casting = self.is_shadow_view(index);
        let shadow_map = casting.then(|| self.lighting(device, queue).shadow_map().clone());
        while self.views.len() <= index {
            let depth = match &shadow_map {
                Some(_) if self.views.len() == index => shadow_map.clone().expect("matched"),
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

        // A surface picks its own detail if it is asked to, with mesh
        // shaders where the device has them.
        let auto = view.auto.filter(|_| drawable.topology == Topology::Surface);
        let kind = loop {
            let method = match self.mesh_shaders {
                true => LodMethod::MeshShader,
                false => LodMethod::VertexPulling,
            };
            let kind = match auto.map(|auto| auto.colors) {
                Some(LodColors::Facing) => Kind::LodBothSides(method),
                Some(LodColors::Shaded | LodColors::Detail | LodColors::Meshlets) => {
                    Kind::Lod(method)
                }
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
            match self.source().draw(device, drawable, kind) {
                Ok(pipeline) => {
                    self.pipelines.insert(key, Some(pipeline));
                    break kind;
                }
                // Where the backend can not take the mesh shaders, every
                // surface is drawn with vertex shaders instead.
                Err(error) if kind.lod() == Some(LodMethod::MeshShader) => {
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
        // The generator of copies on points, made where it is first needed.
        if let Some(scattered) = &scattered {
            let name = scattered.source.ty.name;
            if !self.scatter.contains_key(name) {
                let pipelines = self
                    .source()
                    .scatter(device, scattered.source)
                    .map_err(|error| self.errors.push(error))
                    .ok();
                self.scatter.insert(name, pipelines);
            }
            if self.scatter[name].is_none() {
                return;
            }
        }
        if instanced.is_some() && self.cull.is_none() {
            if self.is_pending(Job::Cull) {
                self.hurry(Job::Cull);
                return;
            }
            self.cull = Some(self.source().cull(device));
        }
        let key = (drawable.ty.name, kind);
        if self.pipelines[&key].is_none() {
            return;
        }
        // A material is drawn with its own pipeline once it is ready, but
        // only in its own colours: the colours of LOD are of the type. A
        // view of the shadow map draws only depth, which it needs a
        // pipeline of its own for.
        let in_colors = auto.is_none_or(|auto| auto.colors == LodColors::Shaded);
        let pass = match (casting, in_colors) {
            (true, _) => Some(Pass::Depth),
            (false, true) => Some(Pass::Color),
            (false, false) => None,
        };
        // Runs are sorted into the groups of their pipelines by the LOD
        // prepass. Anything else is drawn without their materials.
        let grouping = match (pass, kind, &instanced, &scattered) {
            (Some(pass), Kind::Lod(_), None, None) if self.has_runs(index) => {
                Some(self.grouping(index, device, drawable, kind, pass))
            }
            _ => None,
        };
        let material = match (pass, &grouping) {
            (Some(pass), None) => self.material_pipeline(index, device, drawable, kind, pass),
            _ => None,
        };
        let with_material = material.is_some()
            || grouping
                .as_ref()
                .is_some_and(|grouping| grouping.has_material());
        match (with_material, casting) {
            (true, false) => {
                self.environment(device, queue, eye_of(view.view_projection));
            }
            // A mask reads its images for its holes too.
            (true, true) => {
                self.bind_lighting(device, queue);
            }
            (false, _) => {}
        }
        let one_sided = match self.has_runs(index) {
            true => self.runs_one_sided(index),
            false => UsedMaterial::one_sided(self.used(index)),
        };
        let Some(pipeline) = &self.pipelines[&key] else {
            return;
        };
        let slot = &mut self.views[index];

        // Copies on points are rows the view makes, as many as there is
        // room for, a whole number of points.
        let rows;
        let instanced = match &scattered {
            Some(scattered) => {
                let groups = scattered.spheres.len() as u32;
                let capacity = scattered_rows(scattered.budget, groups, scattered.slots);
                let scattering = slot
                    .scattering
                    .get_or_insert_with(|| Scattering::new(device));
                scattering.fit(device, capacity);
                rows = scattering.rows.clone();
                Some(Instanced {
                    rows: (
                        &rows,
                        Handle {
                            page: 0,
                            offset: 0,
                            len: capacity * ROW_WORDS,
                        },
                    ),
                    groups: scattered.groups,
                    spheres: scattered.spheres,
                    single_step: scattered.single_step,
                    elements: scattered.shape_elements,
                    slots: scattered.slots,
                    min_pixels: scattered.min_pixels,
                })
            }
            None => instanced,
        };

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
                reach: reach(instanced.spheres),
                single_step_error: instanced.single_step.map_or(-1.0, |step| step.error),
                longest_line: instanced.single_step.map_or(0.0, |step| step.longest_line),
                _padding: [0; 3],
            };
            let args = self.uniforms.get_mut().expect("never poisoned").set(
                index,
                UniformSlot::Instance,
                &args,
            );
            let culling = slot.culling.get_or_insert_with(|| Culling::new(device));
            culling.fit(device, instances, instanced.spheres.len());
            (
                instanced.rows.0.clone(),
                instanced.groups.0.clone(),
                args,
                culling.visible.clone(),
            )
        });
        let view_projection = view.view_projection.to_cols_array_2d();
        let light = view.light.extend(0.0).to_array();
        let color = view.color.extend(1.0).to_array();

        // How many patches there can be, each with a record of its own.
        let capacity = instanced.map_or(instances, |instanced| instances * instanced.slots);
        let (uniform, mut draw, vertices, count) = match (kind.lod(), auto) {
            (Some(method), Some(auto)) => {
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
                    // A material seen from both sides turns nothing away.
                    eye: match one_sided {
                        true => eye_of(view.view_projection),
                        false => [0.0; 4],
                    },
                    viewport: [auto.viewport.0.max(1.0), auto.viewport.1.max(1.0)],
                    // 0 would ask for more steps than any number.
                    error: auto.error.max(1e-3),
                    offset: handle.offset,
                    max_level,
                    debug: auto.colors as u32,
                    patches: instances,
                    capacity,
                    extra,
                    max_split,
                    runs: grouping.as_ref().map_or(0, |grouping| grouping.runs()),
                    groups: grouping.as_ref().map_or(1, |grouping| grouping.groups()),
                    mirrored: mirrors(view.view_projection) as u32,
                    _padding: [0; 3],
                };
                let args = self.uniforms.get_mut().expect("never poisoned").set(
                    index,
                    UniformSlot::Args,
                    &args,
                );
                let buffers = slot.lod.get_or_insert_with(|| LodBuffers::new(device));
                let table = grouping
                    .as_ref()
                    .map_or(&[][..], |grouping| &grouping.table[..]);
                buffers.fit(
                    device,
                    capacity + extra,
                    table.len() as u32,
                    grouping.as_ref().map_or(1, |grouping| grouping.groups()),
                );
                // The run table behind the records, written again only when
                // it or where it goes changes.
                if !table.is_empty() {
                    let at = u64::from(capacity + extra) * LOD_RECORD_WORDS;
                    let written = slot.run_table.as_ref().is_some_and(|(records, of, words)| {
                        *records == buffers.records && *of == at && words[..] == *table
                    });
                    if !written {
                        queue.write_buffer(&buffers.records, at * 4, bytemuck::cast_slice(table));
                        slot.run_table = Some((buffers.records.clone(), at, table.to_vec()));
                    }
                }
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
                (args, draw, 0, auto.count)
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
                let args = self.uniforms.get_mut().expect("never poisoned").set(
                    index,
                    UniformSlot::Args,
                    &args,
                );
                let vertices = match drawable.topology {
                    Topology::Surface => rings * sides * 6,
                    Topology::Line => rings * 2,
                };
                (
                    args,
                    Draw::Vertices {
                        vertices,
                        instances,
                    },
                    vertices,
                    false,
                )
            }
        };

        // Instances are culled first, and copies on points made, and then
        // drawn as many as are left.
        let mut cull = None;
        let mut scatter = None;
        if let (Some(instanced), Some(culling)) = (instanced, &mut slot.culling) {
            let viewport = view
                .auto
                .map_or((target_size.0 as f32, target_size.1 as f32), |auto| {
                    auto.viewport
                });
            let viewport = [viewport.0.max(1.0), viewport.1.max(1.0)];
            // The shape of instances seldom changes while they are drawn.
            if !instanced.spheres.is_empty() && culling.uploaded != instanced.spheres {
                queue.write_buffer(&culling.spheres, 0, bytemuck::cast_slice(instanced.spheres));
                culling.uploaded.clear();
                culling.uploaded.extend_from_slice(instanced.spheres);
            }
            match (&scattered, slot.scattering.as_ref()) {
                (Some(scattered), Some(scattering)) => {
                    let elements = scattered.elements.1.len / scattered_words(scattered.source);
                    let args = ScatterArgs {
                        view_projection,
                        viewport,
                        fade: scattered.fade,
                        min_pixels: scattered.min_pixels,
                        offset: scattered.elements.1.offset,
                        elements,
                        capacity: scattering.capacity,
                        groups: (instanced.spheres.len() as u32).max(1),
                        slots: instanced.slots,
                        vertices,
                        reach: reach(instanced.spheres),
                        cells_capacity: scattering.lists.0,
                        tiles_capacity: scattering.lists.1,
                        _padding: [0; 3],
                    };
                    let args = self.uniforms.get_mut().expect("never poisoned").set(
                        index,
                        UniformSlot::Cull,
                        &args,
                    );
                    let pipelines = self.scatter[scattered.source.ty.name]
                        .as_ref()
                        .expect("only made with its pipelines");
                    let key = (
                        [
                            scattered.elements.0.clone(),
                            culling.spheres.clone(),
                            scattering.work.clone(),
                            scattering.rows.clone(),
                            culling.visible.clone(),
                        ],
                        args,
                    );
                    let bind_group = match &slot.scatter_bound {
                        Some((bound, bind_group)) if *bound == key => bind_group.clone(),
                        _ => {
                            fn entry(
                                binding: u32,
                                buffer: &wgpu::Buffer,
                            ) -> wgpu::BindGroupEntry<'_> {
                                wgpu::BindGroupEntry {
                                    binding,
                                    resource: buffer.as_entire_binding(),
                                }
                            }
                            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("Oneiroi Scatter"),
                                layout: &pipelines.layout,
                                entries: &[
                                    entry(0, scattered.elements.0),
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: key.1.resource(),
                                    },
                                    entry(2, &culling.spheres),
                                    entry(3, &scattering.work),
                                    entry(4, &scattering.rows),
                                    entry(5, &culling.visible),
                                    entry(6, &culling.indirect),
                                ],
                            });
                            self.bind_groups += 1;
                            slot.scatter_bound = Some((key, bind_group.clone()));
                            bind_group
                        }
                    };
                    scatter = Some(ScatterWork {
                        source: scattered.source.ty.name,
                        bind_group,
                        elements,
                        work: scattering.work.clone(),
                        dispatch: scattering.dispatch.clone(),
                        visible: culling.visible.clone(),
                    });
                }
                _ => {
                    let Some(pipelines) = &self.cull else {
                        return;
                    };
                    let args = CullArgs {
                        view_projection,
                        viewport,
                        min_pixels: instanced.min_pixels,
                        rows_offset: instanced.rows.1.offset,
                        rows: instances,
                        slots: instanced.slots,
                        vertices,
                        _padding: 0,
                    };
                    let args = self.uniforms.get_mut().expect("never poisoned").set(
                        index,
                        UniformSlot::Cull,
                        &args,
                    );
                    let key = (
                        [
                            instanced.rows.0.clone(),
                            culling.spheres.clone(),
                            culling.visible.clone(),
                        ],
                        args,
                    );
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
                                        resource: key.1.resource(),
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
                }
            }
            if let Draw::Vertices { .. } = draw {
                draw = Draw::Indirect {
                    buffer: culling.indirect.clone(),
                };
            }
        }

        let lod_buffers = pipeline.lod.as_ref().and(slot.lod.clone());
        let bind_key = BindKey {
            pipeline: key,
            page: page.clone(),
            args: uniform.clone(),
            instanced: extra.clone(),
            records: lod_buffers
                .as_ref()
                .map(|buffers| (buffers.records.clone(), buffers.state.clone())),
        };
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: page.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.resource(),
            },
        ];
        if let Some((rows, groups, args, visible)) = &extra {
            entries.extend(instanced_bindings(rows, groups, args, visible));
        }
        if let Some(buffers) = &lod_buffers {
            entries.extend(buffers.entries());
        }
        let bind_group = match &slot.bound {
            Some((bound, bind_group)) if *bound == bind_key => bind_group.clone(),
            _ => {
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(key.0),
                    layout: &pipeline.layout,
                    entries: &entries,
                });
                self.bind_groups += 1;
                slot.bound = Some((bind_key.clone(), bind_group.clone()));
                bind_group
            }
        };
        let material = material.and_then(|material| {
            self.material_draw(index, device, queue, material, &entries, &bind_key)
        });
        let groups = match (&grouping, &lod_buffers) {
            (Some(grouping), Some(buffers)) => Some(self.group_draws(
                index,
                device,
                queue,
                grouping,
                &entries,
                &bind_key,
                &buffers.state,
            )),
            _ => None,
        };
        // Pages constants are read from first, in the array of the lighting.
        if with_material {
            self.bind_lighting(device, queue);
        }

        // Which pieces every patch is cut into, how fine each is drawn and
        // which are seen, sorted into buckets: recorded with the draw.
        let prepass = lod_buffers.map(|buffers| {
            let mut bound = vec![uniform.clone()];
            if let Some((rows, groups, args, visible)) = &extra {
                bound.extend([
                    Slice::whole(rows),
                    Slice::whole(groups),
                    args.clone(),
                    Slice::whole(visible),
                ]);
            }
            bound.extend(buffers.buffers().map(Slice::whole));
            ViewPrepass {
                page: page.clone(),
                buffers: bound,
            }
        });
        let count = prepass.is_some() && count && !casting && self.counts.mark(index);
        self.views[index].prepared = Some(Prepared {
            key,
            bind_group,
            material,
            groups,
            draw,
            work: Work {
                cull,
                scatter,
                prepass,
                count,
                groups: grouping.as_ref().map_or(1, |grouping| grouping.groups()),
            },
        });
    }
}
