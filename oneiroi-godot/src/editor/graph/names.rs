//! What can be done with a graph, a node or a pin besides linking it: menus, and the
//! window for its name and what it says of itself.

use godot::{
    classes::{
        ConfirmationDialog, Control, EditorInterface, InputEvent, InputEventMouseButton, Label,
        LineEdit, PopupMenu, TextEdit, VBoxContainer, control::SizeFlags,
        text_edit::LineWrappingMode,
    },
    global::MouseButton,
    prelude::*,
};
use oneiroi::graph::{Input, NodeId, NodeKind, Note};
use oneiroi_document::{Document, NEW_PORT, Side};

use super::{OneiroiGraphEditor, in_editor};
use crate::{
    instance::OneiroiInstance,
    library::{Nobody, OneiroiLibrary},
};

/// What a menu is for.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) enum Subject {
    /// The one which is open.
    #[default]
    Graph,
    Node(NodeId),
    Param(String),
    Output(String),
    /// Of a join.
    Part(NodeId, String),
    Pin(NodeId, Side, String),
}

impl Subject {
    fn of_pin(document: &Document<Nobody>, node: NodeId, side: Side, port: &str) -> Option<Self> {
        if port == NEW_PORT {
            return None;
        }
        let port = port.to_string();
        Some(match (&document.graph().node(node)?.kind, side) {
            (NodeKind::Input, _) => Self::Param(port),
            (NodeKind::Output, _) => Self::Output(port),
            (NodeKind::Join, Side::Input) => Self::Part(node, port),
            (NodeKind::Join, Side::Output) | (NodeKind::Node(_) | NodeKind::Graph(_), _) => {
                Self::Pin(node, side, port)
            }
        })
    }

    /// What it is called and what it says of itself.
    fn text(&self, document: &Document<Nobody>) -> (String, String) {
        let noted = |note: Option<&Note>| note.and_then(|note| note.doc.clone());
        match self {
            Self::Graph => (
                document.current().into(),
                document.about().doc.clone().unwrap_or_default(),
            ),
            Self::Param(name) => {
                let doc = noted(document.about().params.get(name));
                (name.clone(), doc.unwrap_or_default())
            }
            Self::Output(name) => {
                let doc = noted(document.about().outputs.get(name));
                (name.clone(), doc.unwrap_or_default())
            }
            Self::Pin(node, side, port) => {
                let note = document.note(*node, *side, port);
                (note.label.unwrap_or_default(), note.doc.unwrap_or_default())
            }
            Self::Node(_) | Self::Part(..) => Default::default(),
        }
    }

    /// Whether it can be called that.
    fn takes(&self, document: &Document<Nobody>, name: &str) -> bool {
        let graph = document.graph();
        let free = match self {
            Self::Graph => name == document.current() || document.is_free(name),
            Self::Param(own) => name == own || graph.param(name).is_none(),
            Self::Output(own) => {
                name == own || !graph.outputs().iter().any(|output| output.name == name)
            }
            // It is called what its node says then.
            Self::Pin(..) => return true,
            Self::Node(_) | Self::Part(..) => false,
        };
        free && !name.is_empty()
    }
}

/// Something in a menu. The number is what Godot knows it by.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    NewGraph,
    Duplicate,
    Describe,
    Up,
    Down,
    Expose,
    Export,
    Each,
    Preview,
    Remove,
}

impl Action {
    const ALL: [Self; 10] = [
        Self::NewGraph,
        Self::Duplicate,
        Self::Describe,
        Self::Up,
        Self::Down,
        Self::Expose,
        Self::Export,
        Self::Each,
        Self::Preview,
        Self::Remove,
    ];
}

/// A line of a menu.
struct Entry {
    action: Action,
    text: String,
    /// Why it can't be done right now.
    not: Option<String>,
}

fn entry(action: Action, text: &str) -> Entry {
    Entry {
        action,
        text: text.into(),
        not: None,
    }
}

const DESCRIBE: &str = "Name and description...";

fn order(count: usize, at: Option<usize>, remove: &str) -> Vec<Entry> {
    let at = at.unwrap_or(0);
    let there = |there: bool| (!there).then(|| "It is there already".to_string());
    vec![
        Entry {
            not: there(at > 0),
            ..entry(Action::Up, "Move up")
        },
        Entry {
            not: there(at + 1 < count),
            ..entry(Action::Down, "Move down")
        },
        entry(Action::Remove, remove),
    ]
}

