use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use colors::{Picker, Picking};
use graphs::{Graphs, Panel};
use iced::advanced::Widget as _;
use iced::widget::{
    canvas, checkbox, column, container, markdown, mouse_area, pane_grid, pick_list, responsive,
    row, scrollable, shader, slider, space, stack, text_input, tooltip,
};
use iced::{Center, Element, Fill, Length, Point, Shrink, Theme, Vector};
use iced::{Subscription, Task, window};
use iced_nodegraph::{
    ColorQuad, EdgeStyle, Keymap, NodeGraph, NodeStyle, Pattern, PinDirection, PinRef,
    default_can_connect, default_edge_style, default_node_style, edge, node, node_header, pin,
};
use oneiroi_core::engine::Metrics;
use oneiroi_core::material::IMAGE;
use oneiroi_core::node::Cardinality;
use oneiroi_editor::curve_edit::CurveEdit;
use oneiroi_editor::document::{
    CurveDrawing, Document, Edit, Fields, NEW_PORT, NodeInfo, PaletteEntry, PinInfo, Side, Target,
    parse_word,
};
use oneiroi_editor::environment::{self, ENVIRONMENT_EXTENSIONS, Light, STOPS};
use oneiroi_editor::files;
use oneiroi_editor::gizmo_view::GizmoOverlay;
use oneiroi_editor::key_focus::key_focus;
use oneiroi_editor::look::{self, PinLook};
use oneiroi_editor::monitor::Monitor;
use oneiroi_editor::number_field::{Number, number_field};
use oneiroi_editor::presses::presses;
use oneiroi_editor::preview::Preview;
use oneiroi_editor::profile;
use oneiroi_editor::rows::{self, rows};
use oneiroi_editor::style;
use oneiroi_graph::{EnvironmentImage, Input, NodeId, NodeKind, Note};
use oneiroi_nodes::{curve::curve2d::INTERPOLATIONS, meta::gizmo::Move};
use oneiroi_shaders::LodColors;
use oneiroi_wgpu::images::IMAGE_EXTENSIONS;

mod colors;
mod graphs;
mod saving;
use saving::{Entry, File, Saving};

/// How the preview can colour surfaces, by what the editor calls it.
const COLORS: [(&str, LodColors); 4] = [
    ("shaded", LodColors::Shaded),
    ("detail", LodColors::Detail),
    ("meshlets", LodColors::Meshlets),
    ("facing", LodColors::Facing),
];

/// How many frames a second the preview holds by drawing coarser while something moves.
/// Without one it always draws as fine as can be seen.
const RATES: [(&str, Option<u32>); 6] = [
    ("as it comes", None),
    ("30 fps", Some(30)),
    ("60 fps", Some(60)),
    ("120 fps", Some(120)),
    ("165 fps", Some(165)),
    ("240 fps", Some(240)),
];

/// What a pane of the editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneKind {
    /// The preview of what the graph makes.
    Viewport,
    Graph,
    /// Every graph of the document.
    Graphs,
    /// The inputs of the selected node.
    Inspector,
}

impl PaneKind {
    fn title(self) -> &'static str {
        match self {
            PaneKind::Viewport => "Viewport",
            PaneKind::Graph => "Graph",
            PaneKind::Graphs => "Graphs",
            PaneKind::Inspector => "Inspector",
        }
    }
}

/// The headings of `inputs`, each once, in the order they come first.
fn sections(inputs: &[PinInfo]) -> Vec<&'static str> {
    let mut sections = Vec::new();
    for input in inputs {
        if !sections.contains(&input.section) {
            sections.push(input.section);
        }
    }
    sections
}

/// A pane popped out into a window of its own, and where it goes back.
struct Popped {
    window: window::Id,
    kind: PaneKind,
    dock: Dock,
    /// Where the window is on the screen, as far as it was told.
    at: Option<Point>,
    /// The window is being dragged by its bar, to dock it by dropping it
    /// over the main window.
    grab: Option<Grab>,
}

/// A window dragged by the bar of its pane.
#[derive(Debug, Clone, Copy, Default)]
struct Grab {
    /// Where in the window the cursor held it, once it moved.
    held: Option<Point>,
    /// Where the cursor is in the window.
    cursor: Option<Point>,
}

/// Where a window is and how large it is, on the screen. Positions are of
/// the outer corner, sizes of the inside, both in logical pixels.
///
/// Comparing a cursor in one window with another works without knowing how
/// large the title bars are: both windows have the same, so they cancel.
#[derive(Debug, Clone, Copy, Default)]
struct Placement {
    at: Option<Point>,
    size: iced::Size,
}

impl Placement {
    /// Whether `point`, in the coordinates of [`Placement::at`], is over it.
    fn contains(&self, point: Point) -> bool {
        self.at
            .is_some_and(|at| iced::Rectangle::new(at, self.size).contains(point))
    }
}

/// A pane popped out by dragging it out of the main window gets its window
/// put so that the cursor is this far into its bar.
const HELD_AT: Vector = Vector::new(60.0, 12.0);

/// Where windows are and what size, which is rare enough to always listen
/// to.
fn placement_event(
    event: iced::Event,
    _status: iced::event::Status,
    window: window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Window(window::Event::Opened { position, size, .. }) => {
            Some(Message::Placed(window, position, Some(size)))
        }
        iced::Event::Window(window::Event::Moved(position)) => {
            Some(Message::Placed(window, Some(position), None))
        }
        iced::Event::Window(window::Event::Resized(size)) => {
            Some(Message::Placed(window, None, Some(size)))
        }
        _ => None,
    }
}

/// Where the cursor goes and when the button lets go, listened to only
/// while a pane or window is dragged: a message for every move of the
/// mouse would have the whole editor viewed again for it.
fn pointer_event(
    event: iced::Event,
    _status: iced::event::Status,
    window: window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::Pointer(window, position))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::Released(window))
        }
        _ => None,
    }
}

/// Where a pane was in the grid: split off which pane, along which axis,
/// on which side and with how much of the room.
#[derive(Debug, Clone, Copy)]
struct Dock {
    /// The pane next to it, or the first of the panes next to it.
    sibling: pane_grid::Pane,
    axis: pane_grid::Axis,
    /// Whether it was left of or above the rest.
    first: bool,
    /// Its share of the room of the split.
    ratio: f32,
    /// Whether the split was the whole grid, so it goes back to an edge.
    outermost: bool,
}

/// The split `pane` is a side of: its id, axis and ratio, whether `pane`
/// is the first side, and whether the split is all of `node`.
fn parent_split(
    node: &pane_grid::Node,
    pane: pane_grid::Pane,
) -> Option<(pane_grid::Split, pane_grid::Axis, f32, bool, bool)> {
    fn find(
        node: &pane_grid::Node,
        pane: pane_grid::Pane,
        outermost: bool,
    ) -> Option<(pane_grid::Split, pane_grid::Axis, f32, bool, bool)> {
        let pane_grid::Node::Split {
            id,
            axis,
            ratio,
            a,
            b,
        } = node
        else {
            return None;
        };
        let is = |side: &pane_grid::Node| matches!(side, pane_grid::Node::Pane(p) if *p == pane);
        match (is(a), is(b)) {
            (true, _) => Some((*id, *axis, *ratio, true, outermost)),
            (_, true) => Some((*id, *axis, *ratio, false, outermost)),
            _ => find(a, pane, false).or_else(|| find(b, pane, false)),
        }
    }
    find(node, pane, true)
}

/// The viewport left, the graph in the middle and the inspector right.
fn default_panes() -> pane_grid::State<PaneKind> {
    use pane_grid::{Axis, Configuration};
    let pane = |kind| Box::new(Configuration::Pane(kind));
    pane_grid::State::with_configuration(Configuration::Split {
        axis: Axis::Vertical,
        ratio: 0.32,
        a: Box::new(Configuration::Split {
            axis: Axis::Horizontal,
            ratio: 0.68,
            a: pane(PaneKind::Viewport),
            b: pane(PaneKind::Graphs),
        }),
        b: Box::new(Configuration::Split {
            axis: Axis::Vertical,
            ratio: 0.64,
            a: pane(PaneKind::Graph),
            b: pane(PaneKind::Inspector),
        }),
    })
}

fn main() -> iced::Result {
    env_logger::init();
    // iced asks wgpu for every backend, GL among them, unless told
    // otherwise: see [`oneiroi_wgpu::instance_backends`] for why GL must
    // not be loaded.
    if std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: no other thread has been started yet.
        unsafe { std::env::set_var("WGPU_BACKEND", "vulkan,dx12,metal") };
    }

    // A daemon, for panes popped out into windows of their own.
    iced::daemon(Editor::new, Editor::update, Editor::view)
        .settings(iced::Settings {
            // Denser than iced's own 1.375, for more rows on the screen.
            line_height: iced::widget::text::LineHeight::Relative(1.3),
            ..iced::Settings::default()
        })
        .title(Editor::title)
        .theme(Editor::theme)
        .subscription(Editor::subscription)
        .run()
}

type Pin = PinRef<u32, String>;

