//! The values of a node as tables, for somebody who wants to see the numbers.
//!
//! They are worked out once more on the CPU, by a thread of their own, and never read
//! back from the device. Nothing waits for them: while a value is dragged the tables are
//! as many edits behind as the graph takes to run, and nobody else gets slower.

use std::{
    collections::{BTreeMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc::{Receiver, Sender, channel},
};

use oneiroi_core::{
    engine::{CpuExecutor, Engine, Instance},
    key::ContentKey,
    node::NodeRegistry,
    types::{Field, FieldType, Layout, ReferenceTotal, Scalar, TypeInfo},
};
use oneiroi_graph::{Context, Library, LowerError, NodeId};
use oneiroi_nodes::meta::label_of;

use crate::{Document, Host};

/// How many rows of a table there are to look at. Nobody reads more, and a forest has millions.
const MOST_ROWS: usize = 1 << 16;
/// How many words of results are kept, so that only what an edit changed runs again.
const BUDGET_WORDS: u64 = 1 << 26;

const AXES: [&str; 4] = ["x", "y", "z", "w"];

/// One number of every row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// The fields it is in and its axis, as many of them as tell it from the others: `offset.x`
    /// for the one in `transform`. Empty for a plain number.
    pub label: String,
    /// Which word of a row it is.
    word: usize,
    scalar: Scalar,
}

/// The values of one output.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// What the output is called where people see it.
    pub label: String,
    pub ty: TypeInfo,
    pub columns: Vec<Column>,
    /// How many rows the output has, which can be more than are kept.
    pub rows: usize,
    /// How many groups the rows are in, if they are.
    pub groups: Option<usize>,
    /// How many references the rows stand for, if they are references.
    pub references: Option<u32>,
    /// Where the groups of the rows which are kept start.
    starts: Vec<u32>,
    words: Vec<u32>,
}

impl Table {
    /// How many rows can be looked at: the first ones.
    pub fn kept(&self) -> usize {
        self.words.len() / self.ty.words as usize
    }

    /// The group `row` is in.
    pub fn group(&self, row: usize) -> Option<usize> {
        self.groups?;
        // Of groups which start at the same row all but the last are empty.
        let after = self.starts.partition_point(|start| *start as usize <= row);
        after.checked_sub(1)
    }

    /// The number of `column` in `row`, as it is read.
    pub fn text(&self, row: usize, column: usize) -> Option<String> {
        let column = self.columns.get(column)?;
        let word = *self.words.get(row * self.ty.words as usize + column.word)?;
        Some(match column.scalar {
            Scalar::U32 => word.to_string(),
            Scalar::F32 => number(f32::from_bits(word)),
        })
    }
}

/// With as many digits as say something, all of about the same width.
fn number(value: f32) -> String {
    match value.abs() {
        0.0 => "0".into(),
        size if size.is_finite() && !(1e-4..1e6).contains(&size) => format!("{value:.3e}"),
        _ => format!("{value:.4}"),
    }
}

/// What there is to see of a node.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetValues {
    /// The node it is of, or the whole graph.
    pub node: Option<NodeId>,
    /// One for each output, and for the prototype: none of what is worked out for
    /// each pixel. Or why the graph does not run.
    pub tables: Result<Vec<Table>, String>,
}

/// Everything which has a say in the values.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    /// The open graph and those it uses.
    library: Library,
    graph: String,
    node: Option<NodeId>,
    params: BTreeMap<String, Vec<u32>>,
}

struct Worker {
    /// With a number each, which comes back with the answer.
    asks: Sender<(u64, Asked)>,
    answers: Receiver<(u64, SheetValues)>,
}

/// Works out the values of a node. Without one of these there is no thread, so it is
/// dropped when nobody looks.
#[derive(Default)]
pub struct Sheet {
    worker: Option<Worker>,
    asked: Option<Asked>,
    /// The numbers of what was asked for last and answered last.
    last: u64,
    answered: u64,
}

