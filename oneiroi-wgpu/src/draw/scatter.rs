//! Making the copies of a shape on points spread over another, per view,
//! where they are drawn: see [`shader::scatter`].

use oneiroi_core::{
    node::Drawable,
    shader::{
        self, SCATTER_CELLS_ARGS, SCATTER_CLEARED, SCATTER_HEADER_WORDS, SCATTER_ITEM_WORDS,
        SCATTER_TILES_ARGS, ScatterArgs, ShaderError,
    },
    store::Handle,
    types::{DataType, DistributeRecipe, InstanceRow},
};

use super::{
    DrawStage,
    bound::whole,
    instanced::InstancedShape,
    lod::LOD_SPLIT_CAPACITY,
    prepare::Preparing,
    uniforms::UniformSlot,
    view::{ScatterKey, ScatterWork},
};
use crate::background::PipelineCache;

/// What is drawn of points spread over a shape with a shape put on each:
/// the elements they are spread over, each with its recipe, and the shape
/// on them, like instances. The copies are made for every view anew, as
/// many as can be seen from there, and never more than `budget`.
#[derive(Debug, Clone, Copy)]
pub struct Scattered<'a> {
    /// How the surface the points are spread over is drawn, which says how
    /// to evaluate it.
    pub source: &'a Drawable,
    /// The elements with their recipes, `Scattered` of oneiroi-nodes, in
    /// the buffer of their page.
    pub elements: (&'a wgpu::Buffer, Handle),
    /// The shape on the points.
    pub shape: InstancedShape<'a>,
    /// How many copies a view makes at most, a row for every group of
    /// the shape each. Where more would be seen, points are left out
    /// further away, see `fade`.
    pub budget: u32,
    /// How many pixels apart the points of a level of their tree are
    /// where the level is gone. The GPU raises it where the budget runs
    /// out, and lowers it back once there is room.
    pub fade: f32,
    /// Copies smaller than this many pixels across are left out.
    pub min_pixels: f32,
}

/// How many words a row of an instance has.
const ROW_WORDS: u32 = <InstanceRow as DataType>::INFO.words;

/// How many words an element with its recipe has, of points spread over
/// `source`: the element, the recipe, and the scale and align of copies.
fn scattered_words(source: &Drawable) -> u32 {
    source.ty.words + <DistributeRecipe as DataType>::INFO.words + 2
}

/// How many patches the copies of one view have at most. Each needs a record
/// of the LOD prepass, and those have to fit into a binding of 128 MiB, all
/// a device has by default.
const MOST_PATCHES: u32 = (1 << 20) - LOD_SPLIT_CAPACITY;

/// How many rows a view has room for: a whole number of copies of `groups`
/// rows each within `budget`, and fewer of a shape whose groups have many
/// patches, up to `slots`. The generator fades points until they fit.
fn scattered_rows(budget: u32, groups: u32, slots: u32) -> u32 {
    let groups = groups.max(1);
    budget.min(MOST_PATCHES / slots.max(1)) / groups * groups
}

/// How large the lists of the work are, for `capacity` rows.
pub(super) fn work_lists(capacity: u32) -> (u32, u32) {
    // A cell of a base grid is far fewer than the tiles of its tree.
    (1 << 14, (capacity / 4).max(1 << 12))
}

/// The pipelines of the generator for one type of surface.
#[derive(Clone)]
pub(super) struct ScatterPipelines {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) elements: wgpu::ComputePipeline,
    pub(super) cells_args: wgpu::ComputePipeline,
    pub(super) cells: wgpu::ComputePipeline,
    pub(super) tiles_args: wgpu::ComputePipeline,
    pub(super) points: wgpu::ComputePipeline,
    pub(super) finish: wgpu::ComputePipeline,
}

