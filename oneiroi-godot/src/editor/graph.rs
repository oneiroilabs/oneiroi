//! The graph which is edited, as nodes and wires of Godot.

use std::collections::HashMap;

use godot::{
    classes::{
        Button, EditorInterface, Engine, FileAccess, GraphEdit, GraphNode, IGraphEdit, Label,
        MenuButton, OptionButton, ResourceSaver, control::SizeFlags, graph_edit::GridPattern,
        object::ConnectFlags, text_server::OverrunBehavior,
    },
    prelude::*,
};
use oneiroi::graph::{Library, NodeId};
use oneiroi_document::{CurveDrawing, Document, Link, NodeView, Side, Target};

use self::click::Click;
use self::handles::Handles;
use self::names::{Names, Renamed, Subject};
use super::{node, palette::Palette, sheet::OneiroiSheet, values::OneiroiNodeValues};
use crate::library::{Nobody, OneiroiLibrary};

mod click;
mod copies;
mod handles;
mod names;
mod preview;

/// A node as it is shown.
struct Shown {
    node: Gd<GraphNode>,
    /// The button which shows only this node in the scene.
    eye: Option<Gd<Button>>,
    view: NodeView,
    /// The inputs which have to be linked and are not.
    missing: Vec<usize>,
}

/// Where a node goes which is picked from the palette.
#[derive(Default)]
struct Wanted {
    /// In the graph.
    at: Vector2,
    /// The pin a wire was pulled from, which the node is linked to.
    pin: Option<(NodeId, String, Side)>,
}

/// Edits the graphs of a library. What can be done is up to the [`Document`], as in every
/// editor of ours. This shows it, and tells Godot how to take it back.
#[derive(GodotClass)]
#[class(tool, init, internal, base=GraphEdit)]
pub struct OneiroiGraphEditor {
    base: Base<GraphEdit>,
    /// What is edited, and the library it is of.
    opened: Option<(Gd<OneiroiLibrary>, Document<Nobody>)>,
    shown: HashMap<NodeId, Shown>,
    links: Vec<Link>,
    /// The node in the inspector.
    values: Option<Gd<OneiroiNodeValues>>,
    palette: Option<Palette>,
    wanted: Wanted,
    names: Option<Names>,
    /// What the menu which was opened last is for.
    subject: Subject,
    /// The only node of the open graph which is shown in the scene.
    preview: Option<NodeId>,
    handles: Handles,
    click: Click,
    /// The values of the picked node, beside the graph.
    sheet: Option<Gd<OneiroiSheet>>,
    /// Shows all of the graph again.
    whole: Option<Gd<Button>>,
    /// What a graph was called and is called now, for when the library is followed.
    renamed_open: Option<(String, String)>,
    graphs: Option<Gd<OptionButton>>,
    problem: Option<Gd<Label>>,
    /// The libraries which were edited and not saved since.
    unsaved: Vec<Gd<OneiroiLibrary>>,
    /// Of everything in the editor, for screens with many pixels.
    #[init(val = 1.0)]
    scale: f32,
    /// How many frames until the view is on all nodes. Godot only knows how far it can
    /// scroll once it has laid them out.
    #[init(val = 0)]
    look_in: u32,
}

/// How much further apart nodes are than the graph says. Its places are made for the
/// nodes of our own editor, which are smaller.
const SPREAD: Vector2 = Vector2::new(1.6, 1.6);

/// The view does not go further out than this to show all of a graph, as nobody could
/// read it.
const FURTHEST: f32 = 0.6;

fn in_editor() -> bool {
    Engine::singleton().is_editor_hint()
}

fn id_of(name: &StringName) -> Option<NodeId> {
    name.to_string().parse::<u32>().ok().map(NodeId::from)
}

fn name_of(id: NodeId) -> StringName {
    StringName::from(&id.raw().to_string())
}

