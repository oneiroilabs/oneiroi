//! What a node says about where its output is holds: everything it makes is in
//! the box, for every node there is and for whole graphs.

use bytemuck::Pod;
use glam::{Vec2, Vec3};
use oneiroi_core::{
    engine::{Engine, Instance},
    node::{Cardinality, NodeDef, NodeRegistry},
    program::{ProgramBuilder, groups_param, prototype_param, total_param},
    store::ContentKey,
    types::{Bounds, DataType, ReferenceRow, ReferenceTable, ReferenceTotal, TypeInfo},
};
use oneiroi_graph::{Library, examples};
use oneiroi_nodes::{
    curve::{
        CURVE_2D, ControlPoint, NURBS, Outline, POLYLINE, Pose, SWEEP, SweptPatch,
        TO_CONTROL_POINTS, TO_CURVE, TO_POSES, TRANSLATE, TubePatch, nurbs::CurveSegment,
    },
    distribute::{Distributable, Distributed, Scattered, pcg, spread, unit},
    nurbs_surface::{ARC, LOFT, NurbsPatch},
    primitive::{
        Circle, RECTANGLE, Rectangle,
        dim3::{Cone, Cylinder, Disk, Plane, Sphere, Torus},
    },
    reference::{REFERENCE, TRANSFORM, Variation, aligned},
    surface::Surface,
};

fn registry() -> NodeRegistry {
    let mut registry = NodeRegistry::with_places();
    oneiroi_nodes::register(&mut registry);
    registry
}

fn cast<T: Pod>(words: &[u32]) -> &[T] {
    bytemuck::cast_slice(words)
}

fn words<T: Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

/// How many steps a curve or a patch is looked at in, each way.
const STEPS: usize = 24;

/// The points of `points` which are the furthest out in some direction: all it takes
/// to find a box around references to them, however they are turned.
fn outermost(points: &[Vec3]) -> Vec<Vec3> {
    const DIRECTIONS: usize = 200;
    let mut kept: Vec<usize> = (0..DIRECTIONS)
        .filter_map(|index| {
            // Even over a sphere, along a spiral.
            let y = 1.0 - (2 * index + 1) as f32 / DIRECTIONS as f32;
            let around = Vec2::from_angle(index as f32 * 2.399_963) * (1.0 - y * y).sqrt();
            let direction = Vec3::new(around.x, y, around.y);
            let far = |index: &usize| points[*index].dot(direction);
            (0..points.len()).max_by(|a, b| far(a).total_cmp(&far(b)))
        })
        .collect();
    kept.sort_unstable();
    kept.dedup();
    kept.into_iter().map(|index| points[index]).collect()
}

fn on_curve(curve: &[CurveSegment]) -> Vec<Vec3> {
    let at = |step: usize| step as f32 / STEPS as f32;
    (curve.iter())
        .flat_map(|segment| (0..=STEPS).map(move |step| segment.evaluate(at(step)).0))
        .collect()
}

/// Calls `$then` with the type called `$name`, if it is one of `$ty`.
macro_rules! with_type {
    ($name:expr, [$($ty:ty),*], $T:ident => $then:expr) => {
        $(if $name == <$ty as DataType>::NAME {
            type $T = $ty;
            return Some($then);
        })*
    };
}

/// Points of each element of a value which is no references, close enough together
/// that nothing of it is far from one. `None` for what is nowhere.
fn points_of(ty: &TypeInfo, words: &[u32]) -> Option<Vec<Vec<Vec3>>> {
    fn each<T: Pod>(words: &[u32], points: impl Fn(&T) -> Vec<Vec3>) -> Vec<Vec<Vec3>> {
        cast::<T>(words).iter().map(points).collect()
    }
    fn on<S: Surface>(patch: &S) -> Vec<Vec3> {
        let at = |step: usize| step as f32 / STEPS as f32;
        (0..=STEPS)
            .flat_map(|u| {
                let row = patch.row(at(u));
                (0..=STEPS).map(move |v| patch.at(&row, at(u), at(v)).0)
            })
            .collect()
    }
    let name = ty.name;
    with_type!(name, [Vec3], T => each::<T>(words, |point| vec![*point]));
    with_type!(name, [ControlPoint], T => each::<T>(words, |point| vec![point.position]));
    with_type!(name, [Pose], T => each::<T>(words, |pose| vec![pose.position]));
    with_type!(name, [CurveSegment], T => each::<T>(words, |segment| on_curve(&[*segment])));
    with_type!(name, [Circle, Rectangle], T => each::<T>(words, |shape| on_curve(&shape.curve())));
    with_type!(name, [Sphere, Torus, Cylinder, Cone, Disk, Plane, NurbsPatch, TubePatch, SweptPatch], T => each::<T>(words, on));
    // Points which are not made yet are anywhere on what they are spread over.
    with_type!(name, [
        Distributed<Sphere>, Distributed<Torus>, Distributed<Cylinder>, Distributed<Cone>,
        Distributed<Disk>, Distributed<Plane>, Distributed<NurbsPatch>, Distributed<TubePatch>,
        Distributed<SweptPatch>
    ], T => each::<T>(words, |points| on(&points.source)));
    None
}