impl ScatterPipelines {
    pub(super) fn new(
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        source: &Drawable,
    ) -> Result<Self, ShaderError> {
        let wgsl = shader::scatter(source)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(source.ty.name),
            source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
        });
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
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let write = wgpu::BufferBindingType::Storage { read_only: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Scatter"),
            entries: &[
                buffer(0, read),
                buffer(1, wgpu::BufferBindingType::Uniform),
                buffer(2, read),
                buffer(3, write),
                buffer(4, write),
                buffer(5, write),
                buffer(6, write),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Scatter"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&*wgsl, entry))),
            })
        };
        Ok(Self {
            elements: pipeline("cs_elements"),
            cells_args: pipeline("cs_cells_args"),
            cells: pipeline("cs_cells"),
            tiles_args: pipeline("cs_tiles_args"),
            points: pipeline("cs_points"),
            finish: pipeline("cs_finish"),
            layout,
        })
    }
}

/// What a view needs to make copies on points: the rows it makes, its
/// work, and where the arguments of its indirect passes are copied to.
pub(super) struct Scattering {
    pub(super) work: wgpu::Buffer,
    pub(super) dispatch: wgpu::Buffer,
    pub(super) rows: wgpu::Buffer,
    /// How many rows `rows` has room for, and the lists of `work`.
    pub(super) capacity: u32,
    pub(super) lists: (u32, u32),
}

impl Scattering {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            work: Self::work(device, (0, 0)),
            dispatch: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Scatter Dispatch"),
                size: SCATTER_CLEARED.end * 4,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            rows: Self::rows(device, 1),
            capacity: 0,
            lists: (0, 0),
        }
    }

    fn work(device: &wgpu::Device, (cells, tiles): (u32, u32)) -> wgpu::Buffer {
        let words = SCATTER_HEADER_WORDS + (cells + tiles) as u64 * SCATTER_ITEM_WORDS;
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Scatter Work"),
            size: words * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn rows(device: &wgpu::Device, capacity: u32) -> wgpu::Buffer {
        let words = capacity.max(1) as u64 * ROW_WORDS as u64;
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Scattered Rows"),
            size: words * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    /// Makes room for `capacity` rows. The work starts over when its lists
    /// grow, the fade with it.
    pub(super) fn fit(&mut self, device: &wgpu::Device, capacity: u32) {
        if capacity > self.capacity {
            self.rows = Self::rows(device, capacity);
            self.capacity = capacity;
        }
        let lists = work_lists(capacity);
        if lists.0 > self.lists.0 || lists.1 > self.lists.1 {
            self.lists = (lists.0.max(self.lists.0), lists.1.max(self.lists.1));
            self.work = Self::work(device, self.lists);
        }
    }
}

impl DrawStage {
    /// Whether copies on points spread over `source` can be made, by
    /// pipelines compiled the first time they are needed.
    pub(super) fn scatter_ready(&mut self, device: &wgpu::Device, source: &Drawable) -> bool {
        let name = source.ty.name;
        if !self.scatter.contains_key(name) {
            let pipelines = self
                .source()
                .scatter(device, source)
                .map_err(|error| self.errors.push(error))
                .ok();
            self.scatter.insert(name, pipelines);
        }
        self.scatter[name].is_some()
    }

    /// Makes room for the rows a view makes, as many as `scattered` allows,
    /// and says where they go.
    pub(super) fn fit_scattering(
        &mut self,
        preparing: &Preparing<'_>,
        scattered: &Scattered<'_>,
    ) -> (wgpu::Buffer, Handle) {
        let shape = &scattered.shape;
        let capacity = scattered_rows(scattered.budget, shape.spheres.len() as u32, shape.slots);
        let scattering = self.views[preparing.index]
            .scattering
            .get_or_insert_with(|| Scattering::new(preparing.device));
        scattering.fit(preparing.device, capacity);
        let rows = Handle {
            page: 0,
            offset: 0,
            len: capacity * ROW_WORDS,
        };
        (scattering.rows.clone(), rows)
    }

    /// What makes the copies, each drawn with `vertices` if its detail is
    /// fixed.
    pub(super) fn scatter_work(
        &mut self,
        preparing: &Preparing<'_>,
        scattered: &Scattered<'_>,
        vertices: u32,
    ) -> ScatterWork {
        let index = preparing.index;
        let source = scattered.source;
        let elements = scattered.elements.1.len / scattered_words(source);
        let slot = &self.views[index];
        let scattering = slot.scattering.as_ref().expect("made with the rows");
        let args = ScatterArgs {
            view_projection: preparing.view.view_projection.to_cols_array_2d(),
            viewport: preparing.viewport(),
            fade: scattered.fade,
            min_pixels: scattered.min_pixels,
            offset: scattered.elements.1.offset,
            elements,
            capacity: scattering.capacity,
            groups: (scattered.shape.spheres.len() as u32).max(1),
            slots: scattered.shape.slots,
            vertices,
            reach: reach(scattered.shape.spheres),
            cells_capacity: scattering.lists.0,
            tiles_capacity: scattering.lists.1,
            _padding: [0; 3],
        };
        let args = self.set_args(index, UniformSlot::Cull, &args);
        let pipelines = self.scatter[source.ty.name]
            .as_ref()
            .expect("the view waited for them");
        let slot = &mut self.views[index];
        let scattering = slot.scattering.as_ref().expect("made with the rows");
        let culling = slot.culling.as_ref().expect("made with the instances");
        let key = ScatterKey {
            elements: scattered.elements.0.clone(),
            args,
            spheres: culling.spheres.clone(),
            work: scattering.work.clone(),
            rows: scattering.rows.clone(),
            visible: culling.visible.clone(),
        };
        let made = &mut self.bind_groups;
        let bind_group = slot.scatter_bound.get(key, made, |key| {
            preparing
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Scatter"),
                    layout: &pipelines.layout,
                    entries: &[
                        whole(0, &key.elements),
                        key.args.entry(1),
                        whole(2, &key.spheres),
                        whole(3, &key.work),
                        whole(4, &key.rows),
                        whole(5, &key.visible),
                        whole(6, &culling.indirect),
                    ],
                })
        });
        ScatterWork {
            source: source.ty.name,
            bind_group,
            elements,
            work: scattering.work.clone(),
            dispatch: scattering.dispatch.clone(),
            visible: culling.visible.clone(),
        }
    }
}