#[godot_api]
impl IGraphEdit for OneiroiGraphEditor {
    fn ready(&mut self) {
        if in_editor() {
            self.scale = EditorInterface::singleton().get_editor_scale();
        }
        let scale = self.scale;
        let mut base = self.base_mut();
        base.set_h_size_flags(SizeFlags::EXPAND_FILL);
        base.set_v_size_flags(SizeFlags::EXPAND_FILL);
        base.set_custom_minimum_size(Vector2::new(0.0, 260.0) * scale);
        base.set_grid_pattern(GridPattern::DOTS);
        base.set_right_disconnects(true);
        base.set_minimap_enabled(false);
        let menu = base.get_menu_hbox();
        drop(base);
        if let Some(mut menu) = menu {
            let mut graphs = OptionButton::new_alloc();
            graphs.set_tooltip_text("The graph of the library which is edited");
            graphs
                .signals()
                .item_selected()
                .connect_other(self, Self::on_graph_picked);
            let mut add = Button::new_alloc();
            add.set_text("Add node");
            add.signals().pressed().connect_other(self, Self::on_add);
            let mut graph = MenuButton::new_alloc();
            graph.set_text("Graph");
            graph.set_flat(false);
            if let Some(menu) = graph.get_popup() {
                menu.signals()
                    .id_pressed()
                    .connect_other(self, Self::on_action);
                let filled = menu.clone();
                menu.signals()
                    .about_to_popup()
                    .connect_other(self, move |this| this.on_graph_menu(filled.clone()));
            }
            let mut whole = Button::new_alloc();
            whole.set_text("Show the whole graph");
            whole.set_visible(false);
            whole
                .signals()
                .pressed()
                .connect_other(self, |this| this.show_only(None));
            let mut sheet = Button::new_alloc();
            sheet.set_text("Values");
            sheet.set_tooltip_text("The values of the picked node as a table");
            sheet.set_toggle_mode(true);
            sheet
                .signals()
                .toggled()
                .connect_other(self, Self::open_sheet);
            let mut problem = Label::new_alloc();
            problem.set_text_overrun_behavior(OverrunBehavior::TRIM_ELLIPSIS);
            problem.set_custom_minimum_size(Vector2::new(360.0, 0.0) * scale);
            problem.set_self_modulate(node::WRONG);
            menu.add_child(&graphs);
            menu.add_child(&graph);
            menu.add_child(&add);
            menu.add_child(&whole);
            menu.add_child(&sheet);
            menu.add_child(&problem);
            self.whole = Some(whole);
            self.graphs = Some(graphs);
            self.problem = Some(problem);
        }

        let palette = Palette::new(scale);
        let mut search = palette.search.signals();
        search.text_changed().connect_other(self, Self::on_search);
        let mut search = palette.search.signals();
        search
            .text_submitted()
            .connect_other(self, |this, _| this.on_picked());
        let mut tree = palette.tree.signals();
        tree.item_activated().connect_other(self, Self::on_picked);
        let popup = palette.popup.clone();
        self.base_mut().add_child(&popup);
        self.palette = Some(palette);
        self.make_names();
        self.connect_copies();

        let mut signals = self.signals();
        signals.connection_request().connect_self(Self::on_connect);
        let mut signals = self.signals();
        signals
            .disconnection_request()
            .connect_self(Self::on_disconnect);
        let mut signals = self.signals();
        signals
            .connection_to_empty()
            .connect_self(|this, node, port, at| {
                this.on_pulled(node, port as i32, at, Side::Output)
            });
        let mut signals = self.signals();
        signals
            .connection_from_empty()
            .connect_self(|this, node, port, at| {
                this.on_pulled(node, port as i32, at, Side::Input)
            });
        let mut signals = self.signals();
        signals.delete_nodes_request().connect_self(Self::on_delete);
        let mut signals = self.signals();
        signals.end_node_move().connect_self(Self::on_moved);
        let mut signals = self.signals();
        signals.popup_request().connect_self(|this, at| {
            this.wanted = Wanted {
                at: this.in_graph(at),
                pin: None,
            };
            this.pick(at);
        });
        let mut signals = self.signals();
        signals.node_selected().connect_self(Self::on_selected);
        self.sync();
    }

