//! What a library was before each edit, to take edits back.
//!
//! A step keeps the graphs an edit changed as they were before it, whole.
//! An edit needs no code to take it back, and a graph is small: its values
//! and links, not what they make. A drag is one step, so it keeps its graph
//! once and not for every frame.

use std::collections::VecDeque;

use crate::{EnvironmentImage, Graph, Library};

/// How many steps are kept. The oldest go first.
const STEPS: usize = 256;

/// A part of a library as it is on one side of an edit.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// The graph of this name, `None` where there is none.
    Graph(String, Option<Box<Graph>>),
    Environment(Option<EnvironmentImage>),
}

impl Part {
    /// The same part as `library` has it.
    fn of(&self, library: &Library) -> Self {
        match self {
            Self::Graph(name, _) => Self::graph(library, name),
            Self::Environment(_) => Self::Environment(library.environment.clone()),
        }
    }

    /// The graph `name` as `library` has it.
    pub fn graph(library: &Library, name: &str) -> Self {
        Self::Graph(name.into(), library.get(name).cloned().map(Box::new))
    }

    /// Whether `library` still has it like this.
    fn is_in(&self, library: &Library) -> bool {
        match self {
            Self::Graph(name, graph) => library.get(name) == graph.as_deref(),
            Self::Environment(environment) => library.environment == *environment,
        }
    }

    /// Puts it into `library`, and returns what was there.
    fn swap(self, library: &mut Library) -> Self {
        let before = self.of(library);
        match self {
            Self::Graph(_, Some(graph)) => {
                library.insert(*graph);
            }
            Self::Graph(name, None) => {
                library.remove(&name);
            }
            Self::Environment(environment) => library.environment = environment,
        }
        before
    }
}

#[derive(Debug, Clone)]
struct Step<K> {
    /// What the edit was of, `None` if it is a step of its own whatever
    /// follows.
    of: Option<K>,
    /// What it changed, as it is on the other side of the step.
    parts: Vec<Part>,
    /// The graph which was open before and after it.
    open: [String; 2],
    /// Names what the library is after it, see [`History::state`].
    state: u64,
}

/// The edits of a library which can be taken back, and the ones which were.
/// `K` says what an edit is of: edits of the same are one step, like the
/// frames of a drag, until [`History::settle`].
#[derive(Debug, Clone)]
pub struct History<K> {
    done: VecDeque<Step<K>>,
    undone: Vec<Step<K>>,
    /// Whether the last step can still grow.
    growing: bool,
    /// What the library was before the first step which is kept.
    first: u64,
    /// The last number given to a state.
    states: u64,
}

impl<K> Default for History<K> {
    fn default() -> Self {
        Self {
            done: VecDeque::new(),
            undone: Vec::new(),
            growing: false,
            first: 0,
            states: 0,
        }
    }
}

impl<K: PartialEq> History<K> {
    /// Whether an edit of `of` belongs to the last step, so that nothing
    /// has to be kept for it. `open` is the graph it is made in.
    pub fn grows(&self, of: Option<&K>, open: &str) -> bool {
        let same = |step: &Step<K>| step.of.as_ref() == of && step.open[1] == open;
        self.growing && of.is_some() && self.done.back().is_some_and(same)
    }

    /// Keeps what an edit of `of` changed, as it was `before`, unless it
    /// changed nothing. `open` is the graph which was open before it, and
    /// after it.
    pub fn keep(&mut self, of: Option<K>, before: Vec<Part>, open: [String; 2], library: &Library) {
        if before.iter().all(|part| part.is_in(library)) {
            return;
        }
        self.undone.clear();
        if self.done.len() == STEPS {
            self.first = self.done.pop_front().map_or(0, |step| step.state);
        }
        self.states += 1;
        self.done.push_back(Step {
            of,
            parts: before,
            open,
            state: self.states,
        });
        self.growing = true;
    }

    /// The next edit is a step of its own, even of the same: a drag ended.
    pub fn settle(&mut self) {
        self.growing = false;
    }

    /// A number for what the library is now: the same one again only once the
    /// steps since were taken back or made again. A step which still grows
    /// keeps its number, so [settle](History::settle) it first to remember one.
    pub fn state(&self) -> u64 {
        self.done.back().map_or(self.first, |step| step.state)
    }