/// How far the shape reaches from its origin, at scale 1: around every
/// group, the farthest any of it is.
pub(super) fn reach(spheres: &[[f32; 4]]) -> f32 {
    spheres
        .iter()
        .filter(|sphere| sphere[3] >= 0.0)
        .map(|[x, y, z, radius]| (x * x + y * y + z * z).sqrt() + radius)
        .fold(0.0, f32::max)
}

/// The words of the indirect arguments the passes after the first two
/// read, copied out of the work: see [`SCATTER_CELLS_ARGS`].
pub(super) const DISPATCH_WORDS: u64 = SCATTER_TILES_ARGS + 4 - SCATTER_CELLS_ARGS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::lod::LodBuffers;

    /// The records of a view fit into one binding however many patches the
    /// shape on the points has, and a simple shape keeps all of its budget.
    #[test]
    fn copies_of_any_shape_fit_into_a_binding() {
        let limit = wgpu::Limits::default().max_storage_buffer_binding_size;
        let budget = 1 << 18;
        for slots in [1, 2, 3, 19, 64, 1000] {
            for groups in [1, 3, 7] {
                let rows = scattered_rows(budget, groups, slots);
                assert!(rows > 0 && rows <= budget && rows.is_multiple_of(groups));
                let bytes = LodBuffers::record_bytes(rows * slots + LOD_SPLIT_CAPACITY, 0);
                assert!(bytes <= limit, "{slots} patches: {bytes} bytes");
            }
        }
        assert_eq!(scattered_rows(budget, 1, 3), budget);
    }
}
