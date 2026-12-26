//! Distribute Points, and Reference on Points given what it makes: points
//! which are never stored, only made where they are drawn.

use std::{
    collections::HashMap,
    marker::PhantomData,
    sync::{LazyLock, Mutex},
};

use bytemuck::{Pod, Zeroable};
use oneiroi_core::{
    compute::distribute_surface,
    cost::{self, ElementCost, Work},
    node::{
        DeviceCaps, Drawable, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, NodeRegistry,
        Outputs, PortDecl, ScatterTypes,
    },
    types::{DataType, Field, FieldType, Layout, ReferenceTotal, TypeInfo},
};

use super::{Distributable, Distributed, Domain, Settings, Spacing, Strategy, plan};
use crate::{
    bounds,
    curve::{SweptPatch, TubePatch, nurbs::CurveSegment},
    generic::variant,
    nurbs_surface::NurbsPatch,
    parallel,
    primitive::{
        Circle,
        dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    },
    reference::{Align, POINTS, Placing, REFERENCE, Shape, Variation, reference_bounds},
    surface::Surface,
};

describe_trait! {
    /// A shape points can be spread over: curves, and the surfaces of
    /// solids.
    pub const DISTRIBUTABLE = "distributable" { kinds: [Surface] }
}

generic_node! {
    /// Points spread over a shape, which only say how: they are made where
    /// they are drawn, as many as can be seen from there, and never stored.
    /// Give them to Reference on Points to put something on each.
    ///
    /// Every point that can exist has a place of its own, which does not
    /// depend on how many are asked for: more density only adds points, the
    /// ones there were stay where they are. Points of one part of the shape
    /// stay put when other parts change.
    pub static DISTRIBUTE = "distribute.points" {
        label: "Distribute Points",
        category: "Points",
        inputs {
            /// What the points are spread over.
            port GenericPort::implementing("shape", DISTRIBUTABLE).grouped().required();
            /// How many points there are per unit of area, or of length on a
            /// curve.
            port GenericPort::exact::<f32>("density").with_default(&[DEFAULT_DENSITY]).one() => Factor;
            /// Another seed spreads other points.
            port GenericPort::exact::<u32>("seed").with_default(&[0u32]).one() => Seed;
            /// Where a point is in its cell: anywhere (`random`), on a lattice
            /// which gets finer as density grows (`grid`), or on the lattice
            /// moved off it by up to `jitter` (`grid_random`).
            port GenericPort::exact::<u32>("strategy").choices(Strategy::CHOICES);
            /// How the lattice is laid over every part: about as fine one way as
            /// the other in the world (`even`), or one cell of the parameters
            /// of the part, the way a texture follows it (`follow_surface`).
            port GenericPort::exact::<u32>("spacing").choices(Spacing::CHOICES);
            /// How far `grid_random` moves points off the lattice, from 0 to 1
            /// of half a step.
            port GenericPort::exact::<f32>("jitter").with_default(&[1.0f32]).one() => Fraction;
            /// Which part of the shape: what bounds it (`outline`). Inside
            /// solids and along edges are to come.
            port GenericPort::exact::<u32>("domain").choices(Domain::CHOICES);
        }
        outputs {
            /// The points, as a recipe for every part of the shape, which
            /// says which group of the shape the part is in.
            port GenericPort::implementing("points", POINTS);
        }
    }
}

const DEFAULT_DENSITY: f32 = 10.0;

/// What [`Settings`] the inputs of [`DISTRIBUTE`] say.
fn settings(inputs: &Inputs<'_>) -> Settings {
    let first =
        |index: usize, default: f32| inputs.get::<f32>(index).first().copied().unwrap_or(default);
    Settings {
        density: first(1, DEFAULT_DENSITY),
        seed: inputs.get::<u32>(2).first().copied().unwrap_or(0),
        strategy: Strategy::from_choice(inputs.choice(3)),
        spacing: Spacing::from_choice(inputs.choice(4)),
        jitter: first(5, 1.0),
        domain: Domain::from_choice(inputs.choice(6)),
    }
}