fn entries(document: &Document<Nobody>, subject: &Subject, previewed: bool) -> Vec<Entry> {
    let graph = document.graph();
    match subject {
        Subject::Graph => {
            let mut all = document.graph_entries().iter();
            let own = all.find(|entry| entry.name == document.current());
            let users = own.map(|own| own.used_by.join(", ")).unwrap_or_default();
            let not = match (document.can_delete_graph(document.current()), &*users) {
                (true, _) => None,
                (false, "") => Some("It is the only graph".into()),
                (false, users) => Some(format!("It is a node of {users}")),
            };
            vec![
                entry(Action::NewGraph, "New graph"),
                entry(Action::Duplicate, "Duplicate graph"),
                entry(Action::Describe, DESCRIBE),
                Entry {
                    not,
                    ..entry(Action::Remove, "Delete graph")
                },
            ]
        }
        Subject::Node(_) => vec![
            entry(
                Action::Preview,
                match previewed {
                    true => "Show the whole graph",
                    false => "Show only this",
                },
            ),
            entry(Action::Duplicate, "Duplicate"),
            entry(Action::Remove, "Delete"),
        ],
        Subject::Param(name) => {
            let mut params = graph.params().iter();
            let at = params.position(|param| param.name == *name);
            let order = order(graph.params().len(), at, "Remove parameter");
            [entry(Action::Describe, DESCRIBE)]
                .into_iter()
                .chain(order)
                .collect()
        }
        Subject::Output(name) => {
            let mut outputs = graph.outputs().iter();
            let at = outputs.position(|output| output.name == *name);
            let order = order(graph.outputs().len(), at, "Remove output");
            [entry(Action::Describe, DESCRIBE)]
                .into_iter()
                .chain(order)
                .collect()
        }
        Subject::Part(node, port) => {
            let parts = graph.join_inputs(*node);
            let at = parts.iter().position(|(name, _)| name == port);
            order(parts.len(), at, "Take out")
        }
        Subject::Pin(node, Side::Input, port) => {
            let exposed = document.is_exposed(*node, port);
            let set = graph.input_of(*node, port);
            let linked = matches!(set, Some(Input::Link { .. } | Input::Inline(_)));
            let mut entries = vec![
                entry(Action::Describe, DESCRIBE),
                Entry {
                    not: (linked && !exposed).then(|| "Something is linked to it".into()),
                    ..entry(
                        Action::Expose,
                        match exposed {
                            true => "Make a value of it again",
                            false => "Make a parameter of it",
                        },
                    )
                },
            ];
            if document.can_be_each(*node, port) {
                entries.push(entry(
                    Action::Each,
                    match document.is_each(*node, port) {
                        true => "Run once for all elements",
                        false => "Run for each element",
                    },
                ));
            }
            entries
        }
        Subject::Pin(node, Side::Output, port) => vec![
            entry(Action::Describe, DESCRIBE),
            entry(
                Action::Export,
                match document.is_output(*node, port) {
                    true => "No output of the graph anymore",
                    false => "Make an output of the graph of it",
                },
            ),
        ],
    }
}

/// Fills `menu` with what can be done with `subject`.
fn fill(menu: &mut Gd<PopupMenu>, document: &Document<Nobody>, subject: &Subject, previewed: bool) {
    menu.clear();
    for (at, entry) in (0..).zip(entries(document, subject, previewed)) {
        menu.add_item_ex(&entry.text).id(entry.action as i32).done();
        if let Some(not) = entry.not {
            menu.set_item_disabled(at, true);
            menu.set_item_tooltip(at, &not);
        }
    }
}

/// The menu of a pin or a node, and the window for a name.
pub(super) struct Names {
    menu: Gd<PopupMenu>,
    dialog: Gd<ConfirmationDialog>,
    name: Gd<LineEdit>,
    doc: Gd<TextEdit>,
}

