//! The panel with every graph of the document: finding, opening, naming, copying
//! and deleting them.

use iced::advanced::Widget;
use iced::widget::{column, container, hover, operation, row, tooltip};
use iced::{Center, Element, Fill, Task};
use oneiroi_editor::document::GraphEntry;
use oneiroi_editor::rows::{ROW, rows};
use oneiroi_editor::style;

use crate::{Editor, Message, Tab};

/// What is done in the panel.
#[derive(Debug, Clone)]
pub enum Graphs {
    New,
    /// What is typed to find a graph.
    Search(String),
    /// How far the list is scrolled down.
    Scrolled(f32),
    /// Opens the first graph which is found.
    OpenFound,
    /// The name of this graph gets a field to type another one.
    Rename(String),
    /// The new name so far.
    Typed(String),
    Renamed,
    /// The name stays.
    Keep,
    Duplicate(String),
    Delete(String),
}

/// What is typed into the panel.
#[derive(Default)]
pub struct Panel {
    search: String,
    offset: f32,
    /// The graph which is being renamed, and its new name so far.
    renaming: Option<(String, String)>,
}

impl Panel {
    /// A graph which was being renamed keeps its name.
    pub fn keep_name(&mut self) {
        self.renaming = None;
    }
}

/// The field of the new name, to type into it at once.
const NAME_FIELD: &str = "graph name";

impl Editor {
    /// Does what needs the field of a name to be there after it.
    pub fn rename(&mut self, name: String) -> Task<Message> {
        self.panel.renaming = Some((name.clone(), name));
        Task::batch([
            operation::focus(NAME_FIELD),
            operation::text_input::select_all(NAME_FIELD),
        ])
    }

    /// No edit, and a name can be typed on after it.
    pub fn scrolled(&mut self, offset: f32) {
        self.panel.offset = offset;
    }

    pub fn graphs(&mut self, message: Graphs) {
        // Whatever else is done, a name which was not finished stays as it was.
        let renaming = self.panel.renaming.take();
        match message {
            Graphs::New => {
                let name = self.document.new_graph();
                self.add_tab(name);
            }
            Graphs::Search(search) => self.panel.search = search,
            Graphs::OpenFound => {
                let first = self.graphs_found().next().map(|graph| graph.name.clone());
                if let Some(first) = first {
                    self.on(Message::Open(first));
                }
            }
            Graphs::Typed(name) => {
                self.panel.renaming = renaming.map(|(graph, _)| (graph, name));
            }
            Graphs::Renamed => {
                let Some((from, typed)) = renaming else {
                    return;
                };
                let to = typed.trim();
                if self.document.rename_graph(&from, to) {
                    self.renamed(&from, to);
                } else if from != to {
                    self.note = Some(match to {
                        "" => "a graph needs a name".into(),
                        _ => format!("there is a graph {to} already"),
                    });
                    self.panel.renaming = Some((from, typed));
                }
            }
            Graphs::Duplicate(name) => {
                if let Some(name) = self.document.duplicate_graph(&name) {
                    self.add_tab(name);
                }
            }
            Graphs::Delete(name) => {
                let open = self.document.current() == name;
                if self.document.delete_graph(&name) {
                    self.close_tab_of(&name, open);
                }
            }
            // `rename` and `scrolled` did.
            Graphs::Rename(_) | Graphs::Scrolled(_) | Graphs::Keep => {}
        }
    }

    fn add_tab(&mut self, graph: String) {
        self.tabs.push(Tab::new(graph));
        self.select_tab(self.tabs.len() - 1);
    }