/// The recipe of every element, the elements on the threads of the call:
/// measuring one costs a few hundred evaluations of it.
fn distribute_points<D: Distributable>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let shape = inputs.get::<D>(0);
    let settings = settings(inputs);
    let groups = inputs.groups(0);
    let out = outputs.alloc_unset::<Distributed<D>>(0, shape.len());
    let tasks = inputs.tasks();
    let runs = parallel::even(
        shape.len(),
        parallel::chunks(
            tasks,
            shape.len(),
            shape.len().saturating_mul(MEASURE_WORK),
            ElementCost::Evaluate,
        ),
    );
    let parts = parallel::cut(out, runs.iter().map(ExactSizeIterator::len));
    parallel::run(
        tasks,
        parts.into_iter().zip(runs).collect(),
        |(out, run)| {
            // The group of the first element of the run, then the next ones as
            // the run reaches them.
            let mut group = groups.partition_point(|range| range.end <= run.start);
            for (out, index) in out.iter_mut().zip(run) {
                while groups.get(group).is_some_and(|range| range.end <= index) {
                    group += 1;
                }
                let element = index - groups.get(group).map_or(index, |range| range.start);
                *out = Distributed {
                    source: shape[index],
                    recipe: plan(&shape[index], group as u32, element as u32, &settings),
                };
            }
        },
    );
}

/// About how many evaluations of an element measuring it takes.
const MEASURE_WORK: usize = 150;

/// One thread of the device measures an element, one evaluation after the
/// other.
fn distribute_work(inputs: &Inputs<'_>, elements: usize) -> Work {
    Work {
        steps: MEASURE_WORK as u64,
        ..cost::evaluate(inputs, elements.saturating_mul(MEASURE_WORK))
    }
}

/// The kernel of [`DISTRIBUTE`] for a surface: its own WGSL, so it is
/// made once, when the variant is.
fn distribute_kernel<S: Surface + Distributable + Shape>() -> &'static [GpuKernel] {
    let wgsl = format!(
        "{functions}
fn element(index: u32) -> {element} {{
    return in_shape(index);
}}

fn distribute_points(index: u32) -> {distributed} {{
    let group = in_shape_group_of(index);
    var density = {DEFAULT_DENSITY:?};
    if (in_density_len() > 0u) {{
        density = in_density(0u);
    }}
    var seed = 0u;
    if (in_seed_len() > 0u) {{
        seed = in_seed(0u);
    }}
    var strategy = Strategy_Random;
    if (in_strategy_len() > 0u) {{
        strategy = min(in_strategy(0u), Strategy_GridRandom);
    }}
    var spacing = Spacing_Even;
    if (in_spacing_len() > 0u) {{
        spacing = min(in_spacing(0u), Spacing_FollowSurface);
    }}
    var jitter = 1.0;
    if (in_jitter_len() > 0u) {{
        jitter = in_jitter(0u);
    }}
    var domain = Domain_Outline;
    if (in_domain_len() > 0u) {{
        domain = min(in_domain(0u), Domain_Edges);
    }}
    var recipe = DistributeRecipe(group, index - in_shape_start(group), seed, strategy, domain, jitter, density, 0.0, 0.0, 1u, 1u, 1u, 0u, 0.0);
    // A surface has only its outline so far.
    if (domain == Domain_Outline) {{
        let measure = distribute_measure(index, density, strategy, spacing);
        recipe.size = measure.size;
        recipe.stretch = measure.stretch;
        recipe.base_x = measure.base.x;
        recipe.base_y = measure.base.y;
        recipe.base_z = measure.base.z;
        recipe.deepest = measure.deepest;
        recipe.fraction = measure.fraction;
    }}
    return {distributed}(in_shape(index), recipe);
}}
",
        functions = distribute_surface(<S as Surface>::WGSL, <S as DataType>::WGSL),
        element = <S as DataType>::WGSL,
        distributed = <Distributed<S> as DataType>::WGSL,
    );
    let kernel = GpuKernel {
        wgsl: wgsl.leak(),
        outputs: &[GpuOutput {
            entry: "distribute_points",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: Examples::<S>::DISTRIBUTE,
        work: distribute_work,
        stages: &[],
    };
    Box::leak(Box::new([kernel]))
}

fn words<T: Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

struct Examples<S>(PhantomData<S>);

impl<S: Distributable + Shape> Examples<S> {
    /// The inputs of [`DISTRIBUTE`] for the first example of `S`.
    fn distribute(
        density: f32,
        strategy: Strategy,
        spacing: Spacing,
        domain: Domain,
    ) -> Vec<Vec<u32>> {
        let (shape, offsets) = S::examples().remove(0);
        vec![
            words(&shape),
            words(&[density]),
            vec![7],
            vec![strategy as u32],
            vec![spacing as u32],
            words(&[0.5f32]),
            vec![domain as u32],
            offsets,
        ]
    }

    const DISTRIBUTE: &'static [fn() -> Vec<Vec<u32>>] = &[
        || Self::distribute(40.0, Strategy::Random, Spacing::Even, Domain::Outline),
        || Self::distribute(3.0, Strategy::Grid, Spacing::FollowSurface, Domain::Outline),
        || Self::distribute(500.0, Strategy::GridRandom, Spacing::Even, Domain::Outline),
        || Self::distribute(40.0, Strategy::Random, Spacing::Even, Domain::Inside),
    ];
}