impl Names {
    fn new(scale: f32) -> Self {
        let mut name = LineEdit::new_alloc();
        name.set_select_all_on_focus(true);
        let mut doc = TextEdit::new_alloc();
        doc.set_v_size_flags(SizeFlags::EXPAND_FILL);
        doc.set_line_wrapping_mode(LineWrappingMode::BOUNDARY);
        let mut rows = VBoxContainer::new_alloc();
        rows.set_custom_minimum_size(Vector2::new(360.0, 200.0) * scale);
        for (text, field) in [
            ("Name", name.clone().upcast::<Control>()),
            ("Description", doc.clone().upcast()),
        ] {
            let mut label = Label::new_alloc();
            label.set_text(text);
            rows.add_child(&label);
            rows.add_child(&field);
        }
        let mut dialog = ConfirmationDialog::new_alloc();
        dialog.set_title("Name and description");
        dialog.add_child(&rows);
        dialog.register_text_enter(&name);
        Self {
            menu: PopupMenu::new_alloc(),
            dialog,
            name,
            doc,
        }
    }
}

/// A name inside of a graph or the graph itself which is another one now. Nodes of the
/// scene know both by name.
pub(super) struct Renamed {
    pub graph: String,
    /// The parameter, if it is not the graph itself.
    pub param: Option<String>,
    pub to: String,
}

impl Renamed {
    /// The other way around.
    pub fn back(&self) -> Self {
        match &self.param {
            Some(param) => Self {
                graph: self.graph.clone(),
                param: Some(self.to.clone()),
                to: param.clone(),
            },
            None => Self {
                graph: self.to.clone(),
                param: None,
                to: self.graph.clone(),
            },
        }
    }

    /// For [`OneiroiGraphEditor::follow_names`].
    pub fn arguments(&self, library: &Gd<OneiroiLibrary>) -> [Variant; 4] {
        [
            library.to_variant(),
            self.graph.to_variant(),
            self.param.clone().unwrap_or_default().to_variant(),
            self.to.to_variant(),
        ]
    }
}

#[godot_api(secondary)]
impl OneiroiGraphEditor {
    /// The graph `graph` is called `to` now, or its parameter `param` if one is given.
    /// What shows it in the scene which is edited goes on doing so. Undo calls it as well.
    #[func]
    pub(super) fn follow_names(
        &mut self,
        library: Gd<OneiroiLibrary>,
        graph: GString,
        param: GString,
        to: GString,
    ) {
        if param.is_empty() {
            if let Some(values) = &mut self.values {
                values.bind_mut().rename_graph(&graph, &to);
            }
            self.renamed_open = Some((graph.to_string(), to.to_string()));
        }
        if !in_editor() {
            return;
        }
        let mut editor = EditorInterface::singleton();
        let Some(root) = editor.get_edited_scene_root() else {
            return;
        };
        let inside = root
            .find_children_ex("*")
            .type_("OneiroiInstance")
            .owned(false)
            .done();
        let mut any = false;
        for node in inside.iter_shared().chain([root]) {
            let Ok(mut instance) = node.try_cast::<OneiroiInstance>() else {
                continue;
            };
            let mut instance = instance.bind_mut();
            any |= match param.is_empty() {
                true => instance.follow_graph(&library, &graph, &to),
                false => instance.follow_param(&library, &graph, &param, &to),
            };
        }
        if any {
            editor.mark_scene_as_unsaved();
        }
    }
}

impl OneiroiGraphEditor {
    pub(super) fn make_names(&mut self) {
        let names = Names::new(self.scale);
        let mut signals = names.menu.signals();
        signals.id_pressed().connect_other(self, Self::on_action);
        let mut signals = names.dialog.signals();
        signals.confirmed().connect_other(self, Self::on_described);
        let mut signals = names.name.signals();
        signals
            .text_changed()
            .connect_other(self, |this, _| this.check_name());
        let (menu, dialog) = (names.menu.clone(), names.dialog.clone());
        self.base_mut().add_child(&menu);
        self.base_mut().add_child(&dialog);
        self.names = Some(names);
    }

    /// Fills the menu of the graph as a whole, right before it opens.
    pub(super) fn on_graph_menu(&mut self, mut menu: Gd<PopupMenu>) {
        self.subject = Subject::Graph;
        if let Some(document) = self.document() {
            fill(&mut menu, document, &self.subject, false);
        }
    }

