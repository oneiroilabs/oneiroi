use std::{collections::HashMap, f32::consts::PI};

use glam::Vec3;

use super::*;
use crate::curve::example_curve;

fn settings(strategy: Strategy, density: f32) -> Settings {
    Settings {
        domain: Domain::Outline,
        strategy,
        spacing: Spacing::Even,
        density,
        seed: 7,
        jitter: 0.5,
    }
}

fn one<D: Distributable>(element: D, settings: &Settings) -> Vec<Point> {
    distribute(&[element], &[0..1], settings)
}

fn by_id(points: &[Point]) -> HashMap<PointId, Point> {
    points.iter().map(|point| (point.id, *point)).collect()
}

/// A wrong stretch in one type would only show as a density a little off,
/// so every type is measured against what it is known to be.
#[test]
fn measures_match_what_shapes_are() {
    let close = |found: f32, expected: f32, what: &str| {
        let error = (found - expected).abs() / expected;
        assert!(error < 1e-3, "{what}: {found} instead of {expected}");
    };
    let outline = |dims| (Domain::Outline, dims);
    let size = |m: Measure| m.size;

    let (domain, dims) = outline(2);
    close(
        size(measure(&Sphere::new(Vec3::splat(1.5)), domain, dims)),
        4.0 * PI * 2.25,
        "sphere",
    );
    close(
        size(measure(&Torus::new(2.0, 0.5), domain, dims)),
        4.0 * PI * PI,
        "torus",
    );
    close(
        size(measure(&Plane::new(3.0, 2.0), domain, dims)),
        6.0,
        "plane",
    );
    close(
        size(measure(&Disk::new(1.2), domain, dims)),
        PI * 1.44,
        "disk",
    );

    let curve = example_curve(9);
    let length: f32 = curve.iter().map(|segment| segment.length()).sum();
    let measured: f32 = curve
        .iter()
        .map(|segment| measure(segment, Domain::Outline, 1).size)
        .sum();
    close(measured, length, "curve");
}

/// A recipe says how many points there may be, for what has to have room for them: not
/// fewer than there are, and not far more on a lattice, which is never thinned.
#[test]
fn a_recipe_knows_how_many_points_there_may_be() {
    let shape = Plane::new(3.0, 2.0);
    for density in [0.02, 0.5, 3.0, 40.0, 333.0, 1000.0] {
        for (strategy, seed) in [Strategy::Random, Strategy::Grid]
            .into_iter()
            .flat_map(|strategy| (0..40).map(move |seed| (strategy, seed)))
        {
            let settings = Settings {
                seed,
                ..settings(strategy, density)
            };
            let count = one(shape, &settings).len() as f64;
            let recipe = plan(&shape, 0, 0, &settings);
            let most = recipe.most_points(2) as f64;
            assert!(count <= most, "{count} of {most}");
            // Those at random are thinned where the shape stretches less than at most.
            let candidates = match strategy {
                Strategy::Random => recipe.stretch,
                Strategy::Grid | Strategy::GridRandom => 6.0,
            };
            let wanted = f64::from(density * candidates);
            assert!(
                most <= wanted + 12.0 * wanted.sqrt() + 10.0,
                "{most} for {wanted}"
            );
        }
    }
}

/// Raising the density only adds points: every one there was keeps its
/// frame to the bit. Lowering it again takes the same ones away.
#[test]
fn more_density_only_adds_points() {
    // A little more stays on the same deepest tier, a lot more goes one
    // deeper: both have to keep every point.
    let pairs = [(100.0, 110.0), (100.0, 230.0)];
    for (strategy, (from, to)) in [Strategy::Random, Strategy::Grid, Strategy::GridRandom]
        .into_iter()
        .flat_map(|strategy| pairs.map(|pair| (strategy, pair)))
    {
        let shape = Torus::new(2.0, 0.5);
        let fewer = one(shape, &settings(strategy, from));
        let more = by_id(&one(shape, &settings(strategy, to)));
        assert!(more.len() > fewer.len(), "{strategy:?}");
        for point in &fewer {
            assert_eq!(
                more.get(&point.id),
                Some(point),
                "{strategy:?} moved a point"
            );
        }
    }
}

/// The seed is the one setting which moves points: with another one,
/// almost none of the same cells keep their place.
#[test]
fn another_seed_moves_points() {
    let shape = Sphere::new(Vec3::ONE);
    let first = one(shape, &settings(Strategy::Random, 200.0));
    let mut other = settings(Strategy::Random, 200.0);
    other.seed += 1;
    let second = by_id(&one(shape, &other));
    let same = first
        .iter()
        .filter(|point| second.get(&point.id) == Some(point))
        .count();
    assert!(same * 100 < first.len(), "{same} of {} stayed", first.len());
}