/// References on points which are only made where they are drawn: the
/// points of an element of the shape they are spread over, and how each
/// gets its reference. A value of it refers to the shape which is put on the
/// points the way references do, see [`scattered_type`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Scattered<D> {
    pub points: Distributed<D>,
    pub scale: f32,
    /// An [`Align`], as a word.
    pub align: u32,
    /// How the references differ, see [`Variation`].
    pub random_scale: f32,
    pub random_turn: f32,
    pub seed: u32,
}

// SAFETY: as for `Distributed`, every part is made of whole words.
unsafe impl<D: DataType> Zeroable for Scattered<D> {}
unsafe impl<D: DataType> Pod for Scattered<D> {}

impl<D: Distributable> DataType for Scattered<D> {
    /// Only how the elements are laid out: a value of it is of a type of
    /// [`scattered_type`], which names the shape as well.
    const NAME: &'static str = D::DISTRIBUTION.2;
    const WGSL: &'static str = D::DISTRIBUTION.2;
    const SCALAR: oneiroi_core::types::Scalar = D::SCALAR;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("points", <Distributed<D> as DataType>::INFO),
        Field::new("scale", FieldType::F32),
        Field::new("align", FieldType::U32),
        Field::new("random_scale", FieldType::F32),
        Field::new("random_turn", FieldType::F32),
        Field::new("seed", FieldType::U32),
    ]);
}

impl<D: Distributable> Scattered<D> {
    pub fn align(&self) -> Align {
        Align::from_choice(self.align as usize)
    }
}

/// The type of [`Scattered`] of `D` with `S` put on the points:
/// `scattered<S on D>`, laid out as `Scattered<D>`, whose prototype is
/// `S`. There is one for every pair, made the first time it is asked
/// for.
pub fn scattered_type<D: Distributable, S: Shape>() -> TypeInfo {
    static TYPES: LazyLock<Mutex<HashMap<(&'static str, &'static str), TypeInfo>>> =
        LazyLock::new(Mutex::default);
    *TYPES
        .lock()
        .unwrap()
        .entry((D::NAME, S::NAME))
        .or_insert_with(|| TypeInfo {
            name: format!("scattered<{} on {}>", S::NAME, D::NAME).leak(),
            prototype: Some(Prototype::<S>::INFO),
            ..<Scattered<D> as DataType>::INFO
        })
}

struct Prototype<S>(PhantomData<S>);

impl<S: DataType> Prototype<S> {
    const INFO: &'static TypeInfo = &S::INFO;
}

/// Reference on Points of points which are spread: nothing is placed yet,
/// how is only written next to every recipe.
fn scatter<D: Distributable>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let points = inputs.get::<Distributed<D>>(0);
    let Placing {
        scale,
        align,
        variation,
    } = Placing::given(inputs);
    let out = outputs.alloc_unset::<Scattered<D>>(0, points.len());
    for (out, points) in out.iter_mut().zip(points) {
        *out = Scattered {
            points: *points,
            scale,
            align: align as u32,
            random_scale: variation.scale,
            random_turn: variation.turn,
            seed: variation.seed,
        };
    }
    outputs.set_groups(0, &[0, points.len() as u32]);
    // Only a view knows how many references there are.
    outputs.set_total(0, ReferenceTotal::default());
}