/// Points on the references scattered over a shape, as a view makes them.
fn scattered(ty: &TypeInfo, words: &[u32], shape: &[Vec3]) -> Option<Vec<Vec3>> {
    fn made<D: Distributable>(words: &[u32], shape: &[Vec3]) -> Vec<Vec3> {
        let mut all = Vec::new();
        for scattered in cast::<Scattered<D>>(words) {
            let mut points = Vec::new();
            spread(&scattered.points, &mut points);
            let variation = Variation {
                scale: scattered.random_scale,
                turn: scattered.random_turn,
                seed: scattered.seed,
            };
            for point in points {
                let place = aligned(&point.pose, scattered.scale, scattered.align());
                let place = variation.of(place, scattered.align(), point.id.hash(scattered.seed));
                all.extend(shape.iter().map(|at| place.point(*at)));
            }
        }
        all
    }
    let on = ty.name.strip_prefix("scattered<")?.strip_suffix('>')?;
    let on = on.rsplit(" on ").next()?;
    with_type!(on, [Sphere, Torus, Cylinder, Cone, Disk, Plane, NurbsPatch, TubePatch, SweptPatch], D => made::<D>(words, shape));
    None
}

/// The smallest box around a value, `None` for what is nowhere.
fn measured(ty: &TypeInfo, value: &[u32], companions: Option<[&[u32]; 3]>) -> Option<Bounds> {
    let Some(prototype) = ty.prototype else {
        return Some(Bounds::around(points_of(ty, value)?.into_iter().flatten()));
    };
    let [shape, offsets, total] = companions.expect("references come with their shape");
    let shape = points_of(prototype, shape)?;
    if ty.name.starts_with("scattered") {
        return Some(Bounds::around(scattered(
            ty,
            value,
            &outermost(&shape.concat()),
        )?));
    }
    let table = ReferenceTable::new(cast::<ReferenceRow>(value), ReferenceTotal::of_words(total));
    let groups: Vec<Vec<Vec3>> = match offsets {
        [] => vec![outermost(&shape.concat())],
        _ => (offsets.windows(2))
            .map(|group| outermost(&shape[group[0] as usize..group[1] as usize].concat()))
            .collect(),
    };
    // Of very many references some will do, with a step which meets every group.
    let step = (table.len() / 20_000).max(1) | 1;
    let references = table.iter().step_by(step).flat_map(|row| {
        let place = row.transform;
        groups[row.group as usize]
            .iter()
            .map(move |point| place.point(*point))
    });
    Some(Bounds::around(references))
}

/// Panics unless `inner` is in `outer`, but for `close` of its size.
fn assert_in(outer: Bounds, inner: Bounds, close: f32, what: &str) {
    if inner.is_empty() {
        return;
    }
    let close = close * (1.0 + inner.farthest().max_element());
    assert!(
        outer.grown(close).contains(&inner),
        "{what}: {inner:?} sticks out of {outer:?}"
    );
}

/// The diagonal of `outer` over the one of `inner`, where both have a size.
fn looseness(outer: Bounds, inner: Bounds) -> f32 {
    let [outer, inner] =
        [outer, inner].map(|bounds| bounds.sphere().map_or(0.0, |(_, radius)| radius));
    if inner > 1e-3 { outer / inner } else { 1.0 }
}

