//! The city of the examples: every brick is there, and has a place of its own.

use glam::Vec3;
use oneiroi_core::{
    engine::{Engine, Instance},
    node::NodeRegistry,
    types::{ReferenceRow, ReferenceTable, ReferenceTotal},
};
use oneiroi_graph::examples;
use oneiroi_nodes::{curve::SweptPatch, surface::Surface};

/// `graph` of the city with its parameters `set`.
fn evaluated(graph: &str, set: &[(&str, u32)]) -> (Engine, Instance) {
    let mut registry = NodeRegistry::with_places();
    oneiroi_nodes::register(&mut registry);
    let mut engine = Engine::default();
    let programs = examples::city()
        .lower_into(&registry, engine.programs_mut())
        .unwrap();
    let mut instance = engine.instantiate(programs[graph]);
    for (name, value) in set {
        engine.set_param(&mut instance, name, &[*value]).unwrap();
    }
    engine.evaluate([&mut instance]);
    assert!(engine.overflows().is_empty());
    (engine, instance)
}

/// The rows of every output of `instance` which is references.
fn references<'a>(engine: &'a Engine, instance: &Instance) -> Vec<ReferenceTable<'a>> {
    let outputs = engine.programs().get(instance.program()).outputs.len();
    (0..outputs)
        .filter_map(|index| {
            let total = engine.total_key_at(instance, index)?;
            let total = ReferenceTotal::of_words(engine.store().read::<u32>(total)?);
            let rows = engine.output_key_at(instance, index)?;
            Some(ReferenceTable::new(engine.store().read(rows)?, total))
        })
        .collect()
}

/// Of the references to a graph the bricks are the most by far: the `kinds` of them.
fn bricks<'a>(engine: &'a Engine, instance: &Instance, kinds: usize) -> Vec<ReferenceTable<'a>> {
    let mut references = references(engine, instance);
    references.sort_by_key(|table| std::cmp::Reverse(table.len()));
    references.truncate(kinds);
    references
}

/// How far a brick reaches from its middle.
fn brick_reach() -> Vec3 {
    let (engine, instance) = evaluated("brick", &[]);
    let patches = engine.read::<SweptPatch>(&instance, "brick").unwrap();
    let corners = [[0., 0.], [0., 1.], [1., 0.], [1., 1.]];
    let points = patches
        .iter()
        .flat_map(|patch| corners.map(|[u, v]| patch.point(u, v).0));
    let (low, high) = points.fold((Vec3::MAX, Vec3::MIN), |(low, high), point| {
        (low.min(point), high.max(point))
    });
    assert!((low + high).length() < 1e-5, "around the origin");
    high
}

#[test]
fn bricks_are_laid_around_corners() {
    let reach = brick_reach();
    // Longest along the wall, and flat.
    assert!(reach.x > 2.0 * reach.z && reach.z > reach.y, "{reach}");

    let (engine, instance) = evaluated("brick house", &[("storeys", 1), ("courses", 4)]);
    let boxes: Vec<(Vec3, Vec3)> = bricks(&engine, &instance, 1)[0]
        .iter()
        .map(|row: ReferenceRow| {
            let half = (row.transform.rotation() * reach).abs();
            (row.transform.offset, half)
        })
        .collect();
    assert_eq!(boxes.len(), 4 * 32 * 4);
    // No brick is inside of another one, and there is mortar all around it.
    for (index, (a, reach_a)) in boxes.iter().enumerate() {
        for (b, reach_b) in &boxes[..index] {
            let gap = ((*a - *b).abs() - *reach_a - *reach_b).max_element();
            assert!(gap > 0.009, "{a} and {b} are {gap} apart");
        }
    }
    // Every course has a brick right in each corner, of one wall and then of the other.
    for x in [-4.0, 4.0] {
        for z in [-4.0, 4.0] {
            let mut along = (0..4).map(|course| {
                let corner = Vec3::new(x, (course as f32 + 0.5) / 12.0, z);
                let within =
                    |(at, reach): &&(Vec3, Vec3)| (corner - *at).abs().cmple(*reach + 1e-4).all();
                let here: Vec<_> = boxes.iter().filter(within).collect();
                assert_eq!(here.len(), 1, "{corner}");
                here[0].1.x > here[0].1.z
            });
            let first = along.next().unwrap();
            let turns: Vec<bool> = along.collect();
            assert_eq!(turns, [!first, first, !first], "{x} {z}");
        }
    }
}

#[test]
fn every_count_of_the_city_can_be_changed() {
    let set = [
        ("districts", 2),
        ("blocks", 3),
        ("low", 1),
        ("high", 2),
        ("bricks", 16),
        ("courses", 8),
    ];
    let (engine, instance) = evaluated("city", &set);
    let kinds = bricks(&engine, &instance, 2);
    let houses = 2 * 2 * 3 * 3 * 2;
    let of_a_wall = 16 * 8;
    assert_eq!(
        [kinds[0].len(), kinds[1].len()],
        [2, 1].map(|storeys| houses * storeys * 4 * of_a_wall)
    );
}

#[test]
fn a_billion_bricks_are_a_few_rows() {
    let (engine, instance) = evaluated("city", &[("districts", 32)]);
    let city = bricks(&engine, &instance, 2);
    assert_eq!(city.iter().map(ReferenceTable::len).sum::<usize>(), 1 << 30);
    let rows = |table: &ReferenceTable| table.places.len() + table.rows.len();
    let all: usize = references(&engine, &instance).iter().map(rows).sum();
    assert!(all < 300_000, "{all} rows");

    // The last brick is where the last district has its own last one.
    let (small, instance) = evaluated("district", &[]);
    let one = bricks(&small, &instance, 2);
    for (city, district) in city.iter().zip(&one) {
        assert_eq!(city.len(), 1024 * district.len());
        let last = city.reference(city.len() - 1).transform.offset;
        let expected = district.reference(district.len() - 1).transform.offset;
        // Halfway between 32 districts which are 108 meters apart.
        let moved = Vec3::new(15.5 * 108.0, 0.0, 15.5 * 108.0);
        assert!(last.distance(expected + moved) < 1e-3, "{last}");
    }
}
