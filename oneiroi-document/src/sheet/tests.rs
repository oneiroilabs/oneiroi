use std::time::{Duration, Instant};

use oneiroi_core::{
    program::{Program, ProgramId, ProgramSet},
    types::{DataType, ReferenceRow},
};
use oneiroi_graph::{Graph, Value};

use super::*;
use crate::examples;

/// A host which shows nothing.
#[derive(Default)]
struct Nowhere(ProgramSet);

impl Host for Nowhere {
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R {
        read(&self.0)
    }

    fn programs_mut<R>(&mut self, change: impl FnOnce(&mut ProgramSet) -> R) -> R {
        change(&mut self.0)
    }

    fn show(&mut self, _: Option<Program>, _: impl Iterator<Item = ProgramId>, _: &NodeRegistry) {}
}

fn values(sheet: &mut Sheet) -> SheetValues {
    let start = Instant::now();
    loop {
        if let Some(values) = sheet.receive()
            && !sheet.waits()
        {
            return values;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "nothing came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn of(document: &Document<Nowhere>, node: Option<NodeId>) -> Vec<Table> {
    let mut sheet = Sheet::default();
    sheet.ask(document, node);
    values(&mut sheet).tables.expect("it runs")
}

fn row(table: &Table, row: usize) -> Vec<String> {
    let columns = 0..table.columns.len();
    columns.map(|at| table.text(row, at).unwrap()).collect()
}

/// A graph with three points, and the node which makes them.
fn points() -> (Document<Nowhere>, NodeId) {
    let mut graph = Graph::new("points");
    let node = graph.add("value.vec3");
    let numbers = vec![1.0, 2.0, 3.0, -0.5, 1e7, 0.0, 0.25, 1e-6, 8.0];
    graph.set(node, "values", Value::F32(numbers)).unwrap();
    graph.add_output("points", node, "values").unwrap();
    let mut library = Library::new();
    library.insert(graph);
    (Document::new(library, "points", Nowhere::default()), node)
}

#[test]
fn a_row_for_each_value() {
    let (document, node) = points();
    for node in [Some(node), None] {
        let tables = of(&document, node);
        let [table] = &tables[..] else {
            panic!("{tables:?}");
        };
        let labels: Vec<_> = table.columns.iter().map(|column| &column.label).collect();
        assert_eq!(labels, ["x", "y", "z"]);
        assert_eq!((table.rows, table.kept()), (3, 3));
        assert_eq!(row(table, 0), ["1.0000", "2.0000", "3.0000"]);
        assert_eq!(row(table, 1), ["-0.5000", "1.000e7", "0"]);
        assert_eq!(row(table, 2), ["0.2500", "1.000e-6", "8.0000"]);
        assert_eq!(table.text(3, 0), None);
    }
}

#[test]
fn only_an_edit_is_worked_out_and_only_the_newest_counts() {
    let (mut document, node) = points();
    let mut sheet = Sheet::default();
    sheet.ask(&document, Some(node));
    values(&mut sheet);
    sheet.ask(&document, Some(node));
    assert!(!sheet.waits(), "nothing changed");
    for value in 0..50 {
        let value = format!("{value}, {value}, {value}");
        assert!(document.set_input(node, "values", &value));
        sheet.ask(&document, Some(node));
        assert!(sheet.waits());
    }
    let tables = values(&mut sheet).tables.unwrap();
    assert_eq!(row(&tables[0], 0), ["49.0000"; 3]);
}

#[test]
fn the_parameters_of_a_scene_are_used() {
    let (mut document, node) = points();
    let words = |values: [f32; 3]| values.map(f32::to_bits).to_vec();
    assert!(document.toggle_exposed(node, "values"));
    let param = document.graph().params()[0].name.clone();
    document.see_with([(param, words([4.0, 5.0, 6.0]))].into());
    assert_eq!(
        row(&of(&document, Some(node))[0], 0),
        ["4.0000", "5.0000", "6.0000"]
    );
}

/// Every node of the examples has values or says why it has none, with groups and references which
/// fit.
#[test]
fn every_node_of_the_examples_has_a_table() {
    let mut document = Document::new(examples::library(), "fence", Nowhere::default());
    let (mut grouped, mut referenced) = (0, 0);
    for graph in ["fence", "tube"] {
        assert!(document.open(graph));
        for node in document
            .graph()
            .nodes()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
        {
            for table in of(&document, Some(node)) {
                assert!(!table.columns.is_empty(), "{}", table.label);
                assert!(table.kept() > 0, "{} of {node:?} is empty", table.label);
                if let Some(groups) = table.groups {
                    grouped += 1;
                    let last = table.group(table.kept() - 1).unwrap();
                    assert!(last < groups);
                    assert!((1..table.kept()).all(|row| table.group(row - 1) <= table.group(row)));
                }
                referenced +=
                    usize::from(table.references.is_some_and(|references| references > 0));
            }
        }
    }
    assert!(grouped > 0 && referenced > 0, "{grouped} {referenced}");
}

#[test]
fn a_column_is_called_what_tells_it_from_the_others() {
    let columns = columns(&ReferenceRow::INFO);
    let labels: Vec<_> = columns.iter().map(|column| column.label.as_str()).collect();
    let rotation = ["rotation.x", "rotation.y", "rotation.z", "rotation.w"];
    let rest = [
        "offset.x", "offset.y", "offset.z", "scale", "group", "first",
    ];
    assert_eq!(labels, [&rotation[..], &rest].concat());
    let words: Vec<_> = columns.iter().map(|column| column.word).collect();
    assert_eq!(words, (0..10).collect::<Vec<_>>());
}