/// Inputs for the nodes which only run on the CPU, and so have no examples to
/// compare with.
fn by_hand(id: &str) -> Vec<Vec<Vec<u32>>> {
    let numbers = |values: &[f32]| values.iter().map(|value| words(&[*value])).collect();
    let points = [
        Vec2::new(0.0, 1.0),
        Vec2::new(0.4, -2.0),
        Vec2::new(0.5, 3.0),
        Vec2::new(1.0, 0.5),
    ];
    match id {
        "curve.arc" => [
            [2.0, -90.0, 90.0],
            [1.0, 10.0, 80.0],
            [1.5, 200.0, 100.0],
            [1.0, 5.0, 900.0],
            [3.0, -400.0, -350.0],
        ]
        .iter()
        .map(|values| numbers(values))
        .collect(),
        "curve.rectangle" => vec![numbers(&[2.0, 1.0, 0.0]), numbers(&[2.0, 3.0, 0.4])],
        "curve.curve_2d" => (0..3).map(|how| vec![words(&points), vec![how]]).collect(),
        "curve.to_curve<circle>" => vec![vec![words(&[Circle::new(2.0), Circle::new(0.5)])]],
        "curve.to_curve<rectangle>" => vec![vec![words(&[Rectangle::new(2.0, 1.0, 0.2)])]],
        "surface.mesh<sphere>" => vec![vec![
            words(&[Sphere::new(Vec3::new(1.0, 2.0, 3.0))]),
            words(&[0.01f32]),
            vec![],
        ]],
        _ => Vec::new(),
    }
}

/// The node alone, with a parameter for every input.
fn alone(engine: &mut Engine, node: &'static NodeDef) -> Instance {
    let mut b = ProgramBuilder::new(node.id);
    let inputs: Vec<_> = (node.inputs.iter())
        .map(|port| {
            let default = port.default.words();
            match port.cardinality {
                Cardinality::One => b.param_one(port.name, port.ty, default),
                Cardinality::Many => b.param_words(port.name, port.ty, default),
                Cardinality::Grouped => b.param_grouped(port.name, port.ty, default),
            }
        })
        .collect();
    let output = b.node(node, &inputs).unwrap()[0];
    b.output("output", output);
    let id = engine.add_program(b.finish());
    engine.instantiate(id)
}

/// Runs `node` with the inputs of `example`, whose boxes are the smallest ones, and
/// compares its box with the smallest one around what it made.
fn check(engine: &mut Engine, node: &'static NodeDef, example: &[Vec<u32>], at: &str) {
    let mut instance = alone(engine, node);
    let grouped = node
        .hidden_inputs()
        .map(|index| groups_param(node.inputs[index].name));
    let shapes = node.prototype_inputs().flat_map(|index| {
        let name = node.inputs[index].name;
        let shape = prototype_param(name);
        [shape.clone(), groups_param(&shape), total_param(name)]
    });
    let names = (node.inputs.iter())
        .map(|port| port.name.to_string())
        .chain(grouped)
        .chain(shapes);
    for (name, words) in names.zip(example) {
        engine.set_param_words(&mut instance, &name, words).unwrap();
    }
    let mut measures = false;
    let first_shape = node.inputs.len() + node.hidden_inputs().count();
    for (index, port) in node.inputs.iter().enumerate() {
        let shape = node.prototype_inputs().position(|input| input == index);
        let shape = shape.map(|at| [0, 1, 2].map(|of| &example[first_shape + 3 * at + of][..]));
        // Numbers have no box, whoever wants one has to find it.
        if port.ty.name != Vec3::NAME
            && let Some(bounds) = measured(&port.ty, &example[index], shape)
        {
            measures = true;
            let key = ContentKey::of_data(&port.ty, &example[index]);
            engine.parts_mut().0.set_bounds(key, bounds);
        }
    }
    engine.evaluate([&mut instance]);

    let bounds = engine.bounds(engine.output_key(&instance, "output").unwrap());
    let bounds = bounds.unwrap_or_else(|| panic!("{at} has no box"));
    let made = output_box(engine, &instance, 0).expect("what has a box is somewhere");
    // What is given is measured in steps, so its box is a little too small.
    assert_in(bounds, made, if measures { 1e-2 } else { 1e-4 }, at);
    assert!(
        bounds.is_empty() || !made.is_empty() || node.id.contains("scattered"),
        "{at}: a box around nothing"
    );
}