fn scatter_kernel<D: Distributable + Shape, S: Shape>() -> &'static [GpuKernel] {
    let scattered = <Scattered<D> as DataType>::WGSL;
    let wgsl = format!(
        "fn scatter_points(index: u32) -> {scattered} {{
    var scale = 1.0;
    if (in_scale_len() > 0u) {{
        scale = in_scale(0u);
    }}
    var align = 0u;
    if (in_align_len() > 0u) {{
        align = min(in_align(0u), 2u);
    }}
    var random_scale = 0.0;
    if (in_random_scale_len() > 0u) {{
        random_scale = in_random_scale(0u);
    }}
    var random_turn = 0.0;
    if (in_random_turn_len() > 0u) {{
        random_turn = in_random_turn(0u);
    }}
    var seed = 0u;
    if (in_seed_len() > 0u) {{
        seed = in_seed(0u);
    }}
    return {scattered}(in_points(index), scale, align, random_scale, random_turn, seed);
}}
"
    );
    let kernel = GpuKernel {
        wgsl: wgsl.leak(),
        outputs: &[
            GpuOutput {
                entry: "scatter_points",
                len: |inputs| inputs.len(0),
                words: None,
            },
            GpuOutput {
                entry: "",
                len: |_| 2,
                words: Some(|inputs| vec![0, inputs.len(0) as u32]),
            },
            GpuOutput {
                entry: "",
                len: |_| 1,
                words: Some(|_| ReferenceTotal::default().words()),
            },
        ],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: Pair::<D, S>::SCATTER,
        work: cost::write,
        stages: &[],
    };
    Box::leak(Box::new([kernel]))
}

struct Pair<D, S>(PhantomData<(D, S)>);

impl<D: Distributable + Shape, S: Shape> Pair<D, S> {
    fn scatter(scale: Option<f32>, align: Align, variation: Option<Variation>) -> Vec<Vec<u32>> {
        let (source, offsets) = D::examples().remove(0);
        let groups = crate::reference::group_ranges(source.len(), &offsets);
        let settings = Settings {
            domain: Domain::Outline,
            strategy: Strategy::Random,
            spacing: Spacing::Even,
            density: 25.0,
            seed: 3,
            jitter: 1.0,
        };
        let points: Vec<_> = super::plan_all(&source, &groups, &settings)
            .into_iter()
            .zip(&source)
            .map(|(recipe, source)| Distributed {
                source: *source,
                recipe,
            })
            .collect();
        let (shape, shape_offsets) = S::examples().remove(0);
        vec![
            words(&points),
            words(&shape),
            scale.map_or(Vec::new(), |scale| words(&[scale])),
            vec![align as u32],
            variation.map_or(Vec::new(), |varied| words(&[varied.scale])),
            variation.map_or(Vec::new(), |varied| words(&[varied.turn])),
            variation.map_or(Vec::new(), |varied| vec![varied.seed]),
            shape_offsets,
        ]
    }

    const SCATTER: &'static [fn() -> Vec<Vec<u32>>] = &[
        || {
            let varied = Variation {
                scale: 0.5,
                turn: 180.0,
                seed: 9,
            };
            Self::scatter(Some(0.25), Align::Upright, Some(varied))
        },
        || Self::scatter(None, Align::Position, None),
    ];
}

/// The ports of the variant of [`REFERENCE`] for points of `D` and a shape
/// `S`, whose output is of [`scattered_type`].
fn scatter_ports<D: Distributable, S: Shape>() -> (&'static [PortDecl], &'static [PortDecl]) {
    struct Inputs<D, S>(PhantomData<(D, S)>);
    impl<D: Distributable, S: Shape> Inputs<D, S> {
        const PORTS: &'static [PortDecl] =
            &REFERENCE.inputs_of::<7>(&[Distributed::<D>::INFO, S::INFO]);
    }
    let output = PortDecl::of("instances", scattered_type::<D, S>())
        .grouped()
        .references_to(1);
    (Inputs::<D, S>::PORTS, Box::leak(Box::new([output])))
}