/// The count of points in each of `bands` bands of `y` of a unit sphere,
/// and chi-square of them against bands of equal area. Bands of equal
/// height have equal area on a sphere.
fn chi_square_by_height(points: &[Point], bands: usize) -> f32 {
    let mut counts = vec![0usize; bands];
    for point in points {
        let y = position(point).y.clamp(-1.0, 0.999_999);
        counts[((y + 1.0) * 0.5 * bands as f32) as usize] += 1;
    }
    let expected = points.len() as f32 / bands as f32;
    counts
        .iter()
        .map(|&count| (count as f32 - expected).powi(2) / expected)
        .sum()
}

/// Chi-square of 19 degrees of freedom which is exceeded by chance once in
/// a hundred.
const CHI_SQUARE_19: f32 = 36.19;

/// Random points are as dense everywhere on a sphere, whose parameters
/// bunch up at its poles. The lattice follows the parameters, which the
/// same test has to catch, or it could not tell either.
#[test]
fn random_points_are_even_per_area() {
    let sphere = Sphere::new(Vec3::ONE);
    let random = one(sphere, &settings(Strategy::Random, 3000.0));
    let chi = chi_square_by_height(&random, 20);
    assert!(chi < CHI_SQUARE_19, "random: chi-square {chi}");

    let mut lattice = settings(Strategy::Grid, 3000.0);
    lattice.spacing = Spacing::FollowSurface;
    let chi = chi_square_by_height(&one(sphere, &lattice), 20);
    assert!(
        chi > CHI_SQUARE_19,
        "the test can not tell: chi-square {chi}"
    );
}

/// As many points as the density asks for, give or take what chance
/// gives.
#[test]
fn as_many_points_as_asked_for() {
    let density = 3000.0;
    let expected = density * 4.0 * PI;
    let found = one(Sphere::new(Vec3::ONE), &settings(Strategy::Random, density)).len() as f32;
    assert!(
        (found - expected).abs() < 4.0 * expected.sqrt(),
        "{found} instead of about {expected}"
    );
}

/// A full tier of the lattice on a plane two by one: the even base grid
/// makes its cells square, every point is on the lattice, none is
/// closer to another than a step, and a coarser lattice is part of it.
#[test]
fn the_lattice_is_even_and_nested() {
    let plane = Plane::new(2.0, 1.0);
    // 256 per square metre is four tiers below each of the two cells.
    let fine = one(plane, &settings(Strategy::Grid, 256.0));
    assert_eq!(fine.len(), 512);
    let step = 1.0 / 16.0;
    let positions: Vec<Vec3> = fine.iter().map(position).collect();
    for (index, a) in positions.iter().enumerate() {
        for b in &positions[index + 1..] {
            assert!(a.distance(*b) > step * 0.999, "{a} and {b}");
        }
    }

    let coarse = one(plane, &settings(Strategy::Grid, 16.0));
    assert_eq!(coarse.len(), 32);
    let fine = by_id(&fine);
    for point in &coarse {
        assert_eq!(fine.get(&point.id), Some(point));
    }
}

/// Without jitter, the moved lattice is the lattice.
#[test]
fn no_jitter_is_the_lattice() {
    let shape = Cylinder::new(1.0, 2.0, crate::primitive::dim3::Face::Side);
    let mut moved = settings(Strategy::GridRandom, 50.0);
    moved.jitter = 0.0;
    let moved: Vec<Vec3> = one(shape, &moved).iter().map(position).collect();
    let lattice: Vec<Vec3> = one(shape, &settings(Strategy::Grid, 50.0))
        .iter()
        .map(position)
        .collect();
    assert_eq!(moved, lattice);
}

/// Points of the elements of one group do not change when another group
/// comes in front of it.
#[test]
fn other_groups_do_not_move_points() {
    let b = Torus::new(2.0, 0.5);
    let s = settings(Strategy::Random, 100.0);
    let alone = distribute(&[b, b], &[0..2], &s);
    let behind = distribute(&[b, b], &[0..1, 1..2], &s);
    let first: Vec<_> = behind.iter().filter(|p| p.id.group == 0).collect();
    assert_eq!(
        first.len(),
        alone.iter().filter(|p| p.id.element == 0).count()
    );
    for (with, without) in first.iter().zip(alone.iter().filter(|p| p.id.element == 0)) {
        assert_eq!(**with, *without);
    }
}