    fn process(&mut self, _: f64) {
        let awaits = self.await_click();
        // Not before the dock is shown, as it has no size until then.
        if self.look_in > 0 && self.base().is_visible_in_tree() {
            self.look_in -= 1;
            if self.look_in == 0 {
                self.center();
            }
        }
        let follows = self.fill_sheet();
        if !awaits && !follows && self.look_in == 0 {
            self.base_mut().set_process(false);
        }
    }

    fn is_node_hover_valid(
        &mut self,
        from: StringName,
        output: i32,
        to: StringName,
        input: i32,
    ) -> bool {
        let link = self.link_of(&from, output, &to, input);
        link.zip(self.document()).is_some_and(|(link, document)| {
            document.accepts(link.from, &link.output, link.to, &link.input)
        })
    }
}

#[godot_api]
impl OneiroiGraphEditor {
    /// Follows the library after somebody else changed it: the undo of Godot, or the file.
    #[func]
    fn follow(&mut self) {
        let Some((library, document)) = &mut self.opened else {
            return;
        };
        let changed = {
            let library = library.bind();
            let changed = library.library() != document.library();
            changed.then(|| library.library().clone())
        };
        let renamed = self.renamed_open.take();
        if let Some(changed) = changed {
            let open = document.current().to_string();
            document.replace(changed);
            // Undo took back its name, or gave it again.
            let to = renamed.filter(|(from, _)| *from == open).map(|(_, to)| to);
            let same = to.is_some_and(|to| document.open(&to));
            let other = !same && document.current() != open;
            let library = library.clone();
            self.mark_unsaved(library);
            if other {
                self.leave();
                self.look();
            }
            self.sync();
        }
    }

    /// Edits a graph of a library, without a name the first which no other graph uses.
    #[func]
    fn edit(&mut self, library: Gd<OneiroiLibrary>, graph: GString) {
        self.open(library, &graph.to_string());
    }

    /// Links an output to an input, by their names.
    #[func]
    fn link(&mut self, from: i64, output: GString, to: i64, input: GString) -> bool {
        let [from, to] = [from, to].map(|id| NodeId::from(id as u32));
        let (output, input) = (output.to_string(), input.to_string());
        self.change("Link nodes", |document| {
            document.connect(from, &output, to, &input)
        })
        .unwrap_or(false)
    }

    /// Adds the node `label` of the palette and returns its number, or -1.
    #[func]
    fn add(&mut self, label: GString, at: Vector2) -> i64 {
        let label = label.to_string();
        let palette = self.document().map(Document::palette);
        let mut entries = palette.into_iter().flatten();
        let Some(index) = entries.position(|entry| entry.label == label) else {
            return -1;
        };
        self.wanted = Wanted { at, pin: None };
        self.add_entry(index).map_or(-1, |id| id.raw().into())
    }

    /// What the inspector shows of a node.
    #[func]
    fn values_of(&mut self, node: i64) -> Option<Gd<OneiroiNodeValues>> {
        let editor = self.to_gd();
        let (library, document) = self.opened.as_ref()?;
        let node = NodeId::from(node as u32);
        document.view(node)?;
        let values = OneiroiNodeValues::new(editor, library.clone(), document, node);
        self.values = Some(values.clone());
        Some(values)
    }

    /// Where a handle of the node in the inspector is over the scene.
    #[cfg(feature = "check")]
    #[func]
    fn handle_at(&mut self, index: i64) -> Vector2 {
        self.handle_seen(index as usize).unwrap_or(Vector2::INF)
    }

    /// Why the graph can't be shown, or nothing.
    #[func]
    fn problem(&self) -> GString {
        let problem = self.document().and_then(Document::problem);
        GString::from(&problem.unwrap_or_default())
    }
}

impl OneiroiGraphEditor {
    pub fn document(&self) -> Option<&Document<Nobody>> {
        self.opened.as_ref().map(|(_, document)| document)
    }