/// Makes points spread over `D` with Distribute Points, and every shape
/// put onto them with Reference on Points.
fn register_distributable<D: Surface + Distributable + Shape>(registry: &mut NodeRegistry) {
    struct Ports<D>(PhantomData<D>);
    impl<D: Distributable> Ports<D> {
        const INPUTS: &'static [PortDecl] = &DISTRIBUTE.inputs_of::<7>(&[D::INFO]);
        const OUTPUTS: &'static [PortDecl] = &[PortDecl::new::<Distributed<D>>("points")];
    }
    let node = variant(&DISTRIBUTE, D::NAME, |id| NodeDef {
        id,
        inputs: Ports::<D>::INPUTS,
        outputs: Ports::<D>::OUTPUTS,
        version: 0,
        cpu: distribute_points::<D>,
        bounds: Some(bounds::as_given),
        gpu: distribute_kernel::<D>(),
    });
    registry.register_variant(&DISTRIBUTE, node);

    register_scatter::<D, CurveSegment>(registry);
    register_scatter::<D, TubePatch>(registry);
    register_scatter::<D, SweptPatch>(registry);
    register_scatter::<D, Circle>(registry);
    register_scatter::<D, NurbsPatch>(registry);
    register_scatter::<D, Sphere>(registry);
    register_scatter::<D, Torus>(registry);
    register_scatter::<D, Cylinder>(registry);
    register_scatter::<D, Cone>(registry);
    register_scatter::<D, Disk>(registry);
    register_scatter::<D, Plane>(registry);
}

fn register_scatter<D: Distributable + Shape, S: Shape>(registry: &mut NodeRegistry) {
    let id = format!("{} on {}", S::NAME, D::DISTRIBUTION.0);
    let node = variant(&REFERENCE, &id, |id| {
        let (inputs, outputs) = scatter_ports::<D, S>();
        NodeDef {
            id,
            inputs,
            outputs,
            version: 1,
            cpu: scatter::<D>,
            bounds: Some(reference_bounds),
            gpu: scatter_kernel::<D, S>(),
        }
    });
    registry.register_variant(&REFERENCE, node);
    // Drawn as references to the shape, which every view makes of them.
    if let Some(shape) = registry.drawable(&S::INFO).copied() {
        registry.register_drawable(Drawable {
            ty: scattered_type::<D, S>(),
            scatter: Some(ScatterTypes {
                source: D::INFO,
                references: S::REFERENCES,
            }),
            ..shape
        });
    }
}

/// Makes Distribute Points and what can be put on its points known to
/// `registry`.
pub fn register(registry: &mut NodeRegistry) {
    register_distributable::<Sphere>(registry);
    register_distributable::<Torus>(registry);
    register_distributable::<Cylinder>(registry);
    register_distributable::<Cone>(registry);
    register_distributable::<Disk>(registry);
    register_distributable::<Plane>(registry);
    register_distributable::<NurbsPatch>(registry);
    register_distributable::<TubePatch>(registry);
    register_distributable::<SweptPatch>(registry);
}

/// What people see of points and of shapes put on them.
#[cfg(feature = "meta")]
pub fn describe(meta: &mut crate::meta::MetaRegistry) {
    use crate::{Described, meta::TypeMeta};

    fn on<D: Distributable + Described, S: Shape + Described>(
        meta: &mut crate::meta::MetaRegistry,
    ) {
        meta.add_type(TypeMeta {
            name: scattered_type::<D, S>().name,
            label: format!("{} on points of {}", S::REFERENCES_LABEL, D::META.label).leak(),
            kind: S::META.kind,
            note: "",
            many: true,
            doc: "References to a shape on points spread over another, which are made only \
                  where they are drawn: as many as can be seen from there, the ones \
                  closest first. Nothing of them is stored.",
        });
    }
    fn of<D: Distributable + Described>(meta: &mut crate::meta::MetaRegistry) {
        meta.add_type(TypeMeta {
            name: <Distributed<D> as DataType>::NAME,
            label: format!("Points on {}", D::META.label).leak(),
            kind: crate::curve::Pose::META.kind,
            note: "",
            many: true,
            doc: "Points spread over a shape, kept as how to make them: the shape, \
                  and for every part of it how many points it has and where they go. \
                  They are made only where they are needed.",
        });
        on::<D, CurveSegment>(meta);
        on::<D, TubePatch>(meta);
        on::<D, SweptPatch>(meta);
        on::<D, Circle>(meta);
        on::<D, NurbsPatch>(meta);
        on::<D, Sphere>(meta);
        on::<D, Torus>(meta);
        on::<D, Cylinder>(meta);
        on::<D, Cone>(meta);
        on::<D, Disk>(meta);
        on::<D, Plane>(meta);
    }
    of::<Sphere>(meta);
    of::<Torus>(meta);
    of::<Cylinder>(meta);
    of::<Cone>(meta);
    of::<Disk>(meta);
    of::<Plane>(meta);
    of::<NurbsPatch>(meta);
    of::<TubePatch>(meta);
    of::<SweptPatch>(meta);
}