#[test]
fn choices_are_at_their_numbers() {
    for (index, _) in Domain::CHOICES.iter().enumerate() {
        assert_eq!(Domain::from_choice(index) as usize, index);
    }
    for (index, _) in Strategy::CHOICES.iter().enumerate() {
        assert_eq!(Strategy::from_choice(index) as usize, index);
    }
    for (index, _) in Spacing::CHOICES.iter().enumerate() {
        assert_eq!(Spacing::from_choice(index) as usize, index);
    }
}

/// Each tier puts its candidates where its cells leave room: anywhere in
/// the parent but in the place of its first child, which the parent
/// holds already. Placed in its own cell instead, a quarter of every
/// cell would get fewer points, which counting by height can not see.
/// So at every scale of the tree, the points of a square plane fall into
/// the four kinds of cells, by whether their column and row are even, a
/// quarter each.
#[test]
fn random_points_are_even_at_every_scale() {
    let density = 20_000.0;
    let points = one(Plane::new(1.0, 1.0), &settings(Strategy::Random, density));
    let (deepest, _) = depth(
        density * measure(&Plane::new(1.0, 1.0), Domain::Outline, 2).stretch,
        2,
    );
    let n = points.len() as f32;
    for tier in 1..=deepest {
        let cells = (1u32 << tier) as f32;
        let mut kinds = [0usize; 4];
        for point in &points {
            let p = position(point) + Vec3::splat(0.5);
            let column = ((p.x * cells) as u32).min(cells as u32 - 1);
            let row = ((p.z * cells) as u32).min(cells as u32 - 1);
            kinds[((column & 1) | ((row & 1) << 1)) as usize] += 1;
        }
        // Four standard deviations of a quarter of `n`.
        let spread = 4.0 * (n * 0.25 * 0.75).sqrt();
        for count in kinds {
            assert!(
                (count as f32 - n * 0.25).abs() < spread,
                "tier {tier}: {kinds:?} of {n}"
            );
        }
    }
}

/// Every part of where a point is goes into its hash: two candidates
/// which share one, like the same cell on two tiers, would otherwise be
/// moved alike and line up.
#[test]
fn every_part_of_an_id_changes_its_hash() {
    let id = PointId {
        group: 3,
        element: 5,
        base: [1, 2, 0],
        tier: 4,
        cell: [6, 9, 0],
    };
    let changed = [
        PointId { group: 4, ..id },
        PointId { element: 6, ..id },
        PointId {
            base: [2, 2, 0],
            ..id
        },
        PointId {
            base: [1, 3, 0],
            ..id
        },
        PointId {
            base: [1, 2, 1],
            ..id
        },
        PointId { tier: 5, ..id },
        PointId {
            cell: [7, 9, 0],
            ..id
        },
        PointId {
            cell: [6, 10, 0],
            ..id
        },
        PointId {
            cell: [6, 9, 1],
            ..id
        },
    ];
    for other in changed {
        assert_ne!(id.hash(7), other.hash(7), "{other:?}");
    }
    assert_ne!(id.hash(7), id.hash(8));
}