    /// Edits `graph` of `library` and returns whether it can. Nothing happens if it is
    /// open already.
    pub fn open(&mut self, library: Gd<OneiroiLibrary>, graph: &str) -> bool {
        let other = self
            .document()
            .is_some_and(|open| open.current() != graph && !graph.is_empty());
        if other || !matches!(&self.opened, Some((opened, _)) if *opened == library) {
            self.show_only(None);
        }
        let follow = self.base().callable("follow");
        match &mut self.opened {
            Some((opened, document)) if *opened == library => {
                if graph.is_empty() || document.current() == graph {
                    return true;
                }
                if !document.open(graph) {
                    return false;
                }
            }
            opened => {
                if let Some((mut before, _)) = opened.take() {
                    before.disconnect("changed", &follow);
                }
                let document =
                    Document::new(library.bind().library().clone(), graph, Nobody::default());
                let mut library = library;
                // Later, as the library is still being changed when it says so.
                library.connect_flags("changed", &follow, ConnectFlags::DEFERRED);
                *opened = Some((library, document));
            }
        }
        self.clear();
        self.sync();
        self.look();
        graph.is_empty() || self.document().is_some_and(|open| open.current() == graph)
    }

    pub fn set_sheet(&mut self, sheet: Gd<OneiroiSheet>) {
        self.sheet = Some(sheet);
    }

    fn open_sheet(&mut self, open: bool) {
        if let Some(sheet) = &mut self.sheet {
            sheet.bind_mut().open(open);
        }
        self.base_mut().set_process(true);
    }

    /// Lets the sheet follow the picked node, or the graph if that is none or several.
    /// Returns whether it is open.
    fn fill_sheet(&mut self) -> bool {
        let Some(mut sheet) = self.sheet.clone().filter(|sheet| sheet.bind().is_open()) else {
            return false;
        };
        if sheet.is_visible_in_tree() {
            let picked = self
                .shown
                .iter()
                .filter(|(_, shown)| shown.node.is_selected());
            let mut picked = picked.map(|(id, _)| *id);
            let node = picked.next().filter(|_| picked.next().is_none());
            // As the scene has it, like the handles.
            let instance = self.seen_in();
            let set = instance.map(|instance| instance.bind().set_words());
            if let Some((_, document)) = &mut self.opened {
                document.see_with(set.unwrap_or_default());
                sheet.bind_mut().follow(document, node);
            }
        }
        true
    }

    /// Looks at the graph once it is laid out.
    fn look(&mut self) {
        self.look_in = 3;
        self.base_mut().set_process(true);
    }

    /// Does an edit of the graph itself, which Godot can take back as `name`.
    fn change<R>(
        &mut self,
        name: &str,
        edit: impl FnOnce(&mut Document<Nobody>) -> R,
    ) -> Option<R> {
        self.change_named(name, None, edit)
    }

    /// [`OneiroiGraphEditor::change`] for an edit which gives something another name that
    /// the scene knows.
    fn change_named<R>(
        &mut self,
        name: &str,
        renamed: Option<Renamed>,
        edit: impl FnOnce(&mut Document<Nobody>) -> R,
    ) -> Option<R> {
        let (library, document) = self.opened.as_mut()?;
        let library = library.clone();
        let before = in_editor().then(|| library.bind().library().clone());
        let open = document.current().to_string();
        let done = edit(document);
        let changed = library.bind().library() != document.library();
        if changed {
            let other = document.current() != open;
            if let Some(before) = &before {
                self.remember(name, before, renamed.as_ref());
            }
            self.publish();
            if other {
                self.leave();
            }
            if let Some(Renamed { graph, param, to }) = renamed {
                let param = GString::from(&param.unwrap_or_default());
                let [graph, to] = [graph, to].map(|name| GString::from(&name));
                self.follow_names(library, graph, param, to);
                self.renamed_open = None;
            }
        }
        // Also if nothing changed: a node which was dragged goes back.
        self.sync();
        Some(done)
    }