impl Sheet {
    /// Asks for the values of `node` of the open graph, or those of the graph, with the
    /// parameters it is [seen with](Document::see_with). Nothing happens if they are what was
    /// asked for last, so this can be called for every frame.
    pub fn ask<H: Host>(&mut self, document: &Document<H>, node: Option<NodeId>) {
        let names = used(document.library(), document.current());
        let same = self.asked.as_ref().is_some_and(|asked| {
            let kept = names.iter().map(|name| asked.library.get(name));
            asked.graph == document.current()
                && asked.node == node
                && asked.params == *document.params_seen()
                && asked.library.len() == names.len()
                && kept.eq(names.iter().map(|name| document.library().get(name)))
        });
        if same {
            return;
        }
        let mut library = Library::new();
        for graph in names.iter().filter_map(|name| document.library().get(name)) {
            library.insert(graph.clone());
        }
        let asked = Asked {
            library,
            graph: document.current().into(),
            node,
            params: document.params_seen().clone(),
        };
        self.asked = Some(asked.clone());
        let worker = self
            .worker
            .get_or_insert_with(|| Worker::new(document.registry().clone()));
        self.last += 1;
        // It never ends before this is dropped.
        let _ = worker.asks.send((self.last, asked));
    }

    /// The newest values, once for each time they were worked out.
    pub fn receive(&mut self) -> Option<SheetValues> {
        let (number, values) = self.worker.as_ref()?.answers.try_iter().last()?;
        self.answered = number;
        let newest = self
            .asked
            .as_ref()
            .is_some_and(|asked| asked.node == values.node);
        // Of another node than the one which is looked at by now.
        newest.then_some(values)
    }

    /// Whether what was received last is not what was asked for last.
    pub fn waits(&self) -> bool {
        self.answered != self.last
    }
}

/// The graph `name` and all it uses, in no order which matters.
fn used<'a>(library: &'a Library, name: &'a str) -> Vec<&'a str> {
    let mut names = vec![name];
    let mut seen = HashSet::from([name]);
    let mut next = 0;
    while let Some(graph) = names.get(next).map(|name| library.get(name)) {
        let uses = graph.into_iter().flat_map(|graph| graph.dependencies());
        names.extend(uses.filter(|name| library.get(name).is_some() && seen.insert(name)));
        next += 1;
    }
    names
}

impl Worker {
    fn new(registry: NodeRegistry) -> Self {
        let (asks, asked) = channel::<(u64, Asked)>();
        let (answer, answers) = channel();
        let work = move || {
            let mut engine = Engine::new(CpuExecutor::default());
            while let Ok(first) = asked.recv() {
                // Only the newest of what was asked for meanwhile.
                let (number, asked) = asked.try_iter().last().unwrap_or(first);
                let ran = catch_unwind(AssertUnwindSafe(|| run(&mut engine, &asked, &registry)));
                let tables = ran.unwrap_or_else(|_| {
                    engine = Engine::new(CpuExecutor::default());
                    Err("The values could not be worked out".into())
                });
                let node = asked.node;
                if answer.send((number, SheetValues { node, tables })).is_err() {
                    return;
                }
            }
        };
        std::thread::Builder::new()
            .name("oneiroi sheet".into())
            .spawn(work)
            .expect("a thread can be started");
        Self { asks, answers }
    }
}

fn run(
    engine: &mut Engine<CpuExecutor>,
    asked: &Asked,
    registry: &NodeRegistry,
) -> Result<Vec<Table>, String> {
    let said = |error: LowerError| error.to_string();
    let library = &asked.library;
    let graph = library.get(&asked.graph).ok_or("There is no graph")?;
    let first = || graph.outputs().first().map(|output| output.node);
    let node = asked.node.or(graph.output_node()).or_else(first);
    let node = node.ok_or("The graph has no output")?;
    let (graphs, _) = library.lower_used(&asked.graph, registry, engine.programs_mut());
    let context = Context {
        registry,
        programs: engine.programs(),
        graphs: &graphs,
    };
    let program = graph.lower_node(context, node).map_err(said);
    let tables = program.map(|program| {
        let outputs: Vec<_> = program
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| !output.hidden)
            .map(|(index, output)| (index, output.name.clone(), program.slot(output.slot).ty))
            .collect();
        let program = engine.add_program(program);
        let mut instance = engine.instantiate(program);
        for (name, words) in &asked.params {
            // One the graph does not have, or not any more, changes nothing.
            let _ = engine.set_param_words(&mut instance, name, words);
        }
        engine.evaluate([&mut instance]);
        let tables = outputs.into_iter();
        tables
            .flat_map(|(index, name, ty)| tables_of(engine, &instance, index, &label_of(&name), ty))
            .collect()
    });
    engine.programs_mut().retain([]);
    engine.end_frame(BUDGET_WORDS);
    tables
}

