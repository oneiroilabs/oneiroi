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

/// Raising the density only adds points: every one there was keeps its
/// frame to the bit. Lowering it again takes the same ones away.
#[test]
fn more_density_only_adds_points() {
    // A little more stays on the same deepest level, a lot more goes one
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

/// A full level of the lattice on a plane two by one: the even base grid
/// makes its cells square, every point is on the lattice, none is
/// closer to another than a step, and a coarser lattice is part of it.
#[test]
fn the_lattice_is_even_and_nested() {
    let plane = Plane::new(2.0, 1.0);
    // 256 per square metre is four levels below each of the two cells.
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

/// Each level puts its candidates where its cells leave room: anywhere in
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
    for level in 1..=deepest {
        let cells = (1u32 << level) as f32;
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
                "level {level}: {kinds:?} of {n}"
            );
        }
    }
}

/// Every part of where a point is goes into its hash: two candidates
/// which share one, like the same cell on two levels, would otherwise be
/// moved alike and line up.
#[test]
fn every_part_of_an_id_changes_its_hash() {
    let id = PointId {
        group: 3,
        element: 5,
        base: [1, 2, 0],
        level: 4,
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
        PointId { level: 5, ..id },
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