    /// Makes what the document has now a step which Godot can take back as `name`.
    fn remember(&self, name: &str, before: &Library, renamed: Option<&Renamed>) {
        let Some((library, document)) = &self.opened else {
            return;
        };
        let Some(mut history) = EditorInterface::singleton().get_editor_undo_redo() else {
            return;
        };
        let create = history.create_action_ex(name);
        create.custom_context(library).done();
        let text = |library: &Library| GString::from(&library.to_json()).to_variant();
        history.add_do_method(library, "set_json", &[text(document.library())]);
        history.add_undo_method(library, "set_json", &[text(before)]);
        if let Some(renamed) = renamed {
            let editor = self.to_gd();
            let [there, back] = [renamed, &renamed.back()].map(|it| it.arguments(library));
            history.add_do_method(&editor, "follow_names", &there);
            history.add_undo_method(&editor, "follow_names", &back);
        }
        history.commit_action_ex().execute(false).done();
    }

    /// Lets everybody who shows the library follow the document.
    fn publish(&mut self) {
        let Some((library, document)) = &mut self.opened else {
            return;
        };
        library.bind_mut().follow(document);
        let library = library.clone();
        self.mark_unsaved(library);
    }

    /// Edits a value, for which the inspector has the undo.
    fn change_value(&mut self, edit: impl FnOnce(&mut Document<Nobody>) -> bool) -> bool {
        let Some((_, document)) = &mut self.opened else {
            return false;
        };
        let done = edit(document);
        if done {
            self.publish();
            // The inspector is in the middle of setting it.
            let sync = self.base().callable("sync_later");
            sync.call_deferred(&[]);
        }
        done
    }

    pub fn set_words(&mut self, target: &Target, words: &[u32]) -> bool {
        self.change_value(|document| document.set_words(target, words))
    }

    pub fn set_image(&mut self, target: &Target, path: &str) -> bool {
        self.change_value(|document| match target {
            Target::Input(node, input) => document.set_input(*node, input, path),
            Target::Param(_) => false,
        })
    }

    /// Sets the curve drawn at an input, or takes it away if there are no points.
    pub fn set_curve(&mut self, target: &Target, drawing: &CurveDrawing) -> bool {
        match (target, drawing.points.is_empty()) {
            (Target::Input(..), true) => self.reset(target),
            (Target::Input(node, input), false) => self.change_value(|document| {
                document.set_curve(*node, input, &drawing.points, drawing.interpolation)
            }),
            (Target::Param(_), _) => false,
        }
    }

    /// `values` follows what is edited here from now on.
    pub fn inspect(&mut self, values: Gd<OneiroiNodeValues>) {
        self.values = Some(values);
    }

    /// Puts an input back to what the node has without it.
    pub fn reset(&mut self, target: &Target) -> bool {
        self.change_value(|document| match target {
            Target::Input(node, input) => {
                if document.is_set(*node, input) {
                    document.reset(*node, input);
                }
                true
            }
            Target::Param(_) => false,
        })
    }

    fn mark_unsaved(&mut self, library: Gd<OneiroiLibrary>) {
        // One within a scene is saved with it.
        if in_editor() && library.is_built_in() {
            EditorInterface::singleton().mark_scene_as_unsaved();
        } else if !self.unsaved.contains(&library) {
            self.unsaved.push(library);
        }
    }

    /// The files which are not saved.
    pub fn unsaved(&self) -> Vec<String> {
        let paths = self.unsaved.iter().map(|library| library.get_path());
        paths.map(|path| path.to_string()).collect()
    }

    pub fn save(&mut self) {
        for library in std::mem::take(&mut self.unsaved) {
            let path = library.get_path();
            // Undo may have brought back what is in the file.
            if FileAccess::get_file_as_string(&path) == library.bind().text() {
                continue;
            }
            let saved = ResourceSaver::singleton().save(&library);
            if saved != godot::global::Error::OK {
                godot_error!("oneiroi: {path} was not saved: {saved:?}");
                self.unsaved.push(library);
            }
        }
    }

    /// Another graph is open now. Its nodes can have the same numbers as the ones which
    /// are shown.
    fn leave(&mut self) {
        self.show_only(None);
        self.clear();
    }