    /// The mouse did something on a node: its right button opens the menu of a pin, or
    /// of the node on its title.
    pub(super) fn on_node_input(&mut self, id: NodeId, event: Gd<InputEvent>) {
        let Ok(event) = event.try_cast::<InputEventMouseButton>() else {
            return;
        };
        if !event.is_pressed() {
            return;
        }
        if event.get_button_index() == MouseButton::LEFT {
            // Godot says nothing of one which is selected already, but something else may
            // be in the inspector by now.
            if self
                .shown
                .get(&id)
                .is_some_and(|shown| shown.node.is_selected())
            {
                self.inspect_node(id);
            }
            return;
        }
        if event.get_button_index() != MouseButton::RIGHT {
            return;
        }
        let Some((shown, document)) = self.shown.get(&id).zip(self.document()) else {
            return;
        };
        let mut node = shown.node.clone();
        let at = event.get_position();
        // The inputs first, then the outputs, see `node::fill`.
        let rows = node.get_children();
        let mut rows = rows.iter_shared();
        let row = rows.position(|row| {
            let row = row.try_cast::<Control>();
            row.is_ok_and(|row| row.get_rect().contains_point(at))
        });
        let view = &shown.view;
        let subject = match row {
            Some(row) => {
                let (side, port) = match row.checked_sub(view.inputs.len()) {
                    None => (Side::Input, view.inputs.get(row)),
                    Some(row) => (Side::Output, view.outputs.get(row)),
                };
                port.and_then(|port| Subject::of_pin(document, id, side, &port.name))
            }
            None => Some(Subject::Node(id)),
        };
        node.accept_event();
        let Some(subject) = subject else {
            return;
        };
        let at =
            self.base().get_screen_transform().affine_inverse() * node.get_screen_transform() * at;
        self.subject = subject;
        self.open_menu(at);
    }

    fn open_menu(&mut self, at: Vector2) {
        let at = self.base().get_screen_position() + at;
        let previewed = matches!(self.subject, Subject::Node(id) if self.preview == Some(id));
        let (Some((_, document)), Some(names)) = (&self.opened, &mut self.names) else {
            return;
        };
        fill(&mut names.menu, document, &self.subject, previewed);
        names
            .menu
            .set_position(Vector2i::new(at.x as i32, at.y as i32));
        names.menu.reset_size();
        names.menu.popup();
    }

    pub(super) fn on_action(&mut self, id: i64) {
        let mut all = Action::ALL.into_iter();
        let Some(action) = all.find(|action| *action as i64 == id) else {
            return;
        };
        let subject = self.subject.clone();
        match action {
            Action::NewGraph => {
                self.change("New graph", |document| {
                    document.new_graph();
                });
                self.look();
            }
            Action::Describe => self.describe(),
            Action::Duplicate => match subject {
                Subject::Node(node) => {
                    let selected = self.selected();
                    match selected.contains(&node) {
                        true => self.duplicate(&selected),
                        false => self.duplicate(&[node]),
                    }
                }
                Subject::Graph => {
                    self.change("Duplicate graph", |document| {
                        let name = document.current().to_string();
                        document.duplicate_graph(&name);
                    });
                    self.look();
                }
                Subject::Param(_) | Subject::Output(_) | Subject::Part(..) | Subject::Pin(..) => {}
            },
            Action::Up => self.reorder(&subject, -1),
            Action::Down => self.reorder(&subject, 1),
            Action::Expose => {
                if let Subject::Pin(node, _, port) = subject {
                    self.change("Change parameter", |document| {
                        document.toggle_exposed(node, &port)
                    });
                }
            }
            Action::Export => {
                if let Subject::Pin(node, _, port) = subject {
                    self.change("Change output", |document| {
                        document.toggle_output(node, &port)
                    });
                }
            }
            Action::Each => {
                if let Subject::Pin(node, _, port) = subject {
                    self.change("Change link", |document| document.toggle_each(node, &port));
                }
            }
            Action::Preview => {
                if let Subject::Node(node) = subject {
                    self.toggle_preview(node);
                }
            }
            Action::Remove => self.remove(&subject),
        }
    }