/// The table of an output, and one of the shape if it is references to one.
fn tables_of(
    engine: &Engine<CpuExecutor>,
    instance: &Instance,
    index: usize,
    label: &str,
    ty: TypeInfo,
) -> Vec<Table> {
    let store = engine.store();
    let words = |key: ContentKey| store.read::<u32>(key);
    let mut tables = Vec::new();
    if let Some(key) = engine.output_key_at(instance, index) {
        let groups = engine.groups_key_at(instance, index).and_then(words);
        if let Some(mut table) = words(key).and_then(|read| table(label.into(), ty, read, groups)) {
            let total = engine.total_key_at(instance, index).and_then(words);
            let total = total.map(ReferenceTotal::of_words);
            table.references = total.map(|total| total.references(table.rows as u32));
            tables.push(table);
        }
    }
    if let Some(shape) = ty.prototype
        && let Some((elements, groups)) = engine.prototype_keys_at(instance, index)
        && let Some(read) = words(elements)
    {
        let label = format!("{label}: prototype");
        tables.extend(table(label, *shape, read, words(groups)));
    }
    tables
}

fn table(label: String, ty: TypeInfo, words: &[u32], groups: Option<&[u32]>) -> Option<Table> {
    let row = ty.words as usize;
    let rows = words.len() / row;
    let kept = rows.min(MOST_ROWS);
    // The last offset is where the last group ends. Without any, all rows are one shape.
    let starts = groups.and_then(|offsets| Some(offsets.split_last()?.1));
    let seen = starts.map(|starts| {
        let seen = starts.partition_point(|start| (*start as usize) < kept);
        starts[..seen].to_vec()
    });
    Some(Table {
        label,
        columns: columns(&ty),
        ty,
        rows,
        groups: starts.map(<[u32]>::len),
        references: None,
        starts: seen.unwrap_or_default(),
        words: words.get(..kept * row)?.to_vec(),
    })
}

/// What the words of a row are.
fn columns(ty: &TypeInfo) -> Vec<Column> {
    fn add(path: &str, ty: FieldType, word: usize, out: &mut Vec<Column>) {
        let mut one = |label: String, at: usize, scalar| {
            out.push(Column {
                label,
                word: word + at,
                scalar,
            });
        };
        let named = |name: &str| match path.is_empty() {
            true => name.to_string(),
            false => format!("{path}.{name}"),
        };
        match ty {
            FieldType::F32 => one(path.into(), 0, Scalar::F32),
            FieldType::U32 => one(path.into(), 0, Scalar::U32),
            FieldType::Vec2 | FieldType::Vec3 | FieldType::Vec4 => {
                for (at, axis) in AXES[..ty.words() as usize].iter().enumerate() {
                    one(named(axis), at, Scalar::F32);
                }
            }
            FieldType::Mat4 => {
                for at in 0..16 {
                    let label = named(&format!("{}{}", AXES[at / 4], at % 4));
                    one(label, at, Scalar::F32);
                }
            }
            FieldType::Pad(_) => {}
            FieldType::Struct { fields, .. } => all(path, fields, word, out),
        }
    }
    fn all(path: &str, fields: &[Field], mut word: usize, out: &mut Vec<Column>) {
        for field in fields {
            let path = match (path.is_empty(), field.name.is_empty()) {
                (true, _) => field.name.to_string(),
                (false, true) => path.to_string(),
                (false, false) => format!("{path}.{}", field.name),
            };
            add(&path, field.ty, word, out);
            word += field.ty.words() as usize;
        }
    }
    let mut out = Vec::new();
    match ty.layout {
        Layout::Value(field) => add("", field, 0, &mut out),
        Layout::Struct(fields) => all("", fields, 0, &mut out),
    }
    shorten(&mut out);
    out
}

/// Leaves only the last names of each label, as many as no other label ends with. An axis keeps
/// the name of its vector.
fn shorten(columns: &mut [Column]) {
    let labels: Vec<String> = columns.iter().map(|column| column.label.clone()).collect();
    let ends = |label: &str, end: &str| {
        let before = label.strip_suffix(end);
        before.is_some_and(|before| before.is_empty() || before.ends_with('.'))
    };
    for column in columns {
        let label = &column.label;
        let ends_at = label.rmatch_indices('.').map(|(at, _)| at + 1).chain([0]);
        let mut short = ends_at.map(|at| &label[at..]);
        let short = short.find(|end| {
            !AXES.contains(end) && labels.iter().filter(|other| ends(other, end)).count() == 1
        });
        if let Some(short) = short {
            column.label = short.to_string();
        }
    }
}

#[cfg(test)]
mod tests;