    fn clear(&mut self) {
        self.base_mut().clear_connections();
        self.links.clear();
        if let Some(values) = self.values.take() {
            self.uninspect(&values);
        }
        for (_, Shown { mut node, .. }) in std::mem::take(&mut self.shown) {
            self.base_mut().remove_child(&node);
            node.queue_free();
        }
    }

    /// Shows the graph as it is now. Only what changed is made again.
    fn sync(&mut self) {
        let Some((library, document)) = self.opened.take() else {
            return;
        };
        let mut again = false;
        let graph = document.graph();
        let gone: Vec<_> = self.shown.keys().copied().collect();
        for id in gone {
            if graph.node(id).is_none()
                && let Some(Shown { mut node, .. }) = self.shown.remove(&id)
            {
                self.base_mut().remove_child(&node);
                node.queue_free();
                again = true;
            }
        }
        for (id, node) in graph.nodes() {
            let Some(view) = document.view(id) else {
                continue;
            };
            let known = self.shown.get(&id);
            let missing = node::missing(&document, id, view);
            let same = known.is_some_and(|known| known.view == *view && known.missing == missing);
            let known = known.map(|known| (known.node.clone(), known.eye.clone()));
            let (mut shown, eye) = match known {
                Some(known) => known,
                None => {
                    let mut shown = GraphNode::new_alloc();
                    shown.set_name(&name_of(id).to_string());
                    self.base_mut().add_child(&shown);
                    let eye = self.add_eye(&shown, id, &node.kind);
                    let mut signals = shown.signals();
                    signals
                        .gui_input()
                        .connect_other(self, move |this, event| this.on_node_input(id, event));
                    (shown, eye)
                }
            };
            if !same {
                node::fill(&mut shown, &document, view, &missing, self.scale);
                again = true;
                let (node, view) = (shown.clone(), view.clone());
                self.shown.insert(
                    id,
                    Shown {
                        node,
                        eye,
                        view,
                        missing,
                    },
                );
            }
            let [x, y] = node.meta.position;
            let at = Vector2::new(x, y) * self.unit();
            if shown.get_position_offset() != at {
                shown.set_position_offset(at);
            }
        }
        let links = document.links();
        if again || links != self.links {
            self.connect_all(&links);
            self.links = links;
        }
        let gone = |values: &mut Gd<OneiroiNodeValues>| graph.node(values.bind().node()).is_none();
        if let Some(values) = self.values.take_if(gone) {
            self.uninspect(&values);
        }
        if let Some(values) = &mut self.values {
            values.bind_mut().follow(&document);
        }
        self.show_menu(&document);
        self.opened = Some((library, document));
        self.show_eyes();
        self.draw_handles_again();
    }

    /// Takes a node out of the inspector, unless that has something else by now.
    fn uninspect(&self, values: &Gd<OneiroiNodeValues>) {
        if !in_editor() {
            return;
        }
        let editor = EditorInterface::singleton();
        let inspector = editor.get_inspector();
        let inspected = inspector.and_then(|inspector| inspector.get_edited_object());
        if inspected.is_some_and(|object| object.instance_id() == values.instance_id()) {
            let inspect = editor.callable("inspect_object");
            inspect.call_deferred(&[Variant::nil()]);
        }
    }

    fn connect_all(&mut self, links: &[Link]) {
        let mut wires = Vec::new();
        for link in links {
            let (Some(from), Some(to)) = (self.shown.get(&link.from), self.shown.get(&link.to))
            else {
                continue;
            };
            let output = from.view.outputs.iter().position(|p| p.name == link.output);
            let input = to.view.inputs.iter().position(|p| p.name == link.input);
            if let (Some(output), Some(input)) = (output, input) {
                wires.push((name_of(link.from), output, name_of(link.to), input));
            }
        }
        let mut base = self.base_mut();
        base.clear_connections();
        for (from, output, to, input) in wires {
            base.connect_node(&from, output as i32, &to, input as i32);
        }
    }