/// The smallest box around output `index`.
fn output_box(engine: &Engine, instance: &Instance, index: usize) -> Option<Bounds> {
    let program = engine.programs().get(instance.program());
    let ty = program.slot(program.outputs[index].slot).ty;
    let value = |key: ContentKey| engine.store().read::<u32>(key).unwrap();
    let prototype = engine
        .prototype_keys_at(instance, index)
        .map(|(shape, groups)| {
            let total = engine.total_key_at(instance, index).unwrap();
            [value(shape), value(groups), value(total)]
        });
    measured(
        &ty,
        value(engine.output_key_at(instance, index).unwrap()),
        prototype,
    )
}

#[test]
fn everything_a_node_makes_is_in_its_box() {
    let registry = registry();
    let mut nodes: Vec<_> = registry
        .iter()
        .filter(|node| node.bounds.is_some())
        .collect();
    nodes.sort_unstable_by_key(|node| node.id);
    let (mut checked, mut unchecked) = (0, Vec::new());
    for node in nodes {
        // Scattering is the same whatever is put onto what, so a few of the pairs do.
        let pair = node.id.contains(" on ");
        if pair
            && ![
                "sphere on nurbs",
                "cylinder on swept",
                "curve_segment on torus",
            ]
            .iter()
            .any(|some| node.id.contains(some))
        {
            continue;
        }
        let kernels = node.gpu.first().map_or(&[][..], |kernel| kernel.examples);
        let mut examples: Vec<_> = kernels.iter().map(|example| example()).collect();
        examples.extend(by_hand(node.id));
        if examples.is_empty() {
            unchecked.push(node.id);
        }
        let mut engine = Engine::default();
        for (index, example) in examples.iter().enumerate() {
            let at = format!("`{}`, example {index}", node.id);
            check(&mut engine, node, example, &at);
            checked += 1;
        }
    }
    assert!(checked > 100, "{checked}");
    // The mesh of a sphere is checked, and all others have the same rule.
    let same = |id: &&str| id.starts_with("surface.mesh<");
    assert!(unchecked.iter().all(same), "{unchecked:?} have no example");
}

/// Numbers in `0..1`, the same every time.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = pcg(self.0);
        unit(self.0)
    }

    fn within(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * self.next()
    }

    fn point(&mut self, size: f32) -> Vec3 {
        Vec3::new(self.next() - 0.5, self.next() - 0.5, self.next() - 0.5) * size
    }
}