    fn reorder(&mut self, subject: &Subject, by: isize) {
        self.change("Change order", |document| match subject {
            Subject::Param(name) => document.move_param(name, by),
            Subject::Output(name) => document.move_output(name, by),
            Subject::Part(node, port) => document.move_input(*node, port, by),
            Subject::Graph | Subject::Node(_) | Subject::Pin(..) => {}
        });
    }

    fn remove(&mut self, subject: &Subject) {
        match subject {
            Subject::Graph => {
                self.change("Delete graph", |document| {
                    let name = document.current().to_string();
                    document.delete_graph(&name);
                });
                self.look();
            }
            Subject::Node(node) => {
                let mut nodes = self.selected();
                if !nodes.contains(node) {
                    nodes = vec![*node];
                }
                self.change("Delete nodes", |document| document.remove_nodes(&nodes));
            }
            Subject::Param(name) => {
                self.change("Remove parameter", |document| document.remove_param(name));
            }
            Subject::Output(name) => {
                self.change("Remove output", |document| document.remove_output(name));
            }
            Subject::Part(node, port) => {
                self.change("Cut link", |document| document.reset(*node, port));
            }
            Subject::Pin(..) => {}
        }
    }

    /// Opens the window for the name and the description.
    fn describe(&mut self) {
        let Some((_, document)) = &self.opened else {
            return;
        };
        let (name, doc) = self.subject.text(document);
        let called = match &self.subject {
            Subject::Pin(node, side, port) => {
                let view = document.view(*node);
                let ports = view.map(|view| match side {
                    Side::Input => &view.inputs,
                    Side::Output => &view.outputs,
                });
                let mut ports = ports.into_iter().flatten();
                let port = ports.find(|other| other.name == *port);
                port.map_or_else(String::new, |port| port.label.clone())
            }
            _ => String::new(),
        };
        let Some(names) = &mut self.names else {
            return;
        };
        names.name.set_text(&name);
        names.name.set_placeholder(&called);
        names.doc.set_text(&doc);
        names.dialog.popup_centered();
        names.name.grab_focus();
        self.check_name();
    }

    fn check_name(&mut self) {
        let (Some((_, document)), Some(names)) = (&self.opened, &self.names) else {
            return;
        };
        let name = names.name.get_text().to_string();
        let takes = self.subject.takes(document, name.trim());
        if let Some(mut ok) = names.dialog.get_ok_button() {
            ok.set_disabled(!takes);
        }
    }

    fn on_described(&mut self) {
        let Some(names) = &self.names else {
            return;
        };
        let name = names.name.get_text().to_string().trim().to_string();
        let doc = names.doc.get_text().to_string();
        let subject = self.subject.clone();
        let Some(document) = self.document() else {
            return;
        };
        // Enter confirms also while the button is off.
        if !subject.takes(document, &name) {
            return;
        }
        let graph = document.current().to_string();
        let renamed = match &subject {
            Subject::Graph if graph != name => Some(Renamed {
                graph,
                param: None,
                to: name.clone(),
            }),
            Subject::Param(param) if *param != name => Some(Renamed {
                graph,
                param: Some(param.clone()),
                to: name.clone(),
            }),
            _ => None,
        };
        let doc = (!doc.trim().is_empty()).then_some(doc);
        self.change_named("Name and description", renamed, |document| {
            let mut about = document.about().clone();
            let noted = |note: Option<&Note>| Note {
                doc: doc.clone(),
                ..note.cloned().unwrap_or_default()
            };
            match &subject {
                Subject::Graph => {
                    about.doc = doc;
                    document.set_about(about);
                    let current = document.current().to_string();
                    if current != name {
                        document.rename_graph(&current, &name);
                    }
                }
                Subject::Param(param) => {
                    let note = noted(about.params.get(param));
                    about.set_param_note(param, note);
                    document.set_about(about);
                    document.rename_param(param, &name);
                }
                Subject::Output(output) => {
                    let note = noted(about.outputs.get(output));
                    about.set_output_note(output, note);
                    document.set_about(about);
                    document.rename_output(output, &name);
                }
                Subject::Pin(node, side, port) => {
                    let note = Note {
                        label: Some(name),
                        doc,
                    };
                    document.set_note(*node, *side, port, note);
                }
                Subject::Node(_) | Subject::Part(..) => {}
            }
        });
    }
}