    fn show_menu(&mut self, document: &Document<Nobody>) {
        if let Some(graphs) = &mut self.graphs {
            let names = document.graphs();
            let same = graphs.get_item_count() as usize == names.len()
                && (0..)
                    .zip(&names)
                    .all(|(at, name)| graphs.get_item_text(at).to_string() == *name);
            if !same {
                graphs.clear();
                for name in &names {
                    graphs.add_item(name);
                }
            }
            let current = names.iter().position(|name| name == document.current());
            graphs.select(current.map_or(-1, |at| at as i32));
        }
        if let Some(problem) = &mut self.problem {
            let text = document.problem().unwrap_or_default();
            problem.set_text(&text);
            problem.set_tooltip_text(&text);
        }
    }

    /// Pixels for a unit of the graph.
    fn unit(&self) -> Vector2 {
        SPREAD * self.scale
    }

    /// Where a point of the widget is in the graph.
    fn in_graph(&self, at: Vector2) -> Vector2 {
        (at + self.base().get_scroll_offset()) / (self.unit() * self.base().get_zoom())
    }

    /// The names of the pins Godot counts.
    fn link_of(&self, from: &StringName, output: i32, to: &StringName, input: i32) -> Option<Link> {
        let (from, to) = (id_of(from)?, id_of(to)?);
        let output = self.shown.get(&from)?.view.outputs.get(output as usize)?;
        let input = self.shown.get(&to)?.view.inputs.get(input as usize)?;
        Some(Link {
            from,
            output: output.name.clone(),
            to,
            input: input.name.clone(),
        })
    }

    fn on_connect(&mut self, from: StringName, output: i64, to: StringName, input: i64) {
        if let Some(link) = self.link_of(&from, output as i32, &to, input as i32) {
            self.change("Link nodes", |document| {
                document.connect(link.from, &link.output, link.to, &link.input)
            });
        }
    }

    fn on_disconnect(&mut self, from: StringName, output: i64, to: StringName, input: i64) {
        if let Some(link) = self.link_of(&from, output as i32, &to, input as i32) {
            self.change("Cut link", |document| {
                document.disconnect(link.from, &link.output, link.to, &link.input);
            });
        }
    }

    /// A wire was let go where nothing is, so what goes there is picked.
    fn on_pulled(&mut self, node: StringName, port: i32, at: Vector2, side: Side) {
        let Some(id) = id_of(&node) else {
            return;
        };
        let Some(shown) = self.shown.get(&id) else {
            return;
        };
        let ports = match side {
            Side::Input => &shown.view.inputs,
            Side::Output => &shown.view.outputs,
        };
        let pin = ports
            .get(port as usize)
            .map(|port| (id, port.name.clone(), side));
        self.wanted = Wanted {
            at: self.in_graph(at),
            pin,
        };
        self.pick(at);
    }

    fn on_add(&mut self) {
        let at = self.base().get_size() * 0.5;
        self.wanted = Wanted {
            at: self.in_graph(at),
            pin: None,
        };
        self.pick(at);
    }

    /// Opens the palette at a point of the widget.
    fn pick(&mut self, at: Vector2) {
        let at = self.base().get_screen_position() + at;
        let (Some((_, document)), Some(palette)) = (&self.opened, &mut self.palette) else {
            return;
        };
        palette.search.clear();
        palette.fill(document.palette());
        palette
            .popup
            .set_position(Vector2i::new(at.x as i32, at.y as i32));
        palette.popup.reset_size();
        palette.popup.popup();
        palette.search.grab_focus();
    }

    fn on_search(&mut self, _: GString) {
        if let (Some((_, document)), Some(palette)) = (&self.opened, &mut self.palette) {
            palette.fill(document.palette());
        }
    }