/// Boxes of boxes, where nothing is measured: through corners as sharp as they come,
/// scales which overshoot, turns and random sizes.
#[test]
fn boxes_hold_along_a_graph_of_any_numbers() {
    let registry = registry();
    let mut random = Random(1);
    for round in 0..100 {
        let mut b = ProgramBuilder::new("any");
        let count = 2 + (random.next() * 5.0) as usize;
        let points: Vec<Vec3> = (0..count).map(|_| random.point(6.0)).collect();
        let points = b.constant(&points);
        let closed = b.constant(&[(round % 3 == 0) as u32]);
        let spine = match round % 2 {
            0 => b.node(&POLYLINE, &[points, closed]).unwrap()[0],
            _ => {
                let points = b.generic(&registry, &TO_CONTROL_POINTS, &[points]).unwrap()[0];
                let knots = b.constant::<f32>(&[]);
                b.node(&NURBS, &[points, knots]).unwrap()[0]
            }
        };
        let radius = random.within(0.05, 0.6);
        let angles = [random.within(-400.0, 400.0), random.within(-400.0, 400.0)];
        let radius = b.constant(&[radius]);
        let profile = match round % 4 {
            // All of what it is thought to reach is there: its corners.
            0 => {
                let sharp = b.constant(&[0.0f32]);
                let square = b.node(&RECTANGLE, &[radius, radius, sharp]).unwrap()[0];
                b.generic(&registry, &TO_CURVE, &[square]).unwrap()[0]
            }
            _ => {
                let [from, to] = angles.map(|angle| b.constant(&[angle]));
                b.node(&ARC, &[radius, from, to]).unwrap()[0]
            }
        };
        let ends = b.constant(&[0u32]);
        let mut x = 0.0;
        let heights: Vec<Vec2> = (0..1 + (random.next() * 5.0) as usize)
            .map(|_| {
                x += random.within(0.05, 0.5);
                Vec2::new(x, random.within(-1.0, 3.0))
            })
            .collect();
        let (heights, how) = (b.constant(&heights), b.constant(&[round % 3]));
        let scale = b.node(&CURVE_2D, &[heights, how]).unwrap()[0];
        let swept = b
            .generic(&registry, &SWEEP, &[spine, profile, ends, scale])
            .unwrap()[0];
        // Smoothly through the spine, moved somewhere else each time.
        let moves: Vec<_> = (0..4).map(|_| b.constant(&[random.point(5.0)])).collect();
        let curves: Vec<_> = (moves.iter())
            .map(|offset| b.node(&TRANSLATE, &[spine, *offset]).unwrap()[0])
            .collect();
        let (curves, smooth) = (b.join(&curves).unwrap(), b.constant(&[1u32]));
        let lofted = b.node(&LOFT, &[curves, smooth]).unwrap()[0];
        // Put onto points twice, so that the second box is of references.
        let places: Vec<Vec3> = (0..5).map(|_| random.point(9.0)).collect();
        let places = b.constant(&places);
        let places = b.generic(&registry, &TO_POSES, &[places]).unwrap()[0];
        let turned = [random.point(720.0), random.point(4.0)].map(|vector| b.constant(&[vector]));
        let sizes = [
            random.within(-2.0, 2.0),
            random.next(),
            random.within(0.0, 90.0),
        ];
        let [size, random_scale, random_turn] = sizes.map(|size| b.constant(&[size]));
        let (align, seed) = (b.constant(&[round / 3 % 3]), b.constant(&[round]));
        let still = b.constant(&[0.0f32]);
        let turn = if round % 5 == 0 { still } else { random_turn };
        let references = b
            .generic(
                &registry,
                &REFERENCE,
                &[places, swept, size, align, random_scale, turn, seed],
            )
            .unwrap()[0];
        let moved = b
            .generic(
                &registry,
                &TRANSFORM,
                &[references, turned[1], turned[0], size],
            )
            .unwrap()[0];
        let joined = b.join(&[references, moved]).unwrap_or(moved);
        for (name, slot) in [
            ("swept", swept),
            ("lofted", lofted),
            ("references", references),
            ("moved", joined),
        ] {
            b.output(name, slot);
        }
        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        for index in 0..4 {
            let made = output_box(&engine, &instance, index).unwrap();
            let bounds = engine.bounds(engine.output_key_at(&instance, index).unwrap());
            assert_in(
                bounds.unwrap(),
                made,
                1e-3,
                &format!("round {round}, output {index}"),
            );
        }
    }
}

#[test]
fn values_of_the_example_graphs_are_in_their_boxes() {
    let registry = registry();
    let mut fence = Library::new();
    fence.insert(examples::fence());
    for (name, library) in [
        ("fence", fence),
        ("palace", examples::palace()),
        ("meadow", examples::meadow()),
        ("city", examples::city()),
    ] {
        let mut engine = Engine::default();
        let programs = library
            .lower_into(&registry, engine.programs_mut())
            .unwrap();
        let mut instance = engine.instantiate(programs[name]);
        engine.evaluate([&mut instance]);
        let outputs = engine.programs().get(instance.program()).outputs.len();
        for index in 0..outputs {
            let program = engine.programs().get(instance.program());
            // Not the numbers of materials.
            if registry
                .drawable(&program.slot(program.outputs[index].slot).ty)
                .is_none()
            {
                continue;
            }
            let made = output_box(&engine, &instance, index).expect("what is drawn is somewhere");
            let bounds = engine.bounds(engine.output_key_at(&instance, index).unwrap());
            let output = &engine.programs().get(instance.program()).outputs[index].name;
            let bounds = bounds.unwrap_or_else(|| panic!("`{output}` of the {name} has no box"));
            assert_in(bounds, made, 1e-4, &format!("`{output}` of the {name}"));
            // Or it would say little about where something is.
            let loose = looseness(bounds, made);
            assert!(
                loose < 2.0,
                "`{output}` of the {name}: {loose} times too large"
            );
        }
    }
}