/// Distribute Points and then Reference on Points make no point at all: every
/// element of the shape carries its recipe, and the shape put on the points is
/// passed by reference, as for references. Only a view can make the references, so a
/// node which wants them as values is refused.
#[test]
fn instances_on_spread_points_are_a_recipe_per_part() {
    use oneiroi_core::{engine::Engine, node::NodeRegistry, program::ProgramBuilder};

    use crate::{
        reference::{Align, REFERENCE, Shape, TRANSFORM},
        with_defaults,
    };

    let mut registry = NodeRegistry::new();
    crate::register(&mut registry);
    let (planes, offsets) = Plane::examples().remove(0);
    let (spheres, _) = Sphere::examples().remove(0);

    let mut b = ProgramBuilder::new("scatter");
    let shape = b.param_grouped("shape", Plane::INFO, &[]);
    let density = b.constant(&[30.0f32]);
    let seed = b.constant(&[4u32]);
    let strategy = b.constant(&[Strategy::GridRandom as u32]);
    let points = with_defaults(
        &mut b,
        &registry,
        &DISTRIBUTE,
        &[shape, density, seed, strategy],
    )
    .unwrap()[0];
    assert_eq!(b.slot(points).ty, Distributed::<Plane>::INFO);
    let sphere = b.constant(&spheres);
    let scale = b.constant(&[0.25f32]);
    let align = b.constant(&[Align::Upright as u32]);
    let placed = with_defaults(
        &mut b,
        &registry,
        &REFERENCE,
        &[points, sphere, scale, align],
    )
    .unwrap()[0];
    let ty = scattered_type::<Plane, Sphere>();
    assert_eq!(b.slot(placed).ty, ty);
    assert_eq!(ty.prototype, Some(&Sphere::INFO));
    assert_eq!(b.slot(placed).prototype.unwrap().elements, sphere);
    // Moving them would need the references, which only a view makes so far.
    assert!(with_defaults(&mut b, &registry, &TRANSFORM, &[placed]).is_err());
    b.output("placed", placed);

    let mut engine = Engine::default();
    let id = engine.add_program(b.finish());
    let mut instance = engine.instantiate(id);
    engine.set_param(&mut instance, "shape", &planes).unwrap();
    engine
        .set_param_words(&mut instance, "shape#groups", &offsets)
        .unwrap();
    engine.evaluate([&mut instance]);

    let placed = engine
        .read::<Scattered<Plane>>(&instance, "placed")
        .unwrap();
    let groups = crate::reference::group_ranges(planes.len(), &offsets);
    let settings = Settings {
        domain: Domain::Outline,
        strategy: Strategy::GridRandom,
        spacing: Spacing::Even,
        density: 30.0,
        seed: 4,
        jitter: 1.0,
    };
    let recipes = plan_all(&planes, &groups, &settings);
    assert_eq!(placed.len(), planes.len());
    for ((placed, recipe), plane) in placed.iter().zip(&recipes).zip(&planes) {
        assert_eq!(placed.points.recipe, *recipe);
        assert_eq!(
            bytemuck::bytes_of(&placed.points.source),
            bytemuck::bytes_of(plane)
        );
        assert_eq!((placed.scale, placed.align()), (0.25, Align::Upright));
    }
    // Elements are counted within their group, so a group of more than
    // one element shows that the groups came along.
    assert!(
        recipes
            .iter()
            .any(|recipe| recipe.group > 0 || recipe.element > 0)
    );
    assert!(recipes.iter().all(|recipe| recipe.deepest > 0));
}

/// Four threads, which run their tasks one after the other in reverse, so
/// that a mistake in which part goes where shows.
struct Backwards;

impl oneiroi_core::tasks::TaskPool for Backwards {
    fn threads(&self) -> usize {
        4
    }

    fn run(&self, tasks: usize, task: &(dyn Fn(usize) + Sync)) {
        (0..tasks).rev().for_each(task);
    }
}

/// Split over threads, the parts cut through groups, every element still
/// gets the recipe of its own group and place in it.
#[test]
fn recipes_are_the_same_on_any_pool() {
    use std::sync::Arc;

    use oneiroi_core::{
        engine::{CpuExecutor, Engine},
        node::NodeRegistry,
        program::ProgramBuilder,
    };

    use crate::with_defaults;

    let mut registry = NodeRegistry::new();
    crate::register(&mut registry);
    // Groups of 1 to 7 planes, of their own sizes.
    let planes: Vec<_> = (0..400)
        .map(|index| Plane::new(1.0 + index as f32 * 0.01, 2.0))
        .collect();
    let mut offsets = vec![0u32];
    while *offsets.last().unwrap() < planes.len() as u32 {
        let next = offsets.last().unwrap() + 1 + offsets.len() as u32 % 7;
        offsets.push(next.min(planes.len() as u32));
    }

    let mut b = ProgramBuilder::new("spread");
    let shape = b.param_grouped("shape", Plane::INFO, &[]);
    let points = with_defaults(&mut b, &registry, &DISTRIBUTE, &[shape]).unwrap()[0];
    b.output("points", points);
    let program = b.finish();

    let mut engine = Engine::new(CpuExecutor::with_tasks(Arc::new(Backwards)));
    let id = engine.add_program(program);
    let mut instance = engine.instantiate(id);
    engine.set_param(&mut instance, "shape", &planes).unwrap();
    engine
        .set_param_words(&mut instance, "shape#groups", &offsets)
        .unwrap();
    engine.evaluate([&mut instance]);
    let made = engine
        .read::<Distributed<Plane>>(&instance, "points")
        .unwrap();

    let groups = crate::reference::group_ranges(planes.len(), &offsets);
    assert!(
        crate::parallel::chunks(
            &Backwards,
            planes.len(),
            planes.len() * 150,
            oneiroi_core::cost::ElementCost::Evaluate
        ) > 1,
        "the work is split"
    );
    let settings = Settings {
        domain: Domain::Outline,
        strategy: Strategy::Random,
        spacing: Spacing::Even,
        density: 10.0,
        seed: 0,
        jitter: 1.0,
    };
    let recipes = plan_all(&planes, &groups, &settings);
    assert_eq!(made.len(), recipes.len());
    for (index, (made, recipe)) in made.iter().zip(&recipes).enumerate() {
        assert_eq!(made.recipe, *recipe, "element {index}");
    }
}