#[derive(Debug, Clone)]
enum Message {
    Connected(Pin, Pin),
    Disconnected(Pin, Pin),
    Moved(Vector, Vec<u32>),
    Deleted(Vec<u32>),
    Selected(Vec<u32>),
    Panned(Point, f32),
    EdgesCut(Vec<String>),
    Add(PaletteEntry),
    Open(String),
    /// Something in the panel of graphs.
    Graphs(Graphs),
    Expose(u32, String),
    Export(u32, String),
    Each(u32, String),
    Display(u32),
    Edited(u32, String, String),
    Committed(u32, String),
    /// One of the choices of an input to pick from was picked.
    Chosen(u32, String, String),
    Reset(u32, String),
    Frame,
    /// How surfaces are coloured, by the name of one of [`COLORS`].
    Colors(String),
    /// Picks one of [`RATES`].
    Rate(String),
    /// Something about the file of the document.
    File(File),
    /// Takes the last step back.
    Undo,
    Redo,
    /// A mouse button was pressed, so the next edit is a step of its own.
    Pressed,
    /// Whether the inspector shows the notes of the ports to edit.
    EditNotes(bool),
    /// Shows or hides the performance monitor.
    Monitor(bool),
    NoteLabel(u32, Side, String, String),
    NoteDoc(u32, Side, String, String),
    /// What the open graph says about itself.
    GraphDoc(String),
    /// A new name typed for a parameter or an output of the graph, by the
    /// input or output node it is a port of.
    PortName(u32, String, String),
    /// The new name is done.
    PortRenamed(u32, String),
    /// A parameter or an output moves up or down among them.
    PortMoved(u32, String, isize),
    PortRemoved(u32, String),
    /// What a parameter starts at, typed in.
    ParamDefault(u32, String, String),
    ParamDefaultCommitted(u32, String),
    /// A number of an element of an input or a parameter typed in: which
    /// element, which of its numbers, and the text.
    Component(Target, usize, usize, String),
    /// A number dragged there, like [`Message::Component`].
    Dragged(Target, usize, usize, String),
    /// A field of a number is not typed into anymore.
    Left(Target, usize, usize),
    /// Folds a section of inputs, or shows them again.
    Fold(&'static str),
    /// Something in the picker of a color.
    Color(Picking),
    /// How far a long list is scrolled down.
    ListScrolled(Target, f32),
    /// Another element at the end of a list.
    AddElement(Target),
    RemoveElement(Target, usize),
    /// The points of a curve drawn at an input, moved, added or taken out.
    CurveEdited(u32, String, Vec<glam::Vec2>),
    /// How a curve drawn at an input gets from point to point.
    CurveInterpolation(u32, String, String),
    /// A curve drawn right at an input which takes one.
    DrawCurve(u32, String),
    /// Opens the dialog of the system to pick the file of an image input.
    BrowseImage(u32, String),
    /// What was picked for the image input of a node of a graph, if
    /// anything was.
    ImagePicked(String, u32, String, Option<PathBuf>),
    /// Opens the dialog of the system to pick an image of light.
    BrowseLight,
    LightPicked(Option<PathBuf>),
    /// The sky lights the preview again.
    Sky,
    /// How bright the image of light is, in stops.
    Brightness(f32),
    /// Handles of the gizmo of a node were dragged.
    GizmoDragged(u32, Vec<(usize, Move)>),
    /// A link in documentation was clicked, which leads nowhere yet.
    Link,
    /// A frame of the run `ONEIROI_PROFILE=script` asks for.
    Script,
    /// An image of a material was loaded, or its file saved again: only
    /// the preview has to be drawn again.
    ImagesChanged,
    /// The graph of a tab is edited, by the place of the tab.
    TabSelected(usize),
    TabClosed(usize),
    /// A pane was picked up, dropped somewhere or put back.
    PaneDragged(pane_grid::DragEvent),
    /// The line between two panes was dragged.
    PaneResized(pane_grid::ResizeEvent),
    /// A pane is maximized or restored.
    Maximize(pane_grid::Pane),
    /// A pane goes into a window of its own.
    PopOut(pane_grid::Pane),
    /// The pane of a window goes back into the main window.
    DockBack(window::Id),
    /// A window was closed: the main one ends the editor, the one of a
    /// pane docks it back.
    WindowClosed(window::Id),
    /// A window opened, moved or was resized: where it is now, its size.
    Placed(window::Id, Option<Point>, Option<iced::Size>),
    /// The cursor moved in a window, while something is dragged.
    Pointer(window::Id, Point),
    /// The left button let go in a window, while something is dragged.
    Released(window::Id),
    /// The bar of a popped out pane was pressed, to drag its window.
    Grab(window::Id),
}

impl Message {
    /// What it edits, if more messages like it are the same step to take
    /// back.
    fn edit(&self) -> Option<Edit> {
        Some(match self {
            Self::Moved(_, nodes) => Edit::Moved(nodes.iter().copied().map(NodeId::from).collect()),
            Self::Connected(..) | Self::Disconnected(..) | Self::EdgesCut(..) => Edit::Links,
            Self::Component(target, element, component, _)
            | Self::Dragged(target, element, component, _) => {
                Edit::Component(target.clone(), *element, *component)
            }
            Self::Color(message) => return message.edit(),
            Self::CurveEdited(node, input, _) => Edit::Curve((*node).into(), input.clone()),
            Self::GizmoDragged(node, _) => Edit::Gizmo((*node).into()),
            Self::NoteLabel(node, side, port, _) | Self::NoteDoc(node, side, port, _) => {
                Edit::Note((*node).into(), *side, port.clone())
            }
            Self::GraphDoc(_) => Edit::About,
            Self::Brightness(_) => Edit::Light,
            _ => return None,
        })
    }
}

/// Ctrl+Z takes the last step back, Ctrl+Shift+Z and Ctrl+Y make it again. A
/// field which is typed into has keys of its own for its text. Ctrl+N, O and S
/// are about the file, wherever the keys go.
fn key_event(
    event: iced::Event,
    status: iced::event::Status,
    _window: window::Id,
) -> Option<Message> {
    use iced::keyboard::{Event, Key, key::Named};
    let iced::Event::Keyboard(Event::KeyPressed {
        key,
        modifiers,
        repeat,
        ..
    }) = event
    else {
        return None;
    };
    let key = match key.as_ref() {
        Key::Named(Named::Escape) => return Some(Message::Graphs(Graphs::Keep)),
        Key::Character(key) => key,
        _ => return None,
    };
    if !modifiers.command() || modifiers.alt() {
        return None;
    }
    let free = status == iced::event::Status::Ignored;
    match (key.to_lowercase().as_str(), modifiers.shift()) {
        ("z", false) if free => Some(Message::Undo),
        ("z", true) | ("y", false) if free => Some(Message::Redo),
        // Held down, they would ask again and again.
        ("n", false) if !repeat => Some(Message::File(File::New)),
        ("o", false) if !repeat => Some(Message::File(File::Browse)),
        ("s", false) if !repeat => Some(Message::File(File::Save)),
        ("s", true) if !repeat => Some(Message::File(File::SaveAs)),
        _ => None,
    }
}

/// The file the editor was started with, if it was.
fn asked_file() -> Option<PathBuf> {
    let file = std::env::args_os().nth(1).filter(|_| !cfg!(test))?;
    std::path::absolute(file).ok()
}

/// A graph open in a tab, and where its tab left off.
struct Tab {
    graph: String,
    /// Pan and zoom of the graph.
    camera: (Point, f32),
    selected: Vec<NodeId>,
}

impl Tab {
    fn new(graph: String) -> Self {
        Self {
            graph,
            camera: (Point::ORIGIN, 1.0),
            selected: Vec::new(),
        }
    }
}

struct Editor {
    document: Document,
    /// The graphs open, in the order of their tabs. There is always one.
    tabs: Vec<Tab>,
    /// Which of [`Editor::tabs`] is the one edited.
    tab: usize,
    /// The window with the toolbar, closing it ends the editor.
    main: window::Id,
    /// How the main window is split into panes.
    panes: pane_grid::State<PaneKind>,
    /// The panes in windows of their own.
    popped: Vec<Popped>,
    /// Where the main window is.
    placement: Placement,
    /// A pane of the grid is being dragged, and where the cursor is in the
    /// main window once it moved.
    picked: Option<(pane_grid::Pane, Option<Point>)>,
    /// What is typed into an input and not committed yet.
    edits: HashMap<(NodeId, String), String>,
    /// What is typed into a number of an element, by its target, element
    /// and component. It is kept while it is typed, even when it is
    /// already set, so a number can be typed as `1.` on the way to `1.5`.
    typing: HashMap<(Target, usize, usize), String>,
    /// The sections of inputs which are folded, in every node which has them.
    folded: HashSet<&'static str>,
    /// The picker of a color which is open.
    picker: Option<Picker>,
    /// How far the lists of numbers are scrolled down, the long ones.
    scrolled: HashMap<Target, f32>,
    /// Counts up to aim the preview at the mesh again.
    frame: u64,
    /// What the last save, load or edit had to say.
    note: Option<String>,
    colors: LodColors,
    /// How many frames a second the preview holds, one of [`RATES`].
    rate: Option<u32>,
    edit_notes: bool,
    /// Whether the performance monitor is shown over the preview.
    monitor: bool,
    /// The documentation shown in tooltips, parsed, by its markdown. Made
    /// anew after every update, since a view can only borrow it.
    docs: HashMap<String, markdown::Content>,
    /// What is typed into the panel of graphs.
    panel: Panel,
    /// The file it is saved in, and what is kept beside it.
    saving: Saving,
    /// The folder the last file was picked in.
    folder: Option<PathBuf>,
    /// How far the run of `ONEIROI_PROFILE=script` got.
    script: Script,
}

#[derive(Default)]
struct Script {
    step: u32,
    since: Option<std::time::Instant>,
    /// When the current phase began.
    phase: Option<std::time::Instant>,
    orbit: Option<(f32, f32)>,
    /// The node, handle and where the handle started, of the gizmo the run
    /// drags to edit the graph.
    edit: Option<(u32, usize, [f32; 3])>,
}

/// Saves a screenshot of the window as `profile-<name>.png` where the
/// editor runs.
fn save_screenshot(window: window::Id, name: &'static str) -> Task<Message> {
    window::screenshot(window).map(move |shot| {
        let path = format!("profile-{name}.png");
        let saved = std::fs::File::create(&path)
            .map_err(|e| e.to_string())
            .and_then(|file| {
                let mut encoder = png::Encoder::new(
                    std::io::BufWriter::new(file),
                    shot.size.width,
                    shot.size.height,
                );
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
                writer
                    .write_image_data(&shot.rgba)
                    .map_err(|e| e.to_string())
            });
        profile::mark(match saved {
            Ok(()) => format!("screenshot saved: {path}"),
            Err(error) => format!("screenshot {path} failed: {error}"),
        });
        Message::Link
    })
}

/// What the looks of pins and links say.
fn legend<'a>() -> Element<'a, Message> {
    style::cut(style::hint(
        "●  one     [●]  a list     {●}  a list of lists     filled: exactly this type     ring: any type of a trait     dotted link: references realized",
    ))
    ._boxed()
}

/// To move `port` of `node` up and down, and take it away.
fn order<'a>(node: u32, port: &str) -> Element<'a, Message> {
    row![
        style::action("up", Message::PortMoved(node, port.to_string(), -1)),
        style::action("down", Message::PortMoved(node, port.to_string(), 1)),
        style::action("remove", Message::PortRemoved(node, port.to_string())),
    ]
    .spacing(style::GAP)
    ._boxed()
}

/// The pins of a node are named after its ports. An input and an output
/// may share a name, so they get told apart.
fn input_pin(name: &str) -> String {
    format!("in:{name}")
}

fn output_pin(name: &str) -> String {
    format!("out:{name}")
}

/// Sorts the two ends of a link into `(node, output)` and `(node, input)`.
fn ends(a: &Pin, b: &Pin) -> Option<((NodeId, String), (NodeId, String))> {
    let output = |pin: &Pin| {
        Some((
            pin.node_id.into(),
            pin.pin_id.strip_prefix("out:")?.to_owned(),
        ))
    };
    let input = |pin: &Pin| {
        Some((
            pin.node_id.into(),
            pin.pin_id.strip_prefix("in:")?.to_owned(),
        ))
    };
    output(a).zip(input(b)).or_else(|| output(b).zip(input(a)))
}

/// What the tooltip of a node title says, as markdown.
fn node_tip(title: &str, doc: &str) -> String {
    match doc.trim().is_empty() {
        true => format!("**{title}**"),
        false => format!("**{title}**\n\n{}", doc.trim()),
    }
}

impl Editor {
    fn new() -> (Self, Task<Message>) {
        let (main, open) = window::open(window::Settings {
            size: iced::Size::new(1280.0, 720.0),
            // Asks about unsaved work first.
            exit_on_close_request: false,
            ..window::Settings::default()
        });
        let mut document = Document::example();
        document.set_environment(environment::asked());
        let mut editor = Self {
            tabs: Vec::new(),
            tab: 0,
            document,
            main,
            panes: default_panes(),
            popped: Vec::new(),
            placement: Placement {
                at: None,
                size: iced::Size::new(1280.0, 720.0),
            },
            picked: None,
            edits: HashMap::new(),
            typing: HashMap::new(),
            folded: HashSet::new(),
            picker: None,
            scrolled: HashMap::new(),
            frame: 0,
            note: None,
            colors: LodColors::Shaded,
            rate: None,
            edit_notes: false,
            monitor: true,
            docs: HashMap::new(),
            panel: Panel::default(),
            saving: Saving::of_the_user(profile::scripted()),
            folder: None,
            script: Script::default(),
        }
        .with_tabs();
        editor.document.read_from(editor.saving.folder());
        if let Some(file) = asked_file() {
            editor.open_file(&file);
        }
        editor.parse_docs();
        (editor, open.discard())
    }

    /// One tab, of the graph which is open.
    fn with_tabs(mut self) -> Self {
        self.reset_tabs();
        self
    }

    fn reset_tabs(&mut self) {
        self.tabs = vec![Tab::new(self.document.current().to_string())];
        self.tab = 0;
    }

    fn active(&self) -> &Tab {
        &self.tabs[self.tab]
    }

    fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.tab]
    }

    /// Parses the documentation of what came onto the screen, and forgets that of
    /// what left it.
    fn parse_docs(&mut self) {
        let mut shown = std::collections::HashSet::new();
        for (id, _) in self.document.graph().nodes() {
            let Some(info) = self.document.info(id) else {
                continue;
            };
            shown.insert(node_tip(&info.title, &info.doc));
            // The same tips as the graph shows, or they are never found.
            for port in &info.inputs {
                shown.insert(self.document.input_tip(port));
            }
            for port in &info.outputs {
                shown.insert(self.document.port_tip(port));
            }
        }
        self.docs.retain(|doc, _| shown.contains(doc));
        for doc in shown {
            self.docs
                .entry(doc)
                .or_insert_with_key(|doc| markdown::Content::parse(doc));
        }
    }

    /// What the preview or the last edit has to say, on one line so the
    /// toolbar, and the graph under it, keep their height whatever it
    /// says. A message too long for it is cut, and shown whole on hover.
    fn message(&self, message: Option<String>) -> Element<'_, Message> {
        let Some(message) = message else {
            return space::horizontal()._boxed();
        };
        let line = container(style::cut(style::body(message.clone())).color(style::WARNING))
            .width(Fill)
            .clip(true);
        let tip = self.tip(move || message.clone());
        tooltip(line, tip)
            .position(tooltip::Position::Bottom)
            .into()
    }

    /// `doc` rendered, in a box to float over the graph. Both are only made once it is shown:
    /// there is one for every pin of the graph, and one at most is seen.
    fn tip<'a>(&'a self, doc: impl Fn() -> String + 'a) -> Element<'a, Message> {
        responsive(move |_| self.tip_box(&doc()))
            .width(Shrink)
            .height(Shrink)
            ._boxed()
    }

    fn tip_box(&self, doc: &str) -> Element<'_, Message> {
        let content: Element<'_, Message> = match self.docs.get(doc) {
            Some(content) => markdown::view(
                content.items(),
                markdown::Settings::with_text_size(style::BODY),
                style::theme(),
            )
            ._map(|_| Message::Link)
            ._boxed(),
            None => style::body(doc.to_string())._boxed(),
        };
        style::floating(content).width(320)._boxed()
    }

    fn theme(&self, _window: window::Id) -> Theme {
        style::theme()
    }

    fn title(&self, window: window::Id) -> String {
        match self.popped.iter().find(|popped| popped.window == window) {
            Some(popped) => format!("Oneiroi · {}", popped.kind.title()),
            None => format!("{} · Oneiroi", self.file_name()),
        }
    }

    /// Takes `pane` out of the grid into a window of its own. The last
    /// pane stays, so the main window always shows one.
    fn pop_out(&mut self, pane: pane_grid::Pane, at: Option<Point>) -> Task<Message> {
        let Some((_, axis, ratio, first, outermost)) = parent_split(self.panes.layout(), pane)
        else {
            return Task::none();
        };
        let Some((kind, sibling)) = self.panes.close(pane) else {
            return Task::none();
        };
        let (window, open) = window::open(window::Settings {
            size: match kind {
                PaneKind::Viewport => iced::Size::new(640.0, 560.0),
                PaneKind::Graph => iced::Size::new(960.0, 640.0),
                PaneKind::Inspector => iced::Size::new(420.0, 640.0),
                PaneKind::Graphs => iced::Size::new(320.0, 480.0),
            },
            position: match at {
                Some(at) => window::Position::Specific(at),
                None => window::Position::Default,
            },
            ..window::Settings::default()
        });
        let dock = Dock {
            sibling,
            axis,
            first,
            ratio: if first { ratio } else { 1.0 - ratio },
            outermost,
        };
        self.popped.push(Popped {
            window,
            kind,
            dock,
            at,
            grab: None,
        });
        open.discard()
    }

    /// Asks for a file with the dialog of the system, over the window the
    /// pane of `kind` is in. It starts in the folder of the file kept as
    /// `current`, or else where the last one was picked. The editor goes
    /// on while it is open.
    fn pick_file(
        &self,
        kind: PaneKind,
        name: &'static str,
        extensions: &'static [&'static str],
        current: Option<&str>,
    ) -> Task<Option<PathBuf>> {
        self.pick(kind, name, extensions, current, |dialog| dialog.pick_file())
    }

    /// Like [`Editor::pick_file`], with the kind of dialog `open` makes of it.
    fn pick<F>(
        &self,
        kind: PaneKind,
        name: &'static str,
        extensions: &'static [&'static str],
        current: Option<&str>,
        open: impl FnOnce(rfd::AsyncFileDialog) -> F + Send + 'static,
    ) -> Task<Option<PathBuf>>
    where
        F: Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    {
        let popped = self.popped.iter().find(|popped| popped.kind == kind);
        let window = popped.map_or(self.main, |popped| popped.window);
        let folder = current
            .and_then(|current| files::folder_of(current, self.saving.folder()))
            .or_else(|| self.folder.clone())
            .unwrap_or_else(|| self.saving.folder().to_path_buf());
        window::run(window, move |window| {
            open(
                rfd::AsyncFileDialog::new()
                    .add_filter(name, extensions)
                    .set_directory(folder)
                    .set_parent(&window),
            )
        })
        .then(Task::future)
        .map(|file| file.map(|file| file.path().to_path_buf()))
    }

    /// How a file which was picked is kept.
    fn picked_file(&mut self, file: &Path) -> String {
        self.folder = file.parent().map(Path::to_path_buf);
        files::stored_path(file, self.saving.folder())
    }

    fn placed(&mut self, window: window::Id, at: Option<Point>, size: Option<iced::Size>) {
        if window == self.main {
            self.placement.at = at.or(self.placement.at);
            self.placement.size = size.unwrap_or(self.placement.size);
        } else if let Some(popped) = self.popped.iter_mut().find(|p| p.window == window) {
            popped.at = at.or(popped.at);
        }
    }

    /// Follows the cursor while a pane is dragged in the main window, or a
    /// popped out pane drags its window along.
    fn pointer(&mut self, window: window::Id, cursor: Point) -> Task<Message> {
        if window == self.main {
            if let Some((_, at)) = &mut self.picked {
                *at = Some(cursor);
            }
            return Task::none();
        }
        let Some(popped) = self.popped.iter_mut().find(|p| p.window == window) else {
            return Task::none();
        };
        let Some(grab) = &mut popped.grab else {
            return Task::none();
        };
        grab.cursor = Some(cursor);
        let held = *grab.held.get_or_insert(cursor);
        // The window goes along so the cursor holds it where it took it.
        match popped.at {
            Some(at) if cursor != held => {
                let to = at + (cursor - held);
                popped.at = Some(to);
                grab.cursor = Some(held);
                window::move_to(window, to)
            }
            _ => Task::none(),
        }
    }

    /// A pane of the grid let go outside of the main window goes into a
    /// window of its own, there.
    ///
    /// The grid says so itself only while it still knows where the cursor
    /// is, which it may not outside of the window (on X11 it does not), so
    /// the left button letting go says so as well, whichever comes first.
    fn let_go(&mut self) -> Task<Message> {
        let Some((pane, Some(cursor))) = self.picked.take() else {
            return Task::none();
        };
        if iced::Rectangle::with_size(self.placement.size).contains(cursor) {
            return Task::none();
        }
        let at = self
            .placement
            .at
            .map(|at| at + (cursor - HELD_AT - Point::ORIGIN));
        self.pop_out(pane, at)
    }

    /// A popped out window let go over the main window docks back.
    fn released(&mut self, window: window::Id) -> Task<Message> {
        if window == self.main {
            return self.let_go();
        }
        let Some(popped) = self.popped.iter_mut().find(|p| p.window == window) else {
            return Task::none();
        };
        let Some(grab) = popped.grab.take() else {
            return Task::none();
        };
        let at = popped.at;
        match self.docking(at, grab) {
            true => window::close(window),
            false => Task::none(),
        }
    }

    /// Whether a window at `at`, held by `grab`, would dock if let go now:
    /// the cursor is over the main window.
    fn docking(&self, at: Option<Point>, grab: Grab) -> bool {
        at.zip(grab.cursor)
            .is_some_and(|(at, cursor)| self.placement.contains(at + (cursor - Point::ORIGIN)))
    }

    /// The pane which docks if let go now, to show it over the main window.
    fn dock_hint(&self) -> Option<PaneKind> {
        self.popped.iter().find_map(|popped| {
            let grab = popped.grab?;
            self.docking(popped.at, grab).then_some(popped.kind)
        })
    }

    /// Puts the pane of `window` back where it was in the grid, as near as
    /// the grid still allows.
    fn dock(&mut self, window: window::Id) {
        let Some(index) = self
            .popped
            .iter()
            .position(|popped| popped.window == window)
        else {
            return;
        };
        let Popped { kind, dock, .. } = self.popped.remove(index);
        // Next to the pane it was split off, if that is still there, or
        // else next to any: the grid always keeps one.
        let any = self.panes.iter().next().map(|(pane, _)| *pane);
        let Some(sibling) = self.panes.get(dock.sibling).map(|_| dock.sibling).or(any) else {
            return;
        };
        let Some((pane, _)) = self.panes.split(dock.axis, sibling, kind) else {
            return;
        };
        match (dock.outermost, dock.first) {
            (true, first) => self.panes.move_to_edge(
                pane,
                match (dock.axis, first) {
                    (pane_grid::Axis::Vertical, true) => pane_grid::Edge::Left,
                    (pane_grid::Axis::Vertical, false) => pane_grid::Edge::Right,
                    (pane_grid::Axis::Horizontal, true) => pane_grid::Edge::Top,
                    (pane_grid::Axis::Horizontal, false) => pane_grid::Edge::Bottom,
                },
            ),
            (false, true) => self.panes.swap(pane, sibling),
            (false, false) => {}
        }
        if let Some((split, _, _, first, _)) = parent_split(self.panes.layout(), pane) {
            self.panes
                .resize(split, if first { dock.ratio } else { 1.0 - dock.ratio });
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let name = match &message {
            Message::Panned(..) => "update Panned",
            Message::Moved(..) => "update Moved",
            Message::GizmoDragged(..) => "update GizmoDragged",
            Message::Open(..) => "update Open",
            Message::Script => "update Script",
            _ => "update other",
        };
        let _span = profile::span(name);
        // What is asked about unsaved work covers the mouse, not the keys.
        if self.saving.is_asking()
            && matches!(
                message,
                Message::Undo
                    | Message::Redo
                    | Message::Deleted(..)
                    | Message::File(File::Save | File::New | File::Browse | File::SaveAs)
            )
        {
            return Task::none();
        }
        match message {
            Message::File(message) => {
                let task = self.file(message);
                self.parse_docs();
                return task;
            }
            Message::Script => return self.script(),
            Message::ImagesChanged => return Task::none(),
            Message::Pressed => {
                self.document.settle();
                return Task::none();
            }
            Message::PopOut(pane) => return self.pop_out(pane, None),
            Message::BrowseImage(node, input) => {
                let current = self.document.input_text(node.into(), &input);
                let current = current.map(|(path, _)| path);
                let graph = self.document.current().to_string();
                return self
                    .pick_file(
                        PaneKind::Inspector,
                        "Images",
                        &IMAGE_EXTENSIONS,
                        current.as_deref(),
                    )
                    .map(move |file| {
                        Message::ImagePicked(graph.clone(), node, input.clone(), file)
                    });
            }
            Message::Graphs(Graphs::Rename(name)) => return self.rename(name),
            Message::Fold(section) => {
                if !self.folded.remove(section) {
                    self.folded.insert(section);
                }
                return Task::none();
            }
            Message::ListScrolled(target, offset) => {
                self.scrolled.insert(target, offset);
                return Task::none();
            }
            Message::Graphs(Graphs::Scrolled(offset)) => {
                self.scrolled(offset);
                return Task::none();
            }
            Message::BrowseLight => {
                let current = self.document.environment().map(|image| image.path.as_str());
                return self
                    .pick_file(
                        PaneKind::Viewport,
                        "Images of light",
                        &ENVIRONMENT_EXTENSIONS,
                        current,
                    )
                    .map(Message::LightPicked);
            }
            Message::PaneDragged(pane_grid::DragEvent::Picked { pane }) => {
                self.picked = Some((pane, None));
                return Task::none();
            }
            Message::PaneDragged(pane_grid::DragEvent::Canceled { .. }) => {
                return self.let_go();
            }
            Message::Placed(window, at, size) => {
                self.placed(window, at, size);
                return Task::none();
            }
            Message::Pointer(window, cursor) => return self.pointer(window, cursor),
            Message::Released(window) => return self.released(window),
            Message::Grab(window) => {
                if let Some(popped) = self.popped.iter_mut().find(|p| p.window == window) {
                    popped.grab = Some(Grab::default());
                }
                return Task::none();
            }
            Message::DockBack(window) => return window::close(window),
            Message::WindowClosed(window) if window == self.main => return iced::exit(),
            Message::WindowClosed(window) => {
                self.dock(window);
                return Task::none();
            }
            _ => {}
        }
        // Panning, moving and selecting nodes and what the preview looks
        // like change nothing the tooltips say: they come in at the rate of
        // the mouse, and parsing every tooltip again for each would cost
        // more than the rest of the frame.
        let docs_change = !matches!(
            message,
            Message::Panned(..)
                | Message::Moved(..)
                | Message::Selected(..)
                | Message::Edited(..)
                | Message::Left(..)
                | Message::Color(..)
                | Message::Graphs(Graphs::Search(..) | Graphs::Typed(..) | Graphs::Keep)
                | Message::Frame
                | Message::Colors(..)
                | Message::Rate(..)
                | Message::GizmoDragged(..)
                | Message::LightPicked(..)
                | Message::Sky
                | Message::Brightness(..)
                | Message::Link
                | Message::PaneDragged(..)
                | Message::PaneResized(..)
                | Message::Maximize(..)
                | Message::PopOut(..)
                | Message::DockBack(..)
                | Message::WindowClosed(..)
        );
        {
            let _span = profile::span("update.on");
            self.document.begin(message.edit());
            self.on(message);
            self.document.end();
        }
        if docs_change {
            let _span = profile::span("update.parse_docs");
            self.parse_docs();
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let base = match profile::scripted() {
            true => Subscription::batch([
                window::frames().map(|_| Message::Script),
                window::close_events().map(Message::WindowClosed),
            ]),
            false => window::close_events().map(Message::WindowClosed),
        };
        let dragging = self.picked.is_some() || self.popped.iter().any(|p| p.grab.is_some());
        Subscription::batch([
            base,
            Subscription::run(oneiroi_editor::textures::changed).map(|()| Message::ImagesChanged),
            iced::event::listen_with(placement_event),
            iced::event::listen_with(key_event),
            self.saving_events(),
            match dragging {
                true => iced::event::listen_with(pointer_event),
                false => Subscription::none(),
            },
        ])
    }

    /// One frame of the scripted run: settle, open a graph
    /// (`ONEIROI_PROFILE_GRAPH`, the fence if unset) and wait until it is
    /// drawn, pan, zoom, drag a node, edit the graph with a gizmo, orbit
    /// the preview close up, quit.
    /// Screenshots are saved of the whole graph and of the close up.
    fn script(&mut self) -> Task<Message> {
        use std::time::Instant;
        const PAN: u32 = 240;
        const ZOOM: u32 = 120;
        const DRAG: u32 = 120;
        const EDIT: u32 = 120;
        const ORBIT: u32 = 360;
        /// Frames to wait before a screenshot, for the preview to settle.
        const HOLD: u32 = 60;
        let graph = std::env::var("ONEIROI_PROFILE_GRAPH").unwrap_or_else(|_| "fence".into());
        let script = &mut self.script;
        let since = *script.since.get_or_insert_with(Instant::now);
        script.step += 1;
        let step = script.step;
        let elapsed = since.elapsed();
        // The steps where each phase ends.
        let opened = 2;
        let held = opened + HOLD;
        let panned = held + 1 + PAN;
        let zoomed = panned + 1 + ZOOM;
        let dragged = zoomed + 1 + DRAG;
        let edited = dragged + 1 + EDIT;
        let close = edited + 1 + HOLD;
        let orbited = close + 1 + ORBIT;
        let mut report = |title: &str| {
            profile::report(title);
            self.script.phase = Some(Instant::now());
        };
        match step {
            // Startup: whatever compiles in the background gets two seconds.
            _ if elapsed < Duration::from_secs(2) => {
                self.script.step = 0;
                Task::none()
            }
            1 => {
                report("startup");
                profile::mark(format!("script: open {graph}"));
                let open = self.update(Message::Open(graph.clone()));
                if self.document.current() != graph {
                    profile::mark(format!("script: there is no graph {graph}"));
                    return iced::exit();
                }
                open
            }
            2 => {
                // Until the preview drew it, or twenty seconds.
                let drawn = self.document.session().lock().unwrap().drawn_with.is_some();
                if !drawn && elapsed < Duration::from_secs(22) {
                    self.script.step = 1;
                } else {
                    profile::mark(format!("script: {graph} drawn = {drawn}"));
                    report("open");
                }
                Task::none()
            }
            step if step < held => Task::none(),
            step if step == held => {
                report("settle");
                save_screenshot(self.main, "overview")
            }
            step if step < panned => {
                let (position, zoom) = self.active().camera;
                self.update(Message::Panned(
                    Point::new(position.x + 2.0, position.y + 1.0),
                    zoom,
                ))
            }
            step if step == panned => {
                report("pan");
                Task::none()
            }
            step if step < zoomed => {
                let (position, zoom) = self.active().camera;
                let zoom = if step < panned + 1 + ZOOM / 2 {
                    zoom * 0.99
                } else {
                    zoom / 0.99
                };
                self.update(Message::Panned(position, zoom))
            }
            step if step == zoomed => {
                report("zoom");
                Task::none()
            }
            step if step < dragged => {
                let first = self.document.graph().nodes().next().map(|(id, _)| id.raw());
                match first {
                    Some(node) => self.update(Message::Moved(Vector::new(1.0, 0.5), vec![node])),
                    None => Task::none(),
                }
            }
            step if step == dragged => {
                report("drag a node");
                // The first gizmo with a handle, its node selected as if
                // it was clicked.
                let found = self.document.graph().nodes().find_map(|(id, _)| {
                    let gizmo = self.document.gizmo(id)?;
                    Some((id.raw(), gizmo.handles.first()?.at))
                });
                match found {
                    Some((node, at)) => {
                        profile::mark(format!("script: edit the gizmo of node {node}"));
                        self.script.edit = Some((node, 0, at));
                        self.update(Message::Selected(vec![node]))
                    }
                    None => {
                        profile::mark("script: there is no gizmo to edit");
                        Task::none()
                    }
                }
            }
            step if step < edited => {
                let Some((node, handle, at)) = self.script.edit else {
                    return Task::none();
                };
                // Back and forth along x by up to a tenth of a unit.
                let turned = (step - dragged) as f32 / EDIT as f32 * std::f32::consts::TAU;
                let to = [at[0] + 0.1 * turned.sin(), at[1], at[2]];
                self.update(Message::GizmoDragged(node, vec![(handle, Move::To(to))]))
            }
            step if step == edited => {
                report("edit with a gizmo");
                // Close up, at a third of the distance.
                self.script.orbit = Some((0.0, 0.65));
                Task::none()
            }
            step if step < close => Task::none(),
            step if step == close => {
                report("settle close up");
                save_screenshot(self.main, "close")
            }
            step if step < orbited => {
                let turned = (step - close) as f32 / ORBIT as f32 * std::f32::consts::TAU;
                self.script.orbit = Some((turned, 0.65));
                Task::none()
            }
            _ => {
                report("orbit close up");
                iced::exit()
            }
        }
    }

    fn on(&mut self, message: Message) {
        self.note = None;
        match message {
            Message::Connected(a, b) => {
                if let Some(((from, output), (to, input))) = ends(&a, &b) {
                    self.document.connect(from, &output, to, &input);
                }
            }
            Message::Disconnected(a, b) => {
                if let Some(((from, output), (to, input))) = ends(&a, &b) {
                    self.document.disconnect(from, &output, to, &input);
                }
            }
            Message::Moved(delta, nodes) => {
                let nodes: Vec<_> = nodes.into_iter().map(NodeId::from).collect();
                self.document.move_nodes(&nodes, [delta.x, delta.y]);
            }
            Message::Deleted(nodes) => {
                let nodes: Vec<_> = nodes.into_iter().map(NodeId::from).collect();
                self.document.remove_nodes(&nodes);
                self.active_mut()
                    .selected
                    .retain(|node| !nodes.contains(node));
            }
            Message::Selected(nodes) => {
                self.active_mut().selected = nodes.into_iter().map(NodeId::from).collect();
                self.typing.clear();
            }
            Message::Panned(position, zoom) => self.active_mut().camera = (position, zoom),
            Message::EdgesCut(edges) => {
                self.typing.clear();
                for edge in edges {
                    if let Some((node, input)) = edge.split_once(':')
                        && let Ok(node) = node.parse::<u32>()
                    {
                        self.document.reset(node.into(), input);
                    }
                }
            }
            Message::Add(entry) => {
                // Roughly the middle of what is visible of the graph.
                let (pan, zoom) = self.active().camera;
                let position = [300.0 / zoom - pan.x, 200.0 / zoom - pan.y];
                let node = self.document.add(entry.kind, position);
                self.active_mut().selected = vec![node];
            }
            Message::Open(name) => {
                let tab = self.tabs.iter().position(|tab| tab.graph == name);
                match tab {
                    Some(tab) => self.select_tab(tab),
                    None if self.document.open(&name) => {
                        self.tabs.push(Tab::new(name));
                        self.select_tab(self.tabs.len() - 1);
                    }
                    None => {}
                }
            }
            Message::Graphs(message) => self.graphs(message),
            Message::TabSelected(tab) => self.select_tab(tab),
            Message::TabClosed(tab) => {
                // The last tab stays: there is always a graph to edit.
                if tab < self.tabs.len() && self.tabs.len() > 1 {
                    self.tabs.remove(tab);
                    match tab.cmp(&self.tab) {
                        // The tabs after it moved one down, the active
                        // one among them.
                        std::cmp::Ordering::Less => self.tab -= 1,
                        // The next one takes its place, or the one before
                        // if it was the last.
                        std::cmp::Ordering::Equal => {
                            self.tab = tab.min(self.tabs.len() - 1);
                            self.edit_active();
                        }
                        std::cmp::Ordering::Greater => {}
                    }
                }
            }
            Message::Expose(node, input) => {
                self.edits.remove(&(node.into(), input.clone()));
                self.forget(&Target::Input(node.into(), input.clone()));
                self.document.toggle_exposed(node.into(), &input);
            }
            Message::Export(node, output) => {
                self.document.toggle_output(node.into(), &output);
            }
            Message::Each(node, input) => {
                self.forget(&Target::Input(node.into(), input.clone()));
                self.document.toggle_each(node.into(), &input);
            }
            Message::Display(node) => {
                // Another node is another thing to look at, which can be
                // anywhere and of any size. Edits leave the camera alone.
                if self.document.graph().display != Some(node.into()) {
                    self.document.set_display(Some(node.into()));
                    self.frame += 1;
                }
            }
            Message::Edited(node, input, text) => {
                self.edits.insert((node.into(), input), text);
            }
            Message::Committed(node, input) => {
                let key = (NodeId::from(node), input);
                if let Some(text) = self.edits.remove(&key)
                    && !self.document.set_input(key.0, &key.1, &text)
                {
                    self.note = Some(format!("`{text}` is not a value for `{}`", key.1));
                }
            }
            Message::Chosen(node, input, choice) => {
                self.edits.remove(&(node.into(), input.clone()));
                self.document.choose(node.into(), &input, &choice);
            }
            Message::Reset(node, input) => {
                self.edits.remove(&(node.into(), input.clone()));
                self.forget(&Target::Input(node.into(), input.clone()));
                self.document.reset(node.into(), &input);
            }
            Message::Frame => self.frame += 1,
            Message::Colors(name) => {
                if let Some((_, colors)) = COLORS.iter().find(|(known, _)| *known == name) {
                    self.colors = *colors;
                }
            }
            Message::Rate(name) => {
                if let Some((_, rate)) = RATES.iter().find(|(known, _)| *known == name) {
                    self.rate = *rate;
                }
            }
            Message::Undo => {
                let graphs = self.document.graphs();
                if self.document.undo() {
                    self.went_to_step(&graphs);
                }
            }
            Message::Redo => {
                let graphs = self.document.graphs();
                if self.document.redo() {
                    self.went_to_step(&graphs);
                }
            }
            Message::EditNotes(edit) => self.edit_notes = edit,
            Message::Monitor(shown) => self.monitor = shown,
            Message::PaneDragged(pane_grid::DragEvent::Dropped { pane, target }) => {
                self.picked = None;
                self.panes.drop(pane, target);
            }
            Message::PaneResized(pane_grid::ResizeEvent { split, ratio }) => {
                self.panes.resize(split, ratio);
            }
            Message::Maximize(pane) => match self.panes.maximized() {
                Some(_) => self.panes.restore(),
                None => self.panes.maximize(pane),
            },
            Message::NoteLabel(node, side, port, label) => {
                let note = self.document.note(node.into(), side, &port);
                let note = Note {
                    label: Some(label),
                    ..note
                };
                self.document.set_note(node.into(), side, &port, note);
            }
            Message::NoteDoc(node, side, port, doc) => {
                let note = self.document.note(node.into(), side, &port);
                let note = Note {
                    doc: Some(doc),
                    ..note
                };
                self.document.set_note(node.into(), side, &port, note);
            }
            Message::GraphDoc(doc) => {
                let mut about = self.document.about().clone();
                about.doc = Some(doc).filter(|doc| !doc.trim().is_empty());
                self.document.set_about(about);
            }
            Message::PortName(node, port, name) => {
                self.edits
                    .insert((node.into(), format!("name:{port}")), name);
            }
            Message::PortRenamed(node, port) => {
                let node = NodeId::from(node);
                if let Some(name) = self.edits.remove(&(node, format!("name:{port}"))) {
                    let renamed = match self.kind(node) {
                        Some(NodeKind::Input) => self.document.rename_param(&port, &name),
                        _ => self.document.rename_output(&port, &name),
                    };
                    if !renamed {
                        self.note = Some(format!("`{name}` is taken or no name"));
                    }
                }
            }
            Message::PortMoved(node, port, by) => match self.kind(node.into()) {
                Some(NodeKind::Input) => self.document.move_param(&port, by),
                Some(NodeKind::Join) => self.document.move_input(node.into(), &port, by),
                _ => self.document.move_output(&port, by),
            },
            Message::PortRemoved(node, port) => match self.kind(node.into()) {
                Some(NodeKind::Input) => self.document.remove_param(&port),
                Some(NodeKind::Join) => self.document.reset(node.into(), &port),
                _ => self.document.remove_output(&port),
            },
            Message::ParamDefault(node, param, text) => {
                self.edits
                    .insert((node.into(), format!("default:{param}")), text);
            }
            Message::ParamDefaultCommitted(node, param) => {
                if let Some(text) = self
                    .edits
                    .remove(&(node.into(), format!("default:{param}")))
                    && !self.document.set_param(&param, &text)
                {
                    self.note = Some(format!("`{text}` is not a value for `{param}`"));
                }
            }
            Message::Component(target, element, component, text) => {
                self.document
                    .set_component(&target, element, component, &text);
                self.typing.insert((target, element, component), text);
            }
            Message::Dragged(target, element, component, text) => {
                self.document
                    .set_component(&target, element, component, &text);
                self.typing.remove(&(target, element, component));
            }
            Message::Color(message) => self.pick_color(message),
            Message::Left(target, element, component) => {
                self.typing.remove(&(target, element, component));
            }
            Message::AddElement(target) => {
                self.forget(&target);
                self.document.add_element(&target);
            }
            Message::RemoveElement(target, element) => {
                self.forget(&target);
                self.document.remove_element(&target, element);
            }
            Message::CurveEdited(node, input, points) => {
                if let Some(drawing) = self.document.curve_drawing(node.into(), &input) {
                    self.document
                        .set_curve(node.into(), &input, &points, drawing.interpolation);
                }
            }
            Message::CurveInterpolation(node, input, choice) => {
                let index = INTERPOLATIONS.iter().position(|known| *known == choice);
                if let (Some(index), Some(drawing)) =
                    (index, self.document.curve_drawing(node.into(), &input))
                {
                    self.document
                        .set_curve(node.into(), &input, &drawing.points, index);
                }
            }
            Message::DrawCurve(node, input) => {
                self.document.draw_curve(node.into(), &input);
            }
            // Closed without picking anything.
            Message::ImagePicked(.., None) | Message::LightPicked(None) => {}
            Message::ImagePicked(graph, node, input, Some(file)) => {
                let path = self.picked_file(&file);
                // Another tab can be edited by the time a file is picked,
                // where the same number is another node.
                if self.document.current() != graph {
                    self.note = Some(format!("`{path}` was picked for `{graph}`, open it first"));
                    return;
                }
                self.edits.remove(&(node.into(), input.clone()));
                self.document.set_input(node.into(), &input, &path);
            }
            Message::LightPicked(Some(file)) => {
                let path = self.picked_file(&file);
                // As bright as the one before, to compare them.
                let image = match self.document.environment() {
                    Some(before) => EnvironmentImage {
                        path,
                        ..before.clone()
                    },
                    None => EnvironmentImage::new(path),
                };
                self.document.set_environment(Some(image));
            }
            Message::Sky => self.document.set_environment(None),
            Message::Brightness(stops) => {
                if let Some(image) = self.document.environment().cloned() {
                    self.document.set_environment(Some(EnvironmentImage {
                        intensity: environment::intensity(stops),
                        ..image
                    }));
                }
            }
            Message::GizmoDragged(node, moves) => {
                let node = NodeId::from(node);
                if let Some(gizmo) = self.document.gizmo(node) {
                    let moves: Vec<_> = moves
                        .into_iter()
                        .filter_map(|(index, to)| Some((gizmo.handles.get(index)?, to)))
                        .collect();
                    self.document.drag_handles(node, &moves);
                }
            }
            // Handled before, since they make tasks.
            Message::Link
            | Message::File(..)
            | Message::Script
            | Message::ImagesChanged
            | Message::Pressed
            | Message::BrowseImage(..)
            | Message::BrowseLight
            | Message::PopOut(..)
            | Message::DockBack(..)
            | Message::WindowClosed(..)
            | Message::PaneDragged(
                pane_grid::DragEvent::Picked { .. } | pane_grid::DragEvent::Canceled { .. },
            )
            | Message::ListScrolled(..)
            | Message::Fold(..)
            | Message::Placed(..)
            | Message::Pointer(..)
            | Message::Released(..)
            | Message::Grab(..) => {}
        }
    }

    /// Lets go of what is typed into `target`, whose numbers changed some
    /// other way.
    fn forget(&mut self, target: &Target) {
        self.typing.retain(|(typed, _, _), _| typed != target);
    }

    fn kind(&self, node: NodeId) -> Option<NodeKind> {
        self.document
            .graph()
            .node(node)
            .map(|node| node.kind.clone())
    }

    /// Another graph is on the screen: nothing of the old one applies.
    /// Edits the graph of tab `tab`, where its tab left off.
    fn select_tab(&mut self, tab: usize) {
        if tab == self.tab || tab >= self.tabs.len() {
            return;
        }
        self.tab = tab;
        self.edit_active();
    }

    /// Opens the graph of the active tab.
    fn edit_active(&mut self) {
        let name = self.active().graph.clone();
        if self.document.open(&name) {
            self.switched();
        }
    }

    /// Shows the graph a step was taken back or made again in. Tabs of graphs
    /// which are gone close, and so does what was typed and selected.
    /// There were the graphs `known` before it.
    fn went_to_step(&mut self, known: &[String]) {
        let graphs = self.document.graphs();
        // Only the step of a new name has one graph gone and another there.
        let gone = known.iter().find(|name| !graphs.contains(name));
        let new = graphs.iter().find(|name| !known.contains(name));
        if let (Some(from), Some(to)) = (gone, new) {
            self.renamed(from, to);
        }
        let before = self.active().graph.clone();
        self.tabs.retain(|tab| graphs.contains(&tab.graph));
        let current = self.document.current();
        self.tab = match self.tabs.iter().position(|tab| tab.graph == current) {
            Some(tab) => tab,
            None => {
                self.tabs.push(Tab::new(current.to_string()));
                self.tabs.len() - 1
            }
        };
        let graph = self.document.graph();
        self.tabs[self.tab]
            .selected
            .retain(|node| graph.node(*node).is_some());
        self.typing.clear();
        self.edits.clear();
        if before != current {
            self.switched();
        }
    }

    /// Another graph is edited: what was typed for the last one is gone,
    /// and the preview aims at the new one.
    fn switched(&mut self) {
        self.edits.clear();
        self.scrolled.clear();
        self.panel.keep_name();
        self.frame += 1;
    }

    fn view(&self, window: window::Id) -> Element<'_, Message> {
        let _span = profile::span("view");
        if let Some(popped) = self.popped.iter().find(|popped| popped.window == window) {
            let dock = style::action("dock back", Message::DockBack(window));
            // Dragged by its bar, the window goes along, and docks when let
            // go over the main window.
            let title = mouse_area(
                container(style::body(popped.kind.title()))
                    .width(Fill)
                    .padding([style::TIGHT, style::GAP]),
            )
            .on_press(Message::Grab(window))
            .interaction(iced::mouse::Interaction::Grab);
            let bar = container(row![title, dock].align_y(Center))
                .padding(iced::Padding::ZERO.right(style::GAP))
                .style(style::bar);
            let content = column![bar, self.pane(popped.kind)].spacing(style::GAP);
            return presses(container(content).padding(style::WIDE), Message::Pressed)._boxed();
        }
        let message = self.note.clone().or_else(|| {
            let _span = profile::span("view.status");
            self.document.message()
        });
        let palette = {
            let _span = profile::span("view.palette");
            self.document.palette()
        };
        // The file is shown where others are opened.
        let file = style::picker(None::<Entry>, self.saving.entries(), |entry| {
            entry.to_string()
        })
        .placeholder(self.file_name())
        .width(style::FILE)
        .style(|theme: &Theme, status| {
            let style = pick_list::default(theme, status);
            pick_list::Style {
                placeholder_color: style.text_color,
                ..style
            }
        })
        .on_select(Entry::message);
        let toolbar = row![
            file,
            style::action_if(
                "Save",
                (self.document.is_changed()).then_some(Message::File(File::Save))
            ),
            style::picker(None::<PaletteEntry>, palette, |entry| entry.to_string())
                .placeholder("Add node")
                .on_select(Message::Add),
            style::action_if("Undo", self.document.can_undo().then_some(Message::Undo)),
            style::action_if("Redo", self.document.can_redo().then_some(Message::Redo)),
            style::action("Frame", Message::Frame),
            self.message(message),
        ]
        .spacing(style::GAP)
        .align_y(Center);

        // A key typed into a field of the inspector must not delete nodes,
        // wherever the panes are: the graph only gets the keys pressed after
        // a click into it, see `key_focus`.
        let grid = pane_grid(&self.panes, |pane, kind, maximized| {
            let body = self.pane(*kind);
            let controls = row![
                style::action("pop out", Message::PopOut(pane)),
                style::action(
                    if maximized { "restore" } else { "maximize" },
                    Message::Maximize(pane)
                ),
            ]
            .spacing(style::NEAR);
            let title = pane_grid::TitleBar::new(style::body(kind.title()))
                .controls(pane_grid::Controls::new(controls))
                .padding([style::TIGHT, style::GAP])
                .style(style::bar);
            pane_grid::Content::new(container(body).padding(style::GAP))
                .title_bar(title)
                .style(style::panel)
        })
        .spacing(style::GAP)
        .on_drag(Message::PaneDragged)
        .on_resize(8, Message::PaneResized);

        let content = container(column![toolbar, grid].spacing(style::GAP)).padding(style::WIDE);
        let shown = match self.dock_hint() {
            Some(kind) => stack![
                presses(content, Message::Pressed),
                container(style::floating(style::title(format!(
                    "Let go to dock the {}",
                    kind.title().to_lowercase()
                ))))
                // At the top, the window dragged is likely in the middle.
                .center_x(Fill)
                .height(Fill)
                .padding(iced::Padding::ZERO.top(80))
                .style(|theme: &Theme| container::background(
                    theme.palette().primary.base.color.scale_alpha(0.15)
                ))
            ]
            ._boxed(),
            None => presses(content, Message::Pressed)._boxed(),
        };
        match self.question() {
            Some(question) => stack![shown, question]._boxed(),
            None => shown,
        }
    }

    /// What a pane of `kind` shows, in the grid or in a window of its own.
    fn pane(&self, kind: PaneKind) -> Element<'_, Message> {
        match kind {
            PaneKind::Viewport => self.viewport(),
            PaneKind::Graph => {
                let _span = profile::span("view.graph");
                column![self.tab_bar(), legend(), key_focus(self.graph())]
                    .spacing(style::GAP)
                    ._boxed()
            }
            PaneKind::Graphs => {
                let _span = profile::span("view.graphs");
                self.graphs_panel()
            }
            PaneKind::Inspector => {
                let _span = profile::span("view.inspector");
                self.inspector()
            }
        }
    }

    /// A tab for each graph open, to switch between them and close them.
    fn tab_bar(&self) -> Element<'_, Message> {
        let closable = self.tabs.len() > 1;
        let mut bar = row![].spacing(style::TIGHT);
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = index == self.tab;
            let mut label = row![style::body(tab.graph.clone())]
                .spacing(style::GAP)
                .align_y(Center);
            if closable {
                label = label.push(style::sign("×", Message::TabClosed(index))._boxed());
            }
            bar = bar.push(style::tab(label, active, Message::TabSelected(index)));
        }
        scrollable(bar)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(4).scroller_width(4),
            ))
            .width(Fill)
            ._boxed()
    }

    /// The preview, with the gizmo and the performance monitor over it and
    /// what it draws like under it.
    fn viewport(&self) -> Element<'_, Message> {
        let preview = shader(Preview {
            session: self.document.session(),
            frame: self.frame,
            colors: self.colors,
            orbit: self.script.orbit,
            // Measured only while the monitor shows it.
            metrics: match self.monitor {
                true => Metrics::Gpu,
                false => Metrics::Off,
            },
            budget: self.rate.map(|rate| Duration::from_secs(1) / rate),
        })
        .width(Fill)
        .height(Fill);
        // The gizmo of the selected node, over the preview.
        let gizmo = self
            .active()
            .selected
            .first()
            .and_then(|node| Some((*node, self.document.gizmo(*node)?)))
            .filter(|(_, gizmo)| !gizmo.handles.is_empty() || !gizmo.guides.is_empty());
        // The performance monitor goes over the preview, under the gizmo.
        let preview: Element<'_, Message> = match self.monitor {
            true => stack![
                preview,
                canvas(Monitor {
                    session: self.document.session(),
                    nodes: self.document.graph().nodes().count(),
                })
                .width(Fill)
                .height(Fill)
            ]
            ._boxed(),
            false => preview._boxed(),
        };
        let preview: Element<'_, Message> = match gizmo {
            Some((node, gizmo)) => {
                let overlay: Element<'_, Vec<(usize, Move)>> = canvas(GizmoOverlay {
                    document: &self.document,
                    node,
                    gizmo,
                    place: self.document.placement(node),
                })
                .width(Fill)
                .height(Fill)
                ._boxed();
                let overlay = overlay._map(move |moves| Message::GizmoDragged(node.raw(), moves));
                stack![preview, overlay]._boxed()
            }
            None => preview,
        };

        // Coloured by how fine a patch is drawn, or by what it is drawn in.
        let names: Vec<String> = COLORS.iter().map(|(name, _)| name.to_string()).collect();
        let picked = COLORS
            .iter()
            .find(|(_, colors)| *colors == self.colors)
            .map(|(name, _)| name.to_string());
        let rates: Vec<String> = RATES.iter().map(|(name, _)| name.to_string()).collect();
        let rate = RATES
            .iter()
            .find(|(_, rate)| *rate == self.rate)
            .map(|(name, _)| name.to_string());
        let shows = row![
            style::body("Colours"),
            style::picker(picked, names, |name: &String| name.clone()).on_select(Message::Colors),
            style::body("Frame rate"),
            tooltip(
                style::picker(rate, rates, |name: &String| name.clone()).on_select(Message::Rate),
                style::floating(style::body(
                    "Draws coarser while something moves, if it would be slower than this",
                ))
                .width(Length::Fit.max(320)),
            )
            .position(tooltip::Position::Top),
            checkbox(self.monitor)
                .label("performance monitor")
                .text_size(style::BODY)
                .on_toggle(Message::Monitor),
        ]
        .spacing(style::NEAR)
        .align_y(Center);

        column![preview, shows, self.light()]
            .spacing(style::NEAR)
            ._boxed()
    }

    /// What lights the preview: the sky, or an image of light and how
    /// bright it is.
    fn light(&self) -> Element<'_, Message> {
        let image = self.document.environment();
        let light = row![
            style::body("Light"),
            style::choice("sky", image.is_none(), Message::Sky)
        ]
        .spacing(style::NEAR)
        .align_y(Center);
        let Some(image) = image else {
            return light
                .push(style::action("image…", Message::BrowseLight)._boxed())
                ._boxed();
        };
        let state = self.document.session().lock().unwrap().light.clone();
        let name = files::file_name(&image.path);
        let (label, tip) = match state {
            Light::Ready => (name.to_string(), image.path.clone()),
            Light::Loading => (format!("{name} (loading)"), image.path.clone()),
            Light::Failed(error) => (format!("{name} (not read)"), error),
        };
        // A long name is cut, so that the brightness stays in view.
        let label = container(style::cut(style::small(label)))
            .width(Length::Fit.max(style::NAME))
            .clip(true);
        let picked = style::pressable(label, Message::BrowseLight);
        let stops = environment::stops(image);
        light
            .push(
                tooltip(
                    picked,
                    style::floating(style::body(tip)).width(Length::Fit.max(320)),
                )
                .position(tooltip::Position::Top)
                ._boxed(),
            )
            .push(style::small("brightness")._boxed())
            .push(
                slider(-STOPS..=STOPS, stops, Message::Brightness)
                    .step(0.25)
                    ._boxed(),
            )
            .push(style::small(format!("{stops:+.2}")).width(34)._boxed())
            ._boxed()
    }

    fn graph(&self) -> Element<'_, Message> {
        let document = &self.document;
        let mut graph: NodeGraph<'_, u32, String, PinLook, Message, iced::Renderer, String> =
            NodeGraph::default()
                .view(self.active().camera.0, self.active().camera.1)
                .on_connect(Message::Connected)
                .on_disconnect(Message::Disconnected)
                .on_move(Message::Moved)
                .on_delete(Message::Deleted)
                .on_select(Message::Selected)
                .on_pan(Message::Panned)
                .on_edge_delete(Message::EdgesCut)
                // Selecting everything would fire while selecting the text
                // of an input, and swap the inspector to another node.
                .keymap(Keymap {
                    select_all: None,
                    ..Keymap::default()
                })
                .can_connect(move |a, b| {
                    let (from, to) = match a.direction() {
                        PinDirection::Output => (a, b),
                        _ => (b, a),
                    };
                    let output = from.pin_id().strip_prefix("out:");
                    let input = to.pin_id().strip_prefix("in:");
                    default_can_connect(a, b)
                        && output.zip(input).is_some_and(|(output, input)| {
                            let (from, to) = ((*from.node_id()).into(), (*to.node_id()).into());
                            document.accepts(from, output, to, input)
                        })
                })
                .width(Fill)
                .height(Fill);

        for (id, data) in document.graph().nodes() {
            let Some(info) = document.info(id) else {
                continue;
            };
            let displayed = document.displayed() == Some(id);
            let broken = !info.known || document.error().is_some_and(|e| e.node == Some(id));

            let header = node_header(
                container(
                    row![
                        tooltip(
                            style::title(info.title.clone()),
                            self.tip(|| node_tip(&info.title, &info.doc)),
                        )
                        .position(tooltip::Position::Top),
                        space::horizontal(),
                        style::choice(
                            if displayed { "shown" } else { "show" },
                            displayed,
                            Message::Display(id.raw())
                        ),
                    ]
                    .align_y(Center),
                )
                .padding([style::NEAR, style::WIDE]),
                if displayed {
                    style::HEADER_SHOWN
                } else {
                    style::HEADER
                },
                1.0,
            );

            let mut pins = column![].spacing(style::NEAR);
            for port in &info.inputs {
                let tip = self.tip(move || document.input_tip(port));
                let missing = port.required && !data.inputs.contains_key(&port.name);
                let label = style::body(port.label.clone());
                let label = match missing {
                    true => label.color(style::ERROR),
                    false => label,
                };
                let label = container(label).padding(iced::Padding::ZERO.left(6));
                let label = tooltip(label, tip).position(tooltip::Position::Left);
                let look = look::input_look(document, port);
                pins = pins.push(
                    container(pin!(Left, input_pin(&port.name), label, Input, look))
                        .width(Fill)
                        .align_left(Fill),
                );
            }
            for port in &info.outputs {
                let tip = self.tip(move || document.port_tip(port));
                let label = container(style::body(port.label.clone()))
                    .padding(iced::Padding::ZERO.right(6));
                let label = tooltip(label, tip).position(tooltip::Position::Right);
                let look = look::pin_look(document, port);
                pins = pins.push(
                    container(pin!(Right, output_pin(&port.name), label, Output, look))
                        .width(Fill)
                        .align_right(Fill),
                );
            }

            let body = column![header, container(pins).padding([8, 10])].width(190);
            let position = Point::new(data.meta.position[0], data.meta.position[1]);
            graph.push_node(
                node(id.raw(), position, body)
                    .selected(self.active().selected.contains(&id))
                    .style(move |theme, status| {
                        let base = default_node_style(theme, status);
                        if broken {
                            NodeStyle {
                                border_color: ColorQuad::solid(style::ERROR),
                                ..base
                            }
                        } else {
                            base
                        }
                    })
                    .pin_style(|theme, pin, _, status| {
                        let look: &PinLook = pin.info();
                        iced_nodegraph::PinStyle {
                            color: ColorQuad::solid(look.color),
                            brackets: look.brackets,
                            fill: look.fill,
                            ..iced_nodegraph::default_pin_style(theme, status)
                        }
                    }),
            );

            for (name, input) in &data.inputs {
                if let Input::Link { node, output, each } = input {
                    let edge = edge!(
                        PinRef::new(node.raw(), output_pin(output)),
                        PinRef::new(id.raw(), input_pin(name)),
                        format!("{}:{name}", id.raw()),
                    );
                    // A link a graph runs for each element of is dashed, one
                    // which makes every reference a shape of its own dotted: both cost
                    // work for every element. Other conversions cost next to
                    // nothing, so nobody has to know of them.
                    let realizes = document.realizes(*node, output, id, name);
                    let edge = match (each, realizes) {
                        (true, _) => edge.style(|theme, status, _, _| EdgeStyle {
                            pattern: Pattern::dashed(2.5, 8.0, 5.0),
                            ..default_edge_style(theme, status)
                        }),
                        (false, true) => edge.style(|theme, status, _, _| EdgeStyle {
                            pattern: Pattern::dashed(2.5, 2.5, 3.5),
                            ..default_edge_style(theme, status)
                        }),
                        (false, false) => edge,
                    };
                    graph.push_edge(edge);
                }
            }
        }
        // The outputs of the graph are what is linked to its output node.
        if let Some(output_node) = document.graph().output_node() {
            for output in document.graph().outputs() {
                graph.push_edge(edge!(
                    PinRef::new(output.node.raw(), output_pin(&output.output)),
                    PinRef::new(output_node.raw(), input_pin(&output.name)),
                    format!("{}:{}", output_node.raw(), output.name),
                ));
            }
        }

        container(graph).width(Fill).height(Fill)._boxed()
    }

    /// The inputs of the selected node, to type values into.
    fn inspector(&self) -> Element<'_, Message> {
        let selected = self.active().selected.first().copied();
        let notes = checkbox(self.edit_notes)
            .label("notes")
            .text_size(style::SMALL)
            .on_toggle(Message::EditNotes);
        let Some((node, info)) = selected.and_then(|node| Some((node, self.document.info(node)?)))
        else {
            // Without a node, what the graph says about itself where it is
            // used in another.
            let mut rows = column![row![
                style::body("Select a node to edit its inputs."),
                space::horizontal(),
                notes
            ]]
            .spacing(style::GAP);
            if self.edit_notes {
                let doc = self.document.about().doc.clone().unwrap_or_default();
                rows = rows.push(
                    style::field(
                        "What this graph does, where it is used as a node (markdown)",
                        doc,
                    )
                    .on_input(Message::GraphDoc)
                    ._boxed(),
                );
            }
            return container(rows).height(Fill)._boxed();
        };

        let title = tooltip(
            style::title(info.title.clone()),
            self.tip(|| node_tip(&info.title, &info.doc)),
        )
        .position(tooltip::Position::Bottom);
        let mut rows =
            column![row![title, space::horizontal(), notes].align_y(Center)].spacing(style::GAP);
        if let Some(NodeKind::Join) = self.kind(node) {
            return container(scrollable(
                self.inputs_of_join(node, info, rows)
                    .padding(iced::Padding::ZERO.right(style::SCROLLBAR)),
            ))
            .height(Fill)
            ._boxed();
        }
        if let Some(kind @ (NodeKind::Input | NodeKind::Output)) = self.kind(node) {
            return container(scrollable(
                self.ports_of_graph(node, &kind, rows)
                    .padding(iced::Padding::ZERO.right(style::SCROLLBAR)),
            ))
            .height(Fill)
            ._boxed();
        }
        for section in sections(&info.inputs) {
            // The first ones need no heading.
            if !section.is_empty() {
                let folded = self.folded.contains(section);
                let sign = if folded { "▸" } else { "▾" };
                let heading = row![
                    style::hint(sign).width(style::GAP * 2.0),
                    style::hint(section)
                ];
                rows = rows.push(style::heading(heading, Message::Fold(section))._boxed());
                if folded {
                    continue;
                }
            }
            for port in info.inputs.iter().filter(|port| port.section == section) {
                rows = rows.push(self.input_row(node, port));
                if self.edit_notes {
                    rows = rows.push(self.note_fields(node, Side::Input, port));
                }
            }
        }
        for port in &info.outputs {
            // How it is made, small and only here.
            let exact = style::hint(self.document.exact(port));
            let label = row![style::body(port.label.clone()), exact]
                .spacing(style::WIDE)
                .align_y(Center)
                .width(Fill);
            let label = tooltip(label, self.tip(move || self.document.port_tip(port)))
                .position(tooltip::Position::Right);
            // An exported output is one of the whole graph.
            let exported = self.document.is_output(node, &port.name);
            let export = style::choice(
                if exported { "exported" } else { "export" },
                exported,
                Message::Export(node.raw(), port.name.clone()),
            );
            rows = rows.push(style::line([label._boxed(), export._boxed()])._boxed());
            if self.edit_notes {
                rows = rows.push(self.note_fields(node, Side::Output, port));
            }
        }
        container(scrollable(
            rows.padding(iced::Padding::ZERO.right(style::SCROLLBAR)),
        ))
        .height(Fill)
        ._boxed()
    }

    /// The parts of a join in their order: to move and to take away.
    fn inputs_of_join<'a>(
        &'a self,
        node: NodeId,
        info: &NodeInfo,
        mut rows: iced::widget::Column<Element<'a, Message>>,
    ) -> iced::widget::Column<Element<'a, Message>> {
        let parts: Vec<_> = info
            .inputs
            .iter()
            .filter(|port| port.name != NEW_PORT)
            .collect();
        if parts.is_empty() {
            rows = rows.push(
                style::hint("Link outputs to the + pin to join them, in that order.")._boxed(),
            );
        }
        let raw = node.raw();
        for part in parts {
            rows = rows.push(
                style::line([
                    style::body(part.label.clone()).width(Fill)._boxed(),
                    order(raw, &part.name),
                ])
                ._boxed(),
            );
        }
        rows
    }

    /// The parameters or the outputs of the graph, as the input or output
    /// node shows them: to rename, move, take away, and for a parameter
    /// what it starts at.
    fn ports_of_graph<'a>(
        &'a self,
        node: NodeId,
        kind: &NodeKind,
        mut rows: iced::widget::Column<Element<'a, Message>>,
    ) -> iced::widget::Column<Element<'a, Message>> {
        let names: Vec<String> = match kind {
            NodeKind::Input => self
                .document
                .graph()
                .params()
                .iter()
                .map(|param| param.name.clone())
                .collect(),
            _ => self
                .document
                .graph()
                .outputs()
                .iter()
                .map(|output| output.name.clone())
                .collect(),
        };
        let hint = match kind {
            NodeKind::Input => "Link the + pin to an input to make a parameter of it.",
            _ => "Link an output to the + pin to make an output of the graph.",
        };
        if names.is_empty() {
            rows = rows.push(style::hint(hint)._boxed());
        }
        for name in names {
            let edited = self.edits.get(&(node, format!("name:{name}"))).cloned();
            let (raw, port) = (node.raw(), name.clone());
            let field = style::field("name", edited.unwrap_or_else(|| name.clone()))
                .width(style::NAME)
                .on_input(move |text| Message::PortName(raw, port.clone(), text))
                .on_submit(Message::PortRenamed(raw, name.clone()));
            let mut row = style::line([field._boxed()]);
            // What a parameter starts at, under its name if it is a list or
            // a vector.
            let mut below = None;
            if *kind == NodeKind::Input
                && let Some(fields) = self.document.fields(&Target::Param(name.clone()))
            {
                let stacked = fields.cardinality != Cardinality::One || fields.components.len() > 1;
                let fields = self.value_fields(Target::Param(name.clone()), fields);
                match stacked {
                    true => {
                        row = row.push(space::horizontal()._boxed());
                        below =
                            Some(container(fields).padding(iced::Padding::ZERO.left(style::WIDE)));
                    }
                    false => row = row.push(fields),
                }
            } else if *kind == NodeKind::Input {
                let default = self
                    .edits
                    .get(&(node, format!("default:{name}")))
                    .cloned()
                    .or_else(|| self.document.param_text(&name))
                    .unwrap_or_default();
                let param = name.clone();
                row = row.push(
                    style::field("default", default)
                        .on_input(move |text| Message::ParamDefault(raw, param.clone(), text))
                        .on_submit(Message::ParamDefaultCommitted(raw, name.clone()))
                        ._boxed(),
                );
            } else {
                row = row.push(space::horizontal()._boxed());
            }
            rows = rows.push(row.push(order(raw, &name))._boxed());
            if let Some(below) = below {
                rows = rows.push(below._boxed());
            }
        }
        rows
    }

    /// An input of `node`: what it is called, what it holds, and what else can be
    /// done with it.
    fn input_row<'a>(&'a self, node: NodeId, port: &'a PinInfo) -> Element<'a, Message> {
        let key = (node, port.name.clone());
        let (stored, editable) = self
            .document
            .input_text(node, &port.name)
            .unwrap_or_default();
        let label = tooltip(
            style::body(port.label.clone()).width(style::NAME),
            self.tip(move || self.document.input_tip(port)),
        )
        .position(tooltip::Position::Right);

        let choice = self.document.input_choice(node, &port.name);
        let fields = self
            .document
            .fields(&Target::Input(node, port.name.clone()));
        let drawing = self.document.curve_drawing(node, &port.name);
        // A list, a vector, a curve or an image gets a line of its own,
        // under its label.
        let image = editable && port.typed() == Some(IMAGE);
        let stacked = drawing.is_some()
            || image
            || fields.as_ref().is_some_and(|fields| {
                fields.cardinality != Cardinality::One || fields.components.len() > 1
            });
        let field: Element<'_, Message> = if let Some(drawing) = drawing {
            self.curve_field(node, &port.name, drawing)
        } else if self.document.can_draw_curve(node, &port.name) {
            style::action(
                "draw a curve",
                Message::DrawCurve(node.raw(), port.name.clone()),
            )
            ._boxed()
        } else if let Some((choices, picked)) = choice {
            let name = port.name.clone();
            let picked = choices[picked].clone();
            style::picker(Some(picked), choices, |choice: &String| choice.clone())
                .width(Fill)
                .on_select(move |choice| Message::Chosen(node.raw(), name.clone(), choice))
                ._boxed()
        } else if let Some(fields) = fields {
            self.value_fields(Target::Input(node, port.name.clone()), fields)
        } else if editable {
            let name = port.name.clone();
            let shown = self.edits.get(&key).cloned().unwrap_or(stored);
            let hint = if image { "no image" } else { "" };
            let typed = style::field(hint, shown)
                .on_input(move |text| Message::Edited(node.raw(), name.clone(), text))
                .on_submit(Message::Committed(node.raw(), port.name.clone()));
            match image {
                true => self.image_field(node, &port.name, typed),
                false => typed._boxed(),
            }
        } else {
            style::body(stored).width(Fill)._boxed()
        };
        // An exposed input is a parameter of the graph, which is what
        // another graph sees of it as an input.
        let exposed = self.document.is_exposed(node, &port.name);
        let expose = style::choice(
            if exposed { "exposed" } else { "expose" },
            exposed,
            Message::Expose(node.raw(), port.name.clone()),
        );
        // Only where there is something to take back, but its room stays.
        const RESET: u32 = 20;
        let reset: Element<'_, Message> = match self.document.is_set(node, &port.name) {
            true => tooltip(
                style::sign("↺", Message::Reset(node.raw(), port.name.clone())).width(RESET),
                self.tip(|| "Take back what is set here".into()),
            )
            .position(tooltip::Position::Bottom)
            ._boxed(),
            false => space().width(RESET)._boxed(),
        };
        // A graph can run once for each element of what is linked.
        let middle: Element<'_, Message> = if self.document.can_be_each(node, &port.name) {
            let each = self.document.is_each(node, &port.name);
            style::action(
                if each { "each element" } else { "all at once" },
                Message::Each(node.raw(), port.name.clone()),
            )
            ._boxed()
        } else {
            expose._boxed()
        };
        let row = match stacked {
            true => style::field_below,
            false => style::field_row,
        };
        row(label._boxed(), field, [middle, reset])
    }

    /// The path of an image at `input` of `node`, typed in or picked with
    /// the dialog of the system, and why it could not be loaded.
    fn image_field<'a>(
        &self,
        node: NodeId,
        input: &str,
        typed: text_input::TextInput<'a, Message>,
    ) -> Element<'a, Message> {
        let browse = style::action(
            "browse…",
            Message::BrowseImage(node.raw(), input.to_string()),
        );
        let mut field =
            column![style::line([typed._boxed(), browse._boxed()])].spacing(style::NEAR);
        if let Some(error) = self.document.image_error(node, input) {
            field = field.push(style::small(error).color(style::ERROR)._boxed());
        }
        field._boxed()
    }

    /// The editor of a curve drawn at `input` of `node`, and how it gets from
    /// point to point if it is drawn right at the input.
    fn curve_field(
        &self,
        node: NodeId,
        input: &str,
        drawing: CurveDrawing,
    ) -> Element<'_, Message> {
        let inline = drawing.inline;
        let picked = INTERPOLATIONS[drawing.interpolation].to_string();
        let name = input.to_string();
        let editor: Element<'_, Vec<glam::Vec2>> = canvas(CurveEdit { drawing })
            .width(Fill)
            .height(110)
            ._boxed();
        let editor =
            editor._map(move |points| Message::CurveEdited(node.raw(), name.clone(), points));
        let mut column = column![editor].spacing(style::NEAR);
        if inline {
            let name = input.to_string();
            let choices: Vec<String> = INTERPOLATIONS
                .iter()
                .map(|choice| choice.to_string())
                .collect();
            column = column.push(
                row![
                    style::small("interpolation"),
                    style::picker(Some(picked), choices, |choice: &String| choice.clone())
                        .on_select(move |choice| Message::CurveInterpolation(
                            node.raw(),
                            name.clone(),
                            choice
                        )),
                ]
                .spacing(style::GAP)
                .align_y(Center)
                ._boxed(),
            );
        }
        column = column.push(
            style::hint("drag a point, click to add one, right click to take one out")._boxed(),
        );
        column._boxed()
    }

    /// A field for every number of every element of `target`: in a row for
    /// a single element, or in a table with a row per element, to take
    /// out, and a button for another one.
    fn value_fields(&self, target: Target, fields: Fields) -> Element<'_, Message> {
        const INDEX: u32 = 22;
        // As wide as the button which takes an element out.
        const REMOVE: u32 = 24;
        /// A longer list scrolls by itself.
        const SHOWN: usize = 12;
        let quantity = fields.quantity;
        let label = |component: &oneiroi_editor::document::Component| {
            style::small(component.label.clone()).color(look::axis_color(component.axis))
        };

        if fields.cardinality == Cardinality::One {
            let mut line = row![].spacing(style::NEAR).align_y(Center);
            for (index, component) in fields.components.iter().enumerate() {
                if !component.label.is_empty() {
                    line = line.push(label(component)._boxed());
                }
                line = line.push(self.number(&target, &fields, [0, index]));
            }
            if !quantity.unit().is_empty() {
                line = line.push(style::hint(quantity.unit())._boxed());
            }
            let Some((swatch, picker)) = self.color_field(&target, &fields) else {
                return line._boxed();
            };
            let line = row![swatch, line].spacing(style::GAP).align_y(Center);
            return column(std::iter::once(line._boxed()).chain(picker))
                .spacing(style::NEAR)
                ._boxed();
        }

        let mut table = column![].spacing(style::TIGHT);
        let long = fields.len() > SHOWN;
        if fields
            .components
            .iter()
            .any(|component| !component.label.is_empty())
            && !fields.is_empty()
        {
            let mut header = row![space().width(INDEX)].spacing(style::NEAR);
            for component in &fields.components {
                header = header.push(
                    container(label(component))
                        .width(Fill)
                        .padding([0.0, style::NEAR])
                        ._boxed(),
                );
            }
            // The rows of a long list end at its scrollbar.
            let end = if long { style::SCROLLBAR } else { 0.0 };
            header = header.push(space().width(REMOVE)._boxed());
            table = table.push(header.padding(iced::Padding::ZERO.right(end))._boxed());
        }
        let len = fields.len();
        let count = match len {
            0 => "empty".to_string(),
            1 => "1 element".to_string(),
            len => format!("{len} elements"),
        };
        let line = {
            let target = target.clone();
            move |element: usize| -> Element<'_, Message> {
                let mut line = row![style::hint((element + 1).to_string()).width(INDEX)]
                    .spacing(style::NEAR)
                    .align_y(Center);
                for index in 0..fields.components.len() {
                    line = line.push(self.number(&target, &fields, [element, index]));
                }
                let remove = Message::RemoveElement(target.clone(), element);
                line.push(style::sign("×", remove).width(REMOVE)._boxed())
                    ._boxed()
            }
        };
        if !long {
            for element in 0..len {
                table = table.push(line(element));
            }
        } else {
            let offset = self.scrolled.get(&target).copied().unwrap_or(0.0);
            let scrolled = target.clone();
            let list = rows(len, offset, line, move |offset| {
                Message::ListScrolled(scrolled.clone(), offset)
            });
            table = table.push(container(list).height(rows::height(SHOWN))._boxed());
        }
        table = table.push(
            row![
                space().width(INDEX),
                style::action("+ add", Message::AddElement(target.clone())),
                style::hint(count),
            ]
            .spacing(style::GAP)
            .align_y(Center)
            ._boxed(),
        );
        table.width(Fill)._boxed()
    }

    /// A field for the number `component` of `element` of `target`, which holds
    /// `fields`.
    fn number(
        &self,
        target: &Target,
        fields: &Fields,
        [element, component]: [usize; 2],
    ) -> Element<'_, Message> {
        let scalar = fields.components[component].scalar;
        let typed = self.typing.get(&(target.clone(), element, component));
        let valid = typed.is_none_or(|typed| parse_word(typed, scalar).is_some());
        let leave = Message::Left(target.clone(), element, component);
        let (typing, dragging) = (target.clone(), target.clone());
        let field = style::field(
            "",
            typed
                .cloned()
                .unwrap_or_else(|| fields.text(element, component)),
        )
        .on_input(move |text| Message::Component(typing.clone(), element, component, text))
        .on_submit(leave.clone())
        .style(style::typed(valid));
        let number = Number {
            value: fields.number(element, component),
            scalar,
            quantity: fields.quantity,
        };
        let drag = move |text| Message::Dragged(dragging.clone(), element, component, text);
        number_field(field, number, drag, leave)._boxed()
    }

    /// Fields for another name of `port` and how this node uses it. Left
    /// empty, the port is described as its node describes it.
    fn note_fields(
        &self,
        node: NodeId,
        side: Side,
        port: &oneiroi_editor::document::PinInfo,
    ) -> Element<'_, Message> {
        let note = self.document.note(node, side, &port.name);
        let name = port.name.clone();
        let label = style::field(port.label.clone(), note.label.unwrap_or_default())
            .width(style::NAME)
            .on_input(move |label| Message::NoteLabel(node.raw(), side, name.clone(), label));
        let name = port.name.clone();
        let doc = style::field(
            "How it is used here (markdown)",
            note.doc.unwrap_or_default(),
        )
        .on_input(move |doc| Message::NoteDoc(node.raw(), side, name.clone(), doc));
        style::line([label._boxed(), doc._boxed()])._boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graphs(editor: &Editor) -> Vec<&str> {
        editor.tabs.iter().map(|tab| tab.graph.as_str()).collect()
    }

    /// The graph the editor edits is the one of the active tab.
    fn edited(editor: &Editor) -> &str {
        assert_eq!(editor.document.current(), editor.active().graph);
        editor.document.current()
    }

    #[test]
    fn a_graph_opens_once_and_comes_back_where_its_tab_left_off() {
        let (mut editor, _) = Editor::new();
        assert_eq!((graphs(&editor), edited(&editor)), (vec!["tube"], "tube"));
        let node = editor.document.graph().nodes().next().unwrap().0;
        let _ = editor.update(Message::Panned(Point::new(40.0, 10.0), 2.0));
        let _ = editor.update(Message::Selected(vec![node.raw()]));

        let _ = editor.update(Message::Open("fence".into()));
        assert_eq!(graphs(&editor), ["tube", "fence"]);
        assert_eq!(edited(&editor), "fence");
        // A new tab starts at the origin with nothing selected.
        assert_eq!(editor.active().camera, (Point::ORIGIN, 1.0));
        assert!(editor.active().selected.is_empty());

        // Opening it again switches to its tab rather than adding one.
        let _ = editor.update(Message::Open("tube".into()));
        assert_eq!(graphs(&editor), ["tube", "fence"]);
        assert_eq!(edited(&editor), "tube");
        assert_eq!(editor.active().camera, (Point::new(40.0, 10.0), 2.0));
        assert_eq!(editor.active().selected, [node]);
    }

    #[test]
    fn closing_a_tab_keeps_editing_a_graph_which_is_open() {
        let (mut editor, _) = Editor::new();
        for graph in ["fence", "meadow"] {
            let _ = editor.update(Message::Open(graph.into()));
        }
        let _ = editor.update(Message::TabSelected(1));
        assert_eq!(edited(&editor), "fence");

        // A tab before the active one: the same graph is still edited.
        let _ = editor.update(Message::TabClosed(0));
        assert_eq!(graphs(&editor), ["fence", "meadow"]);
        assert_eq!(edited(&editor), "fence");

        // The active one: the next tab takes its place.
        let _ = editor.update(Message::TabClosed(0));
        assert_eq!(graphs(&editor), ["meadow"]);
        assert_eq!(edited(&editor), "meadow");

        // The last one stays.
        let _ = editor.update(Message::TabClosed(0));
        assert_eq!(graphs(&editor), ["meadow"]);
        assert_eq!(edited(&editor), "meadow");
    }

    /// The panes of the main window from left to right and then down, with their
    /// widths, in a grid 1000 wide.
    fn panes(editor: &Editor) -> Vec<(PaneKind, f32)> {
        let regions = editor
            .panes
            .layout()
            .pane_regions(0.0, 0.0, iced::Size::new(1000.0, 600.0));
        let mut panes: Vec<_> = regions
            .iter()
            .map(|(pane, region)| (*editor.panes.get(*pane).unwrap(), *region))
            .collect();
        panes.sort_by(|(_, a), (_, b)| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        panes
            .into_iter()
            .map(|(kind, region)| (kind, region.width.round()))
            .collect()
    }

    fn pane_of(editor: &Editor, kind: PaneKind) -> pane_grid::Pane {
        let found = editor.panes.iter().find(|(_, k)| **k == kind);
        *found.unwrap().0
    }

    #[test]
    fn a_pane_popped_out_docks_back_where_it_was() {
        use PaneKind::{Graph, Graphs, Inspector, Viewport};
        let (mut editor, _) = Editor::new();
        let sides = [(Graph, 435.0), (Inspector, 245.0)];
        let mut start = vec![(Viewport, 320.0), (Graphs, 320.0)];
        start.extend(sides);
        assert_eq!(panes(&editor), start);
        dock_back(&mut editor, &[Viewport, Graphs, Graph, Inspector]);

        // Without the one below it, the viewport is beside both others.
        let _ = editor.update(Message::PopOut(pane_of(&editor, Graphs)));
        assert_eq!(panes(&editor)[1..], sides);
        dock_back(&mut editor, &[Viewport, Graph, Inspector]);
    }

    /// Pops each of `kinds` out and docks it back, which has to leave the panes as
    /// they were.
    fn dock_back(editor: &mut Editor, kinds: &[PaneKind]) {
        let start = panes(editor);
        for &kind in kinds {
            let _ = editor.update(Message::PopOut(pane_of(editor, kind)));
            let shown: Vec<_> = panes(editor).into_iter().map(|(kind, _)| kind).collect();
            assert_eq!(shown.len(), start.len() - 1);
            assert!(!shown.contains(&kind));
            let window = editor.popped.last().unwrap().window;
            let _ = editor.update(Message::WindowClosed(window));
            assert_eq!(panes(editor), start, "{kind:?} docked back elsewhere");
        }
    }

    #[test]
    fn the_last_pane_stays_in_the_main_window() {
        let (mut editor, _) = Editor::new();
        for kind in [PaneKind::Graphs, PaneKind::Viewport, PaneKind::Graph] {
            let _ = editor.update(Message::PopOut(pane_of(&editor, kind)));
        }
        let _ = editor.update(Message::PopOut(pane_of(&editor, PaneKind::Inspector)));
        assert_eq!(panes(&editor).len(), 1);
        assert_eq!(editor.popped.len(), 3);
        // All come back, whichever closes first.
        for _ in 0..3 {
            let _ = editor.update(Message::WindowClosed(editor.popped[0].window));
        }
        assert_eq!(panes(&editor).len(), 4);
    }

    /// The main window at (100, 50), 1280 by 720.
    fn placed() -> Editor {
        let (mut editor, _) = Editor::new();
        let size = Some(iced::Size::new(1280.0, 720.0));
        let _ = editor.update(Message::Placed(
            editor.main,
            Some(Point::new(100.0, 50.0)),
            size,
        ));
        editor
    }

    /// Drags the pane of `kind` by its title bar and lets go at `cursor`,
    /// in the coordinates of the main window.
    fn drag_pane(editor: &mut Editor, kind: PaneKind, cursor: Point) {
        let pane = pane_of(editor, kind);
        let _ = editor.update(Message::PaneDragged(pane_grid::DragEvent::Picked { pane }));
        let _ = editor.update(Message::Pointer(editor.main, cursor));
        let _ = editor.update(Message::PaneDragged(pane_grid::DragEvent::Canceled {
            pane,
        }));
    }

    #[test]
    fn a_pane_let_go_outside_the_main_window_pops_out_there() {
        let mut editor = placed();
        // Let go on nothing inside the window: it stays.
        drag_pane(&mut editor, PaneKind::Viewport, Point::new(640.0, 30.0));
        assert!(editor.popped.is_empty() && editor.picked.is_none());
        assert_eq!(panes(&editor).len(), 4);

        // Right of the window: a window of its own, its bar under the cursor.
        drag_pane(&mut editor, PaneKind::Viewport, Point::new(1400.0, 300.0));
        assert_eq!(panes(&editor).len(), 3);
        let popped = &editor.popped[0];
        assert_eq!(popped.kind, PaneKind::Viewport);
        let at = Point::new(100.0 + 1400.0, 50.0 + 300.0) - HELD_AT;
        assert_eq!(popped.at, Some(at));
        assert!(editor.picked.is_none());

        // Where the grid loses the cursor outside the window and says
        // nothing, the button letting go pops it out all the same.
        let pane = pane_of(&editor, PaneKind::Inspector);
        let _ = editor.update(Message::PaneDragged(pane_grid::DragEvent::Picked { pane }));
        let _ = editor.update(Message::Pointer(editor.main, Point::new(300.0, 900.0)));
        let _ = editor.update(Message::Released(editor.main));
        let left = [(PaneKind::Graphs, 320.0), (PaneKind::Graph, 680.0)];
        assert_eq!(panes(&editor), left);
        assert_eq!(editor.popped[1].kind, PaneKind::Inspector);
        // The grid saying so after changes nothing.
        let _ = editor.update(Message::PaneDragged(pane_grid::DragEvent::Canceled {
            pane,
        }));
        assert_eq!(editor.popped.len(), 2);
    }

    #[test]
    fn a_window_dragged_by_its_bar_docks_when_let_go_over_the_main_window() {
        let mut editor = placed();
        drag_pane(&mut editor, PaneKind::Inspector, Point::new(1400.0, 300.0));
        let window = editor.popped[0].window;
        // Its bar held 20 pixels in, dragged back over the main window.
        let _ = editor.update(Message::Grab(window));
        let _ = editor.update(Message::Pointer(window, Point::new(20.0, 10.0)));
        assert_eq!(editor.dock_hint(), None);
        let _ = editor.update(Message::Pointer(window, Point::new(-500.0, 10.0)));
        let at = editor.popped[0].at.unwrap();
        assert_eq!(at, Point::new(1440.0 - 520.0, 338.0));
        assert_eq!(editor.dock_hint(), Some(PaneKind::Inspector));

        // Dragged off again and let go: it stays out.
        let _ = editor.update(Message::Pointer(window, Point::new(1000.0, 10.0)));
        assert_eq!(editor.dock_hint(), None);
        let _ = editor.update(Message::Released(window));
        assert!(editor.popped[0].grab.is_none());

        // Over the main window and let go: its window closes, which docks it.
        let _ = editor.update(Message::Grab(window));
        let _ = editor.update(Message::Pointer(window, Point::new(20.0, 10.0)));
        let _ = editor.update(Message::Pointer(window, Point::new(-1500.0, 10.0)));
        assert_eq!(editor.dock_hint(), Some(PaneKind::Inspector));
        let _ = editor.update(Message::Released(window));
        let _ = editor.update(Message::WindowClosed(window));
        assert!(editor.popped.is_empty());
        assert_eq!(panes(&editor).len(), 4);
    }

    #[test]
    fn a_dragged_number_is_one_step_and_shows_over_what_was_typed() {
        let (mut editor, _) = Editor::new();
        let circle = editor.document.add_node("curve.circle", [0.0, 0.0]);
        let radius = Target::Input(circle, "radius".into());
        let text = |editor: &Editor| editor.document.fields(&radius).unwrap().text(0, 0);
        let typed = |text: &str| Message::Component(radius.clone(), 0, 0, text.into());
        let dragged = |text: &str| Message::Dragged(radius.clone(), 0, 0, text.into());

        let _ = editor.update(Message::Pressed);
        let _ = editor.update(typed("-3"));
        assert_eq!(text(&editor), "0", "as far as it goes");
        assert!(!editor.typing.is_empty(), "what is typed stays meanwhile");
        let _ = editor.update(Message::Left(radius.clone(), 0, 0));
        assert!(editor.typing.is_empty());

        let _ = editor.update(typed("2."));
        let _ = editor.update(Message::Pressed);
        for at in ["2.1", "2.2", "2.3"] {
            let _ = editor.update(dragged(at));
        }
        assert_eq!(text(&editor), "2.3");
        assert!(editor.typing.is_empty());
        let _ = editor.update(Message::Undo);
        assert_eq!(text(&editor), "2");
    }

    #[test]
    fn an_image_which_was_picked_goes_to_the_node_it_was_picked_for() {
        let (mut editor, _) = Editor::new();
        let texture = editor.document.add_node("material.texture", [0.0, 0.0]);
        let image = |editor: &Editor| editor.document.input_text(texture, "image").unwrap().0;
        let bricks = editor.saving.folder().join("textures").join("bricks.png");
        let pick = |graph: &str, file: Option<&PathBuf>| {
            Message::ImagePicked(graph.into(), texture.raw(), "image".into(), file.cloned())
        };
        // What was typed and not committed gives way to what is picked.
        let _ = editor.update(Message::Edited(texture.raw(), "image".into(), "br".into()));
        let _ = editor.update(pick("tube", Some(&bricks)));
        assert_eq!(image(&editor), "textures/bricks.png");
        assert!(editor.edits.is_empty());
        assert_eq!(editor.folder, Some(editor.saving.folder().join("textures")));
        // Closing the dialog changes nothing.
        let _ = editor.update(pick("tube", None));
        assert_eq!(image(&editor), "textures/bricks.png");

        // Picked while another graph came to be edited: neither changes.
        let _ = editor.update(Message::Open("fence".into()));
        let before = editor.document.to_json();
        let _ = editor.update(pick(
            "tube",
            Some(&editor.saving.folder().join("other.png")),
        ));
        assert_eq!(editor.document.to_json(), before);
        assert!(editor.note.is_some());
    }

    #[test]
    fn another_image_of_light_is_as_bright_as_the_one_before() {
        let (mut editor, _) = Editor::new();
        editor.document.set_environment(None);
        // There is nothing to make brighter about the sky.
        let _ = editor.update(Message::Brightness(1.0));
        assert_eq!(editor.document.environment(), None);

        let file = |editor: &Editor, name: &str| Some(editor.saving.folder().join(name));
        let _ = editor.update(Message::LightPicked(file(&editor, "a.hdr")));
        assert_eq!(
            editor.document.environment(),
            Some(&EnvironmentImage::new("a.hdr"))
        );
        let _ = editor.update(Message::Brightness(-1.0));
        let _ = editor.update(Message::LightPicked(file(&editor, "b.hdr")));
        let image = editor.document.environment().unwrap();
        assert_eq!((image.path.as_str(), image.intensity), ("b.hdr", 500.0));
        let _ = editor.update(Message::LightPicked(None));
        assert_eq!(editor.document.environment().unwrap().path, "b.hdr");
        let _ = editor.update(Message::Sky);
        assert_eq!(editor.document.environment(), None);
    }

    #[test]
    fn closing_the_last_active_tab_edits_the_one_before() {
        let (mut editor, _) = Editor::new();
        let _ = editor.update(Message::Graphs(Graphs::New));
        let new = editor.document.current().to_string();
        assert_eq!(graphs(&editor), ["tube", new.as_str()]);
        let _ = editor.update(Message::TabClosed(1));
        assert_eq!((graphs(&editor), edited(&editor)), (vec!["tube"], "tube"));
    }

    fn press(character: &str, modifiers: iced::keyboard::Modifiers) -> iced::Event {
        use iced::keyboard::{self, Key, Location, key};
        let key = Key::Character(character.into());
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: key::Physical::Code(key::Code::KeyZ),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    #[test]
    fn keys_take_steps_back_unless_a_field_took_them() {
        use iced::{event::Status, keyboard::Modifiers};
        let window = window::Id::unique();
        let undo = |key, modifiers, status| key_event(press(key, modifiers), status, window);
        let (command, shift) = (Modifiers::COMMAND, Modifiers::SHIFT);
        assert!(matches!(
            undo("z", command, Status::Ignored),
            Some(Message::Undo)
        ));
        for (key, modifiers) in [("Z", command | shift), ("y", command)] {
            let message = undo(key, modifiers, Status::Ignored);
            assert!(matches!(message, Some(Message::Redo)), "{key}");
        }
        assert!(undo("z", Modifiers::empty(), Status::Ignored).is_none());
        assert!(undo("z", command, Status::Captured).is_none());
        // Saving works from a field as well.
        let save = undo("s", command, Status::Captured);
        assert!(matches!(save, Some(Message::File(File::Save))));
    }

    #[test]
    fn a_drag_is_one_step_and_the_next_press_starts_another() {
        let (mut editor, _) = Editor::new();
        let node = editor.document.graph().nodes().next().unwrap().0;
        let x = |editor: &Editor| editor.document.graph().node(node).unwrap().meta.position[0];
        let start = x(&editor);
        for _ in 0..2 {
            let _ = editor.update(Message::Pressed);
            for _ in 0..10 {
                let _ = editor.update(Message::Moved(Vector::new(1.0, 0.0), vec![node.raw()]));
            }
        }
        assert_eq!(x(&editor), start + 20.0);
        let _ = editor.update(Message::Undo);
        assert_eq!(x(&editor), start + 10.0);
        let _ = editor.update(Message::Undo);
        assert_eq!(x(&editor), start);
        assert!(!editor.document.can_undo());
        let _ = editor.update(Message::Redo);
        assert_eq!(x(&editor), start + 10.0);
    }

    #[test]
    fn a_step_is_shown_where_it_was_made() {
        let (mut editor, _) = Editor::new();
        let node = editor.document.graph().nodes().next().unwrap().0;
        let _ = editor.update(Message::Deleted(vec![node.raw()]));
        let _ = editor.update(Message::Open("fence".into()));
        let _ = editor.update(Message::Graphs(Graphs::New));
        assert_eq!(graphs(&editor), ["tube", "fence", "graph"]);

        // The new graph is gone, and its tab with it.
        let _ = editor.update(Message::Undo);
        assert_eq!(graphs(&editor), ["tube", "fence"]);
        assert_eq!(edited(&editor), "fence");
        // The node was deleted in another tab.
        let _ = editor.update(Message::Undo);
        assert_eq!(edited(&editor), "tube");
        assert!(editor.document.graph().node(node).is_some());
        // Also if that tab was closed since.
        let _ = editor.update(Message::Open("fence".into()));
        let _ = editor.update(Message::TabClosed(0));
        let _ = editor.update(Message::Redo);
        assert_eq!(edited(&editor), "tube");
        assert!(editor.document.graph().node(node).is_none());
        // Selecting it now must not keep it selected once it is gone.
        let _ = editor.update(Message::Undo);
        let _ = editor.update(Message::Selected(vec![node.raw()]));
        let _ = editor.update(Message::Redo);
        assert!(editor.active().selected.is_empty());
    }
}