    /// Like [`Library::rename_files`], so that a step taken back names the
    /// files where they are now.
    pub fn rename_files(&mut self, mut rename: impl FnMut(&str) -> String) {
        let steps = self.done.iter_mut().chain(&mut self.undone);
        for part in steps.flat_map(|step| &mut step.parts) {
            match part {
                Part::Graph(_, Some(graph)) => graph.rename_files(&mut rename),
                Part::Environment(Some(image)) => image.path = rename(&image.path),
                Part::Graph(_, None) | Part::Environment(None) => {}
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    /// Takes the last step back. Returns the graph to open, the one it was
    /// made in, or `None` if there was no step. The light is the same in
    /// every graph, so a step of it stays in `open`.
    pub fn undo(&mut self, library: &mut Library, open: &str) -> Option<String> {
        let step = self.done.pop_back()?.swap(library);
        let open = step.shown_in(0, open);
        self.undone.push(step);
        self.growing = false;
        Some(open)
    }

    /// Makes the last step which was taken back again. Returns the graph to
    /// open.
    pub fn redo(&mut self, library: &mut Library, open: &str) -> Option<String> {
        let step = self.undone.pop()?.swap(library);
        let open = step.shown_in(1, open);
        self.done.push_back(step);
        self.growing = false;
        Some(open)
    }
}

impl<K> Step<K> {
    fn shown_in(&self, side: usize, open: &str) -> String {
        let light = |part: &Part| matches!(part, Part::Environment(_));
        match self.parts.iter().all(light) {
            true => open.to_string(),
            false => self.open[side].clone(),
        }
    }

    fn swap(mut self, library: &mut Library) -> Self {
        self.parts = self.parts.into_iter().map(|p| p.swap(library)).collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeId;

    /// A library with a graph `a`, of a node at `x`.
    fn library() -> (Library, NodeId) {
        let mut graph = Graph::new("a");
        let node = graph.add("node");
        let mut library = Library::new();
        library.insert(graph);
        (library, node)
    }

    /// Moves `node` of `a` to `x`, as an edit of `of`.
    fn move_to(
        history: &mut History<u32>,
        library: &mut Library,
        node: NodeId,
        x: f32,
        of: Option<u32>,
    ) {
        let grows = history.grows(of.as_ref(), "a");
        let before = match grows {
            true => Vec::new(),
            false => vec![Part::graph(library, "a")],
        };
        let node = library.get_mut("a").unwrap().node_mut(node).unwrap();
        node.meta.position[0] = x;
        history.keep(of, before, ["a".into(), "a".into()], library);
    }

    fn x(library: &Library, node: NodeId) -> f32 {
        library.get("a").unwrap().node(node).unwrap().meta.position[0]
    }

    #[test]
    fn a_drag_is_one_step_and_the_next_one_another() {
        let (mut library, node) = library();
        let mut history = History::default();
        for at in 1..=5 {
            move_to(&mut history, &mut library, node, at as f32, Some(0));
        }
        history.settle();
        for at in 6..=9 {
            move_to(&mut history, &mut library, node, at as f32, Some(0));
        }
        // Something else ends it as well.
        move_to(&mut history, &mut library, node, 10.0, Some(1));
        move_to(&mut history, &mut library, node, 11.0, None);
        move_to(&mut history, &mut library, node, 12.0, None);

        let mut seen = Vec::new();
        while history.undo(&mut library, "a").is_some() {
            seen.push(x(&library, node));
        }
        assert_eq!(seen, [11.0, 10.0, 9.0, 5.0, 0.0]);
        seen.clear();
        while history.redo(&mut library, "a").is_some() {
            seen.push(x(&library, node));
        }
        assert_eq!(seen, [5.0, 9.0, 10.0, 11.0, 12.0]);
    }

    #[test]
    fn a_step_taken_back_does_not_grow() {
        let (mut library, node) = library();
        let mut history = History::default();
        for at in [1.0, 2.0] {
            move_to(&mut history, &mut library, node, at, Some(0));
            history.settle();
        }
        history.undo(&mut library, "a");
        move_to(&mut history, &mut library, node, 7.0, Some(0));
        assert!(!history.can_redo(), "another edit took its place");
        history.undo(&mut library, "a");
        assert_eq!(x(&library, node), 1.0);
    }

    /// An editor tells by it whether there is anything to save.
    #[test]
    fn a_state_is_known_again_once_it_is_back() {
        let (mut library, node) = library();
        let mut history = History::default();
        let start = history.state();
        move_to(&mut history, &mut library, node, 1.0, None);
        let saved = history.state();
        assert_ne!(saved, start);
        move_to(&mut history, &mut library, node, 2.0, None);
        assert_ne!(history.state(), saved);
        history.undo(&mut library, "a");
        assert_eq!(history.state(), saved);
        history.undo(&mut library, "a");
        assert_eq!(history.state(), start);
        // The same place as before, but the steps to it are others.
        move_to(&mut history, &mut library, node, 3.0, None);
        assert!(history.state() != saved && history.state() != start);

        // Also once so many steps were made that the first ones are gone.
        let kept = history.state();
        for x in 0..STEPS {
            move_to(&mut history, &mut library, node, 10.0 + x as f32, None);
        }
        while history.undo(&mut library, "a").is_some() {}
        assert_eq!((history.state(), x(&library, node)), (kept, 3.0));
    }

    #[test]
    fn what_changes_nothing_is_no_step() {
        let (mut library, node) = library();
        let mut history = History::default();
        move_to(&mut history, &mut library, node, 1.0, None);
        history.undo(&mut library, "a");
        move_to(&mut history, &mut library, node, 0.0, None);
        assert!(!history.can_undo() && history.can_redo());
    }

    #[test]
    fn graphs_and_the_light_come_and_go() {
        let (mut library, _) = library();
        let mut history = History::<u32>::default();
        let states = [
            library.clone(),
            {
                let before = vec![Part::graph(&library, "b")];
                library.insert(Graph::new("b"));
                history.keep(None, before, ["a".into(), "b".into()], &library);
                library.clone()
            },
            {
                let before = vec![Part::Environment(None)];
                library.environment = Some(EnvironmentImage::new("sky.hdr"));
                history.keep(None, before, ["b".into(), "b".into()], &library);
                library.clone()
            },
        ];
        assert_eq!(history.undo(&mut library, "a").as_deref(), Some("a"));
        assert_eq!(library, states[1]);
        assert_eq!(history.undo(&mut library, "a").as_deref(), Some("a"));
        assert_eq!(library, states[0]);
        assert_eq!(history.redo(&mut library, "a").as_deref(), Some("b"));
        assert_eq!(library, states[1]);
        history.redo(&mut library, "a");
        assert_eq!(library, states[2]);
    }
}
