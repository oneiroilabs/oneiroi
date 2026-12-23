//! What is taken back, and what one step is.

use oneiroi_graph::{Library, NodeId, history::Part};

use crate::{Host, Side, Target};

use super::Document;

/// What an edit is of. Edits of the same, one right after the other, are
/// one step to take back: every frame of a drag, every letter typed.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Where nodes are.
    Moved(Vec<NodeId>),
    /// Links made and cut: one taken off a pin and put onto another.
    Links,
    /// One number of one element.
    Component(Target, usize, usize),
    /// All numbers of one element, like the color it is.
    Element(Target, usize),
    /// A curve drawn at an input.
    Curve(NodeId, String),
    /// A handle of the gizmo of a node.
    Gizmo(NodeId, usize),
    Note(NodeId, Side, String),
    About,
    /// What lights the preview.
    Light,
}

/// The step which is being made, see [`Document::begin`].
pub(super) struct Step {
    of: Option<Edit>,
    /// The graph which was open when it began.
    open: String,
    /// Whether it belongs to the step before it, so nothing is kept.
    grows: bool,
    /// What it changed so far, as it was before.
    before: Vec<Part>,
}

impl<H: Host> Document<H> {
    /// Whatever is edited from here to [`Document::end`] is one step to take
    /// back. It belongs to the step before if both are `of` the same, unless
    /// that was [settled](Document::settle). Then nothing is kept for it: only the
    /// first frame of a drag copies the graph.
    pub fn begin(&mut self, of: Option<Edit>) {
        self.step = Some(Step {
            grows: self.history.grows(of.as_ref(), &self.current),
            of,
            open: self.current.clone(),
            before: Vec::new(),
        });
    }

    /// The step which [began](Document::begin) is done.
    pub fn end(&mut self) {
        if let Some(step) = self.step.take() {
            let open = [step.open, self.current.clone()];
            self.history.keep(step.of, step.before, open, &self.library);
        }
    }

    /// Keeps what is about to be edited as it is, once for each step.
    pub(super) fn keep(&mut self, part: impl FnOnce(&Library, &str) -> Part) {
        self.keep_all(|library, open| vec![part(library, open)]);
    }

    /// Like [`Document::keep`], for an edit of several graphs.
    pub(super) fn keep_all(&mut self, parts: impl FnOnce(&Library, &str) -> Vec<Part>) {
        self.edits += 1;
        if let Some(step) = &mut self.step
            && !step.grows
            && step.before.is_empty()
        {
            step.before = parts(&self.library, &self.current);
        }
    }

    /// The next edit is a step of its own, even of the same: the mouse was
    /// pressed again.
    pub fn settle(&mut self) {
        self.history.settle();
    }

    /// Whether anything is different from what was [saved](Document::mark_saved)
    /// last: not anymore once that was taken back.
    pub fn is_changed(&self) -> bool {
        self.saved != Some(self.history.state())
    }

    /// It is saved as it is now.
    pub fn mark_saved(&mut self) {
        self.history.settle();
        self.saved = Some(self.history.state());
    }

    /// It was never saved as it is, like one which was recovered.
    pub fn mark_unsaved(&mut self) {
        self.saved = None;
    }

    /// Another number after everything which can change what is saved, every
    /// frame of a drag as well: whoever keeps a copy knows when to make a new one.
    pub fn edits(&self) -> u64 {
        self.edits
    }

    /// Lets `rename` change the path of every file which is named, see
    /// [`Library::rename_files`], in the steps to take back as well. It is no
    /// step itself: the files are the same.
    pub fn rename_files(&mut self, mut rename: impl FnMut(&str) -> String) {
        self.library.rename_files(&mut rename);
        self.history.rename_files(rename);
        self.edits += 1;
        self.host.light(self.library.environment.as_ref());
        self.lowered_for = None;
        self.forget_views();
        self.refresh();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Takes the last step back and opens the graph it was made in. Returns
    /// whether there was one.
    pub fn undo(&mut self) -> bool {
        let open = self.history.undo(&mut self.library, &self.current);
        self.went_to(open)
    }

    /// Makes the last step which was taken back again.
    pub fn redo(&mut self) -> bool {
        let open = self.history.redo(&mut self.library, &self.current);
        self.went_to(open)
    }

    fn went_to(&mut self, open: Option<String>) -> bool {
        let Some(open) = open else {
            return false;
        };
        self.edits += 1;
        self.host.light(self.library.environment.as_ref());
        // Any graph may be another one now, also one the open one uses.
        self.lowered_for = None;
        self.open(&open)
    }
}