    fn on_picked(&mut self) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        if let Some(index) = palette.picked() {
            palette.popup.hide();
            self.add_entry(index);
        }
    }

    /// Adds entry `index` of the palette where it is wanted, and links it to the pin the
    /// wire comes from, at the first pin which takes it.
    fn add_entry(&mut self, index: usize) -> Option<NodeId> {
        let wanted = std::mem::take(&mut self.wanted);
        let kind = self.document()?.palette().get(index)?.kind.clone();
        self.change("Add node", |document| {
            let id = document.add(kind, wanted.at.to_array());
            if let Some((pin, port, side)) = wanted.pin {
                let view = document.view(id).cloned();
                let ports = view.map(|view| match side {
                    Side::Output => view.inputs,
                    Side::Input => view.outputs,
                });
                // The first which takes it.
                ports.into_iter().flatten().any(|other| match side {
                    Side::Output => document.connect(pin, &port, id, &other.name),
                    Side::Input => document.connect(id, &other.name, pin, &port),
                });
            }
            id
        })
    }

    fn on_delete(&mut self, names: Array<StringName>) {
        let nodes: Vec<_> = names
            .iter_shared()
            .filter_map(|name| id_of(&name))
            .collect();
        self.change("Delete nodes", |document| document.remove_nodes(&nodes));
    }

    /// Nodes were dragged, and are where they are let go.
    fn on_moved(&mut self) {
        let unit = self.unit();
        let Some(document) = self.document() else {
            return;
        };
        let moved: Vec<_> = self
            .shown
            .iter()
            .filter_map(|(id, shown)| {
                let [x, y] = document.graph().node(*id)?.meta.position;
                let delta = shown.node.get_position_offset() / unit - Vector2::new(x, y);
                (delta.length() > 0.01).then_some((*id, delta))
            })
            .collect();
        self.change("Move nodes", |document| {
            for (id, delta) in &moved {
                document.move_nodes(&[*id], delta.to_array());
            }
        });
    }

    fn on_selected(&mut self, node: Gd<Node>) {
        if let Some(id) = id_of(&node.get_name()) {
            self.inspect_node(id);
        }
    }

    /// Shows a node in the inspector, and its handles over the scene.
    pub(super) fn inspect_node(&mut self, id: NodeId) {
        let handles = self.document().and_then(|document| document.gizmo(id));
        // The arrows of Godot which move an instance would be among them.
        if handles.is_some_and(|gizmo| !gizmo.handles.is_empty())
            && in_editor()
            && let Some(mut picked) = EditorInterface::singleton().get_selection()
        {
            picked.clear();
        }
        if let Some(values) = self.values_of(id.raw().into())
            && in_editor()
        {
            // Later, as the inspector asks this editor for the values right away. Only the
            // inspector, or Godot would look for another plugin to edit it with.
            let inspect = EditorInterface::singleton().callable("inspect_object");
            inspect.call_deferred(&[values.to_variant(), "".to_variant(), true.to_variant()]);
        }
    }

    fn on_graph_picked(&mut self, index: i64) {
        let graphs = self.document().map(Document::graphs).unwrap_or_default();
        if let (Some(name), Some((library, _))) = (graphs.get(index as usize), &self.opened) {
            let library = library.clone();
            self.open(library, name);
        }
    }
}

#[godot_api(secondary)]
impl OneiroiGraphEditor {
    #[func]
    fn sync_later(&mut self) {
        self.sync();
    }

    /// Looks at all nodes, or at the middle of them if they are too many to read.
    #[func]
    fn center(&mut self) {
        let nodes = self
            .shown
            .values()
            .map(|shown| Rect2::new(shown.node.get_position_offset(), shown.node.get_size()));
        if let Some(all) = nodes.reduce(Rect2::merge) {
            let size = self.base().get_size();
            // The buttons are on top.
            let menu = self.base().get_menu_hbox();
            let top = menu.map_or(0.0, |menu| menu.get_size().y + 20.0 * self.scale);
            let room = Vector2::new(size.x, size.y - top) * 0.95;
            let zoom = (room / all.size).x.min((room / all.size).y);
            let zoom = zoom.clamp(FURTHEST, 1.0);
            let middle = Vector2::new(size.x, size.y + top) * 0.5;
            let mut base = self.base_mut();
            base.set_zoom(zoom);
            base.set_scroll_offset(all.center() * zoom - middle);
        }
    }
}