    /// The tab of the graph `from` is the one of `to`, where it was.
    pub fn renamed(&mut self, from: &str, to: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.graph == from) {
            tab.graph = to.into();
        }
    }

    /// The graph `name` is gone. If it was `open`, the tab beside it is now.
    fn close_tab_of(&mut self, name: &str, open: bool) {
        let Some(tab) = self.tabs.iter().position(|tab| tab.graph == name) else {
            return;
        };
        self.tabs.remove(tab);
        if tab < self.tab {
            self.tab -= 1;
        }
        if open {
            if self.tabs.is_empty() {
                let graph = self.document.current().to_string();
                self.tabs.push(Tab::new(graph));
            }
            self.tab = self.tab.min(self.tabs.len() - 1);
            self.edit_active();
        }
    }

    /// The graphs with every word which is searched in their name.
    fn graphs_found(&self) -> impl Iterator<Item = &GraphEntry> {
        let search = self.panel.search.to_lowercase();
        let entries = self.document.graph_entries().iter();
        entries.filter(move |graph| {
            let name = graph.name.to_lowercase();
            search.split_whitespace().all(|word| name.contains(word))
        })
    }

    pub fn graphs_panel(&self) -> Element<'_, Message> {
        let send = |message| Message::Graphs(message);
        let top = row![
            style::field("Search", self.panel.search.clone())
                .on_input(move |text| send(Graphs::Search(text)))
                .on_submit(send(Graphs::OpenFound)),
            style::action("new", send(Graphs::New)),
        ]
        .spacing(style::GAP)
        .align_y(Center);
        let found: Vec<_> = self.graphs_found().collect();
        let list = rows(
            found.len(),
            self.panel.offset,
            move |index| self.graph_row(found[index]),
            |offset| Message::Graphs(Graphs::Scrolled(offset)),
        );
        let mut panel = column![top, list].spacing(style::GAP);
        // Where the open one is used, to go there.
        let mut entries = self.document.graph_entries().iter();
        if let Some(open) = entries.find(|graph| graph.name == self.document.current())
            && !open.used_by.is_empty()
        {
            let label = style::hint(format!("{} is used by", open.name));
            let mut users = row![label].spacing(style::TIGHT).align_y(Center);
            for user in &open.used_by {
                let open = style::action(user.clone(), Message::Open(user.clone()));
                users = users.push(open._boxed());
            }
            panel = panel.push(users.wrap()._boxed());
        }
        panel._boxed()
    }

    fn graph_row<'a>(&'a self, graph: &'a GraphEntry) -> Element<'a, Message> {
        let send = |message| Message::Graphs(message);
        let name = &graph.name;
        if let Some((renamed, typed)) = &self.panel.renaming
            && renamed == name
        {
            let to = typed.trim();
            let free = !to.is_empty() && (to == name || self.document.is_free(to));
            return row![
                style::field("", typed.clone())
                    .id(NAME_FIELD)
                    .style(style::typed(free))
                    .on_input(move |text| send(Graphs::Typed(text)))
                    .on_submit(send(Graphs::Renamed)),
                style::action("cancel", send(Graphs::Keep)),
            ]
            .spacing(style::GAP)
            .align_y(Center)
            ._boxed();
        }

        let mut label = row![style::cut(style::body(name.clone())).width(Fill)].align_y(Center);
        if !graph.used_by.is_empty() {
            label = label.push(style::hint(format!("used {}x", graph.used_by.len()))._boxed());
        }
        let open = name == self.document.current();
        let tab = style::tab(label, open, Message::Open(name.clone()))
            .width(Fill)
            .height(ROW);

        let delete = style::action_if(
            "delete",
            self.document
                .can_delete_graph(name)
                .then(|| send(Graphs::Delete(name.clone()))),
        );
        let delete: Element<'_, Message> = match graph.used_by.is_empty() {
            true => delete._boxed(),
            false => tooltip(
                delete,
                self.tip(|| format!("used by {}", graph.used_by.join(", "))),
            )
            .position(tooltip::Position::Bottom)
            ._boxed(),
        };
        let actions = row![
            style::action("rename", send(Graphs::Rename(name.clone()))),
            style::action("duplicate", send(Graphs::Duplicate(name.clone()))),
            delete,
        ]
        .spacing(style::TIGHT)
        .align_y(Center);
        // Not see-through: how often it is used is behind them.
        let actions = container(actions).center_y(Fill).style(style::bar);
        hover(tab, container(actions).align_right(Fill))._boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::Point;

    fn tabs(editor: &Editor) -> Vec<&str> {
        editor.tabs.iter().map(|tab| tab.graph.as_str()).collect()
    }

    fn send(editor: &mut Editor, message: Graphs) {
        let _ = editor.update(Message::Graphs(message));
    }

    fn rename(editor: &mut Editor, from: &str, to: &str) {
        send(editor, Graphs::Rename(from.into()));
        send(editor, Graphs::Typed(to.into()));
        send(editor, Graphs::Renamed);
    }

    #[test]
    fn a_renamed_graph_keeps_its_tab_and_view() {
        let (mut editor, _) = Editor::new();
        let start = editor.document.current().to_string();
        let _ = editor.update(Message::Open("palace".into()));
        let _ = editor.update(Message::Open(start.clone()));
        let camera = (Point::new(30.0, 40.0), 0.5);
        let _ = editor.update(Message::Panned(camera.0, camera.1));

        // The open one, and one in another tab.
        rename(&mut editor, &start, " my graph ");
        rename(&mut editor, "palace", "castle");
        assert_eq!(tabs(&editor), ["my graph", "castle"]);
        assert_eq!(editor.document.current(), "my graph");
        assert_eq!(editor.active().camera, camera);

        for _ in 0..2 {
            let _ = editor.update(Message::Undo);
        }
        assert_eq!(tabs(&editor), [start.as_str(), "palace"]);
        assert_eq!(editor.active().camera, camera);
        let _ = editor.update(Message::Redo);
        assert_eq!(tabs(&editor), ["my graph", "palace"]);
    }

    #[test]
    fn a_name_which_can_not_be_is_kept_to_correct_it() {
        let (mut editor, _) = Editor::new();
        let start = editor.document.current().to_string();
        rename(&mut editor, &start, "palace");
        assert_eq!(editor.document.current(), start);
        assert!(editor.note.is_some());
        let typed = "palace".to_string();
        assert_eq!(editor.panel.renaming, Some((start.clone(), typed)));

        // Going on with something else gives it up.
        send(&mut editor, Graphs::Keep);
        send(&mut editor, Graphs::Renamed);
        assert_eq!(editor.document.current(), start);
        assert!(!editor.document.can_undo());
    }

    #[test]
    fn the_tab_beside_a_deleted_graph_takes_its_place() {
        let (mut editor, _) = Editor::new();
        let start = editor.document.current().to_string();
        for _ in 0..3 {
            send(&mut editor, Graphs::New);
        }
        assert_eq!(tabs(&editor), [&start, "graph", "graph 2", "graph 3"]);
        let _ = editor.update(Message::TabSelected(2));

        // One to the left which is not open, then the open one.
        send(&mut editor, Graphs::Delete("graph".into()));
        assert_eq!(editor.active().graph, "graph 2");
        send(&mut editor, Graphs::Delete("graph 2".into()));
        assert_eq!(tabs(&editor), [&start, "graph 3"]);
        assert_eq!(editor.active().graph, "graph 3");
        assert_eq!(editor.document.current(), "graph 3");

        let _ = editor.update(Message::Undo);
        assert_eq!(editor.document.current(), "graph 2");
        assert_eq!(editor.active().graph, "graph 2");
    }

    #[test]
    fn enter_opens_the_first_graph_which_is_found() {
        let (mut editor, _) = Editor::new();
        send(&mut editor, Graphs::Search("PAL ce".into()));
        let found: Vec<_> = editor
            .graphs_found()
            .map(|graph| graph.name.clone())
            .collect();
        assert!(found.contains(&"palace".to_string()));
        assert!(found.iter().all(|name| name.contains("pal")), "{found:?}");
        send(&mut editor, Graphs::OpenFound);
        assert_eq!(editor.document.current(), found[0]);

        let open = editor.tabs.len();
        send(&mut editor, Graphs::Search("no such graph".into()));
        send(&mut editor, Graphs::OpenFound);
        assert_eq!(editor.tabs.len(), open);
    }
}
