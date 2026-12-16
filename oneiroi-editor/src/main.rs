use std::collections::HashMap;

use iced::widget::{
    button, canvas, checkbox, column, container, markdown, pick_list, row, scrollable, shader,
    space, stack, text, text_input, tooltip,
};
use iced::{Center, Color, Element, Fill, Point, Theme, Vector};
use iced::{Subscription, Task};
use iced_nodegraph::{
    ColorQuad, EdgeStyle, Keymap, NodeGraph, NodeStyle, Pattern, PinDirection, PinRef,
    default_can_connect, default_edge_style, default_node_style, edge, node, node_header, pin,
};
use oneiroi_core::node::Card;
use oneiroi_core::shader::LodColors;
use oneiroi_editor::curve_edit::CurveEdit;
use oneiroi_editor::document::{
    CurveDrawing, Document, Fields, NEW_PORT, NodeView, PaletteEntry, Side, Target, parse_word,
};
use oneiroi_editor::gizmo_view::GizmoOverlay;
use oneiroi_editor::look::{self, PinLook};
use oneiroi_editor::preview::{Detail, Preview};
use oneiroi_editor::profile;
use oneiroi_graph::Note;
use oneiroi_graph::{Input, NodeId, NodeKind};
use oneiroi_nodes::curve::curve2d::INTERPOLATIONS;

/// How finely the preview draws surfaces, from fine to coarse, and last
/// as fine as a budget of triangles allows.
const DETAIL: [(&str, Detail); 5] = [
    ("finest", Detail::Pixels(4.0)),
    ("fine", Detail::Pixels(8.0)),
    ("coarse", Detail::Pixels(16.0)),
    ("coarsest", Detail::Pixels(32.0)),
    ("20k triangles", Detail::Triangles(20_000)),
];

/// How the preview can colour surfaces, by what the editor calls it.
const COLORS: [(&str, LodColors); 4] = [
    ("shaded", LodColors::Shaded),
    ("detail", LodColors::Detail),
    ("meshlets", LodColors::Meshlets),
    ("facing", LodColors::Facing),
];

/// Where a graph is saved to and loaded from, next to where the editor runs.
const FILE: &str = "graph.json";

fn main() -> iced::Result {
    env_logger::init();

    iced::application(Editor::new, Editor::update, Editor::view)
        .title("Oneiroi")
        .theme(Editor::theme)
        .window_size((1280.0, 720.0))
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
    NewGraph,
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
    Detail(usize),
    /// How surfaces are coloured, by the name of one of [`COLORS`].
    Colors(String),
    Save,
    Load,
    /// Whether the inspector shows the notes of the ports to edit.
    EditNotes(bool),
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
    /// Another element at the end of a list.
    AddElement(Target),
    RemoveElement(Target, usize),
    /// The points of a curve drawn at an input, moved, added or taken out.
    CurveEdited(u32, String, Vec<glam::Vec2>),
    /// How a curve drawn at an input gets from point to point.
    CurveInterpolation(u32, String, String),
    /// A curve drawn right at an input which takes one.
    DrawCurve(u32, String),
    /// A handle of the gizmo of a node dragged to a point.
    GizmoDragged(u32, usize, [f32; 3]),
    /// A link in documentation was clicked, which leads nowhere yet.
    Link,
    /// A frame of the run `ONEIROI_PROFILE=script` asks for.
    Script,
}

struct Editor {
    document: Document,
    selected: Vec<NodeId>,
    /// Pan and zoom of the graph.
    camera: (Point, f32),
    /// What is typed into an input and not committed yet.
    edits: HashMap<(NodeId, String), String>,
    /// What is typed into a number of an element, by its target, element
    /// and component. It is kept while it is typed, even when it is
    /// already set, so a number can be typed as `1.` on the way to `1.5`.
    typing: HashMap<(Target, usize, usize), String>,
    /// Counts up to aim the preview at the mesh again.
    frame: u64,
    /// What the last save, load or edit had to say.
    note: Option<String>,
    /// Which of [`DETAIL`] the preview uses.
    detail: usize,
    colors: LodColors,
    edit_notes: bool,
    /// The documentation shown in tooltips, parsed, by its markdown. Made
    /// anew after every update, since a view can only borrow it.
    docs: HashMap<String, markdown::Content>,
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
    /// When the preview started to turn by itself, in a run of
    /// `ONEIROI_PROFILE_ONLY=orbit`.
    spin: Option<std::time::Instant>,
    /// Whether the one phase is done.
    ended: bool,
}

/// How long the one phase of `ONEIROI_PROFILE_ONLY` runs.
const ONLY_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// When the preview which turns by itself is done, for the subscription to
/// look at without a message every frame.
static SPIN_UNTIL: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Saves a screenshot of the window as `profile-<name>.png` where the
/// editor runs.
fn save_screenshot(name: &'static str) -> Task<Message> {
    iced::window::latest().then(move |id| match id {
        Some(id) => iced::window::screenshot(id).map(move |shot| {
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
        }),
        None => Task::none(),
    })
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
    fn new() -> Self {
        Self {
            document: Document::example(),
            selected: Vec::new(),
            camera: (Point::ORIGIN, 1.0),
            edits: HashMap::new(),
            typing: HashMap::new(),
            frame: 0,
            note: None,
            detail: 1,
            colors: LodColors::Shaded,
            edit_notes: false,
            docs: HashMap::new(),
            script: Script::default(),
        }
        .with_docs()
    }

    fn with_docs(mut self) -> Self {
        self.parse_docs();
        self
    }

    /// Parses the documentation of everything on the screen which is not
    /// parsed yet, and forgets what is not on it anymore.
    fn parse_docs(&mut self) {
        let mut shown = std::collections::HashSet::new();
        for (id, _) in self.document.graph().nodes() {
            let Some(view) = self.document.view(id) else {
                continue;
            };
            shown.insert(node_tip(&view.title, &view.doc));
            // The same tips as the graph shows, or they are never found.
            for port in &view.inputs {
                shown.insert(look::input_tip(&self.document, port));
            }
            for port in &view.outputs {
                shown.insert(look::port_tip(&self.document, port));
            }
        }
        self.docs.retain(|doc, _| shown.contains(doc));
        for doc in shown {
            self.docs
                .entry(doc)
                .or_insert_with_key(|doc| markdown::Content::parse(doc));
        }
    }

    /// `doc` rendered, in a box to float over the graph.
    fn tip(&self, doc: &str) -> Element<'_, Message> {
        let content: Element<'_, Message> = match self.docs.get(doc) {
            Some(content) => markdown::view(
                content.items(),
                markdown::Settings::with_text_size(12, Theme::Dark),
            )
            .map(|_| Message::Link),
            None => text(doc.to_string()).size(12).into(),
        };
        container(content)
            .width(320)
            .padding([6, 8])
            .style(container::rounded_box)
            .into()
    }

    fn theme(&self) -> Theme {
        Theme::Dark
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let name = match &message {
            Message::Panned(..) => "update Panned",
            Message::Moved(..) => "update Moved",
            Message::Open(..) => "update Open",
            Message::Script => "update Script",
            Message::GizmoDragged(..) => "update GizmoDragged",
            _ => "update other",
        };
        let _span = profile::span(name);
        if let Message::Script = message {
            if let Ok(only) = std::env::var("ONEIROI_PROFILE_ONLY") {
                return self.script_only(&only);
            }
            return self.script();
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
                | Message::Frame
                | Message::Detail(..)
                | Message::Colors(..)
                | Message::GizmoDragged(..)
                | Message::Link
        );
        {
            let _span = profile::span("update.on");
            self.on(message);
        }
        if docs_change {
            let _span = profile::span("update.parse_docs");
            self.parse_docs();
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        match (profile::scripted(), self.script.spin) {
            // Only when the turn is done: until then nothing changes but
            // the camera, as when the user orbits with the mouse.
            (true, Some(_)) => iced::window::frames().filter_map(|_| {
                let until = (*SPIN_UNTIL.lock().unwrap())?;
                (std::time::Instant::now() >= until).then_some(Message::Script)
            }),
            (true, None) => iced::window::frames().map(|_| Message::Script),
            (false, _) => Subscription::none(),
        }
    }

    /// One frame of a run of just one phase, `ONEIROI_PROFILE_ONLY`: pan,
    /// zoom, drag, edit or orbit. Opens the graph like [`Self::script`],
    /// waits three seconds for a profiler to attach, runs the phase for
    /// [`ONLY_FOR`] and quits. Marks `phase start` and `phase end`.
    fn script_only(&mut self, only: &str) -> Task<Message> {
        use std::time::{Duration, Instant};
        let graph = std::env::var("ONEIROI_PROFILE_GRAPH").unwrap_or_else(|_| "fence".into());
        let since = *self.script.since.get_or_insert_with(Instant::now);
        let elapsed = since.elapsed();
        self.script.step += 1;
        match self.script.step {
            _ if elapsed < Duration::from_secs(2) => {
                self.script.step = 0;
                Task::none()
            }
            1 => {
                profile::mark(format!("script: open {graph}"));
                let open = self.update(Message::Open(graph.clone()));
                if self.document.current() != graph {
                    profile::mark(format!("script: there is no graph {graph}"));
                    return iced::exit();
                }
                open
            }
            2 => {
                let drawn = self.document.session().lock().unwrap().drawn_with.is_some();
                if !drawn && elapsed < Duration::from_secs(22) {
                    self.script.step = 1;
                } else {
                    profile::mark(format!("script: {graph} drawn = {drawn}"));
                    self.script.phase = Some(Instant::now());
                }
                Task::none()
            }
            3 => {
                // Waiting for the profiler.
                if self.script.phase.unwrap().elapsed() < Duration::from_secs(3) {
                    self.script.step = 2;
                    return Task::none();
                }
                if only == "edit" {
                    let found = self.document.graph().nodes().find_map(|(id, _)| {
                        let gizmo = self.document.gizmo(id)?;
                        Some((id, gizmo.handles.first()?.at))
                    });
                    match found {
                        Some((node, at)) => {
                            profile::mark(format!("script: edit gizmo of node {}", node.raw()));
                            self.script.edit = Some((node.raw(), 0, at));
                            let _ = self.update(Message::Selected(vec![node.raw()]));
                        }
                        None => profile::mark("script: no gizmo to edit"),
                    }
                }
                profile::report("before");
                profile::mark(format!("phase start: {only}"));
                std::hint::black_box(profile::sampled_phase_start());
                let now = Instant::now();
                self.script.phase = Some(now);
                if only == "orbit" {
                    self.script.spin = Some(now);
                    *SPIN_UNTIL.lock().unwrap() = Some(now + ONLY_FOR);
                }
                Task::none()
            }
            _ => {
                let phase = self.script.phase.unwrap();
                if phase.elapsed() >= ONLY_FOR + Duration::from_millis(1500) {
                    return iced::exit();
                }
                if phase.elapsed() >= ONLY_FOR {
                    if !self.script.ended {
                        std::hint::black_box(profile::sampled_phase_end());
                        profile::mark(format!("phase end: {only}"));
                        profile::report(only);
                        self.script.ended = true;
                        self.script.spin = None;
                    }
                    return Task::none();
                }
                let (position, zoom) = self.camera;
                let t = phase.elapsed().as_secs_f32();
                match only {
                    "pan" => self.update(Message::Panned(
                        Point::new(position.x + 2.0 * (t * 2.0).cos(), position.y + 1.0),
                        zoom,
                    )),
                    "zoom" => self.update(Message::Panned(position, 1.0 + 0.5 * (t * 2.0).sin())),
                    "drag" => {
                        let first = self.document.graph().nodes().next().map(|(id, _)| id.raw());
                        match first {
                            Some(node) => self.update(Message::Moved(
                                Vector::new(2.0 * (t * 3.0).cos(), 0.5),
                                vec![node],
                            )),
                            None => Task::none(),
                        }
                    }
                    "edit" => match self.script.edit {
                        Some((node, handle, at)) => {
                            let to = [at[0] + 0.1 * (t * 3.0).sin(), at[1], at[2]];
                            self.update(Message::GizmoDragged(node, handle, to))
                        }
                        None => Task::none(),
                    },
                    _ => Task::none(),
                }
            }
        }
    }

    /// One frame of the scripted run: settle, open a graph
    /// (`ONEIROI_PROFILE_GRAPH`, the fence if unset) and wait until it is
    /// drawn, pan, zoom, drag a node, orbit the preview close up, quit.
    /// Screenshots are saved of the whole graph and of the close up.
    fn script(&mut self) -> Task<Message> {
        use std::time::{Duration, Instant};
        const PAN: u32 = 240;
        const ZOOM: u32 = 120;
        const DRAG: u32 = 120;
        const EDIT: u32 = 120;
        const ORBIT: u32 = 360;
        /// Frames to wait before a screenshot, for the detail to settle.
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
                save_screenshot("overview")
            }
            step if step < panned => {
                let (position, zoom) = self.camera;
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
                let (position, zoom) = self.camera;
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
                // The first handle of a gizmo there is, selected as if the
                // user clicked its node.
                let found = self.document.graph().nodes().find_map(|(id, _)| {
                    let gizmo = self.document.gizmo(id)?;
                    let handle = gizmo.handles.first()?;
                    Some((id, handle.at))
                });
                match found {
                    Some((node, at)) => {
                        profile::mark(format!("script: edit gizmo of node {}", node.raw()));
                        self.script.edit = Some((node.raw(), 0, at));
                        self.update(Message::Selected(vec![node.raw()]))
                    }
                    None => {
                        profile::mark("script: no gizmo to edit");
                        Task::none()
                    }
                }
            }
            step if step < edited => {
                let Some((node, handle, at)) = self.script.edit else {
                    return Task::none();
                };
                // Back and forth along x by up to a tenth of a unit.
                let t = (step - dragged) as f32 / EDIT as f32 * std::f32::consts::TAU;
                let to = [at[0] + 0.1 * t.sin(), at[1], at[2]];
                self.update(Message::GizmoDragged(node, handle, to))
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
                save_screenshot("close")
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
                self.selected.retain(|node| !nodes.contains(node));
            }
            Message::Selected(nodes) => {
                self.selected = nodes.into_iter().map(NodeId::from).collect();
                self.typing.clear();
            }
            Message::Panned(position, zoom) => self.camera = (position, zoom),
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
                let (pan, zoom) = self.camera;
                let position = [300.0 / zoom - pan.x, 200.0 / zoom - pan.y];
                let node = self.document.add(entry.kind, position);
                self.selected = vec![node];
            }
            Message::Open(name) => {
                if self.document.open(&name) {
                    self.switched();
                }
            }
            Message::NewGraph => {
                self.document.new_graph();
                self.switched();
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
            Message::Detail(detail) => {
                self.detail = detail;
                // A budget needs some frames to find its detail.
                self.document.session().lock().unwrap().settling = 30;
            }
            Message::Colors(name) => {
                if let Some((_, colors)) = COLORS.iter().find(|(known, _)| *known == name) {
                    self.colors = *colors;
                }
            }
            Message::Save => {
                self.note = Some(match std::fs::write(FILE, self.document.to_json()) {
                    Ok(()) => format!("saved to {FILE}"),
                    Err(error) => format!("could not save to {FILE}: {error}"),
                });
            }
            Message::Load => {
                let loaded = std::fs::read_to_string(FILE)
                    .map_err(|error| error.to_string())
                    .and_then(|json| Document::from_json(&json).map_err(|error| error.to_string()));
                self.note = Some(match loaded {
                    Ok(document) => {
                        self.document = document;
                        self.switched();
                        format!("loaded {FILE}")
                    }
                    Err(error) => format!("could not load {FILE}: {error}"),
                });
            }
            Message::EditNotes(edit) => self.edit_notes = edit,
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
                Some(NodeKind::Join) => self.document.move_part(node.into(), &port, by),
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
            Message::GizmoDragged(node, index, to) => {
                let node = NodeId::from(node);
                if let Some(handle) = self
                    .document
                    .gizmo(node)
                    .and_then(|gizmo| gizmo.handles.get(index).cloned())
                {
                    self.document.drag_gizmo(node, &handle, to);
                }
            }
            Message::Link | Message::Script => {}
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
    fn switched(&mut self) {
        self.selected.clear();
        self.edits.clear();
        self.camera = (Point::ORIGIN, 1.0);
        self.frame += 1;
    }

    fn view(&self) -> Element<'_, Message> {
        let _span = profile::span("view");
        let status = self.note.clone().unwrap_or_else(|| {
            let _span = profile::span("view.status");
            self.document.status()
        });
        let palette = {
            let _span = profile::span("view.palette");
            self.document.palette()
        };
        let toolbar = row![
            pick_list(
                Some(self.document.current().to_string()),
                self.document.graphs(),
                |name| name.clone()
            )
            .on_select(Message::Open),
            button("New graph").on_press(Message::NewGraph),
            pick_list(None::<PaletteEntry>, palette, |entry| entry.to_string())
                .placeholder("Add node")
                .on_select(Message::Add),
            button("Save").on_press(Message::Save),
            button("Load").on_press(Message::Load),
            button("Frame").on_press(Message::Frame),
            text(status).size(13),
        ]
        .spacing(8)
        .align_y(Center);
        let legend = text(
            "●  one     [●]  a list     {●}  a list of lists     filled: exactly this type     ring: any type of a trait     dotted link: instances copied",
        )
        .size(11)
        .color(Color::from_rgb(0.6, 0.6, 0.65));

        let preview = shader(Preview {
            session: self.document.session(),
            frame: self.frame,
            detail: DETAIL[self.detail].1,
            colors: self.colors,
            orbit: self.script.orbit,
            spin: self.script.spin,
        })
        .width(Fill)
        .height(Fill);
        // The gizmo of the selected node, over the preview.
        let gizmo = self
            .selected
            .first()
            .and_then(|node| Some((*node, self.document.gizmo(*node)?)))
            .filter(|(_, gizmo)| !gizmo.handles.is_empty() || !gizmo.guides.is_empty());
        let preview: Element<'_, Message> = match gizmo {
            Some((node, gizmo)) => {
                let overlay: Element<'_, (usize, [f32; 3])> = canvas(GizmoOverlay {
                    gizmo,
                    session: self.document.session(),
                })
                .width(Fill)
                .height(Fill)
                .into();
                let overlay =
                    overlay.map(move |(handle, to)| Message::GizmoDragged(node.raw(), handle, to));
                stack![preview, overlay].into()
            }
            None => preview.into(),
        };

        let mut detail = row![text("Detail").size(12)].spacing(4).align_y(Center);
        for (index, (label, _)) in DETAIL.into_iter().enumerate() {
            let button = button(text(label).size(11)).padding([1, 6]);
            detail = detail.push(match index == self.detail {
                true => button,
                false => button.on_press(Message::Detail(index)),
            });
        }
        // Coloured by how fine a patch is drawn, or by what it is drawn in.
        let names: Vec<String> = COLORS.iter().map(|(name, _)| name.to_string()).collect();
        let picked = COLORS
            .iter()
            .find(|(_, colors)| *colors == self.colors)
            .map(|(name, _)| name.to_string());
        let detail = detail.push(
            pick_list(picked, names, |name: &String| name.clone())
                .text_size(11)
                .padding([1, 6])
                .on_select(Message::Colors),
        );

        let preview = column![preview, detail].spacing(4);

        // The inspector has to come before the graph: a key typed into one
        // of its fields is then taken by the field, and the graph only
        // treats it as a shortcut (like deleting the selection) otherwise.
        let inspector = {
            let _span = profile::span("view.inspector");
            self.inspector()
        };
        let side = column![preview, inspector].spacing(8).width(420);
        let graph = {
            let _span = profile::span("view.graph");
            self.graph()
        };
        let content = row![side, column![toolbar, legend, graph].spacing(8)].spacing(8);
        container(content).padding(8).into()
    }

    fn graph(&self) -> Element<'_, Message> {
        let document = &self.document;
        let mut graph: NodeGraph<'_, u32, String, PinLook, Message, iced::Renderer, String> =
            NodeGraph::default()
                .view(self.camera.0, self.camera.1)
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
            let Some(view) = document.view(id) else {
                continue;
            };
            let displayed = document.displayed() == Some(id);
            let broken = !view.known || document.error().is_some_and(|e| e.node == Some(id));

            let header = node_header(
                container(
                    row![
                        tooltip(
                            text(view.title.clone()).size(13).color(Color::WHITE),
                            self.tip(&node_tip(&view.title, &view.doc)),
                            tooltip::Position::Top,
                        ),
                        space::horizontal(),
                        button(text(if displayed { "shown" } else { "show" }).size(11))
                            .padding([1, 6])
                            .on_press(Message::Display(id.raw())),
                    ]
                    .align_y(Center),
                )
                .padding([4, 8]),
                if displayed {
                    Color::from_rgb(0.15, 0.35, 0.6)
                } else {
                    Color::BLACK
                },
                1.0,
            );

            let mut pins = column![].spacing(4);
            for port in &view.inputs {
                let tip = self.tip(&look::input_tip(document, port));
                let missing = port.required && !data.inputs.contains_key(&port.name);
                let label = text(port.label.clone()).size(12);
                let label = match missing {
                    true => label.color(look::MISSING),
                    false => label,
                };
                let label = container(label).padding(iced::Padding::ZERO.left(6));
                let label = tooltip(label, tip, tooltip::Position::Left);
                let look = look::input_look(document, port);
                pins = pins.push(
                    container(pin!(Left, input_pin(&port.name), label, Input, look))
                        .width(Fill)
                        .align_left(Fill),
                );
            }
            for port in &view.outputs {
                let tip = self.tip(&look::port_tip(document, port));
                let label = container(text(port.label.clone()).size(12))
                    .padding(iced::Padding::ZERO.right(6));
                let label = tooltip(label, tip, tooltip::Position::Right);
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
                    .selected(self.selected.contains(&id))
                    .style(move |theme, status| {
                        let base = default_node_style(theme, status);
                        if broken {
                            NodeStyle {
                                border_color: ColorQuad::solid(Color::from_rgb(0.9, 0.2, 0.2)),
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
                    // which goes through a conversion dotted, like instances
                    // copied into their shape: both cost work for every element.
                    let converts = document.converts(*node, output, id, name);
                    let edge = match (each, converts) {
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

        container(graph).width(Fill).height(Fill).into()
    }

    /// The inputs of the selected node, to type values into.
    fn inspector(&self) -> Element<'_, Message> {
        let selected = self.selected.first().copied();
        let notes = checkbox(self.edit_notes)
            .label("notes")
            .text_size(11)
            .on_toggle(Message::EditNotes);
        let Some((node, view)) = selected.and_then(|node| Some((node, self.document.view(node)?)))
        else {
            // Without a node, what the graph says about itself where it is
            // used in another.
            let mut rows = column![row![
                text("Select a node to edit its inputs.").size(13),
                space::horizontal(),
                notes
            ]]
            .spacing(6);
            if self.edit_notes {
                let doc = self.document.about().doc.clone().unwrap_or_default();
                rows = rows.push(
                    text_input(
                        "What this graph does, where it is used as a node (markdown)",
                        doc,
                    )
                    .size(12)
                    .on_input(Message::GraphDoc),
                );
            }
            return container(rows).height(260).into();
        };

        let title = tooltip(
            text(view.title.clone()).size(15),
            self.tip(&node_tip(&view.title, &view.doc)),
            tooltip::Position::Bottom,
        );
        let mut rows = column![row![title, space::horizontal(), notes].align_y(Center)].spacing(6);
        if let Some(NodeKind::Join) = self.kind(node) {
            return container(scrollable(
                self.parts_of_join(node, &view, rows)
                    .padding(iced::Padding::ZERO.right(14)),
            ))
            .height(260)
            .into();
        }
        if let Some(kind @ (NodeKind::Input | NodeKind::Output)) = self.kind(node) {
            return container(scrollable(
                self.ports_of_graph(node, &kind, rows)
                    .padding(iced::Padding::ZERO.right(14)),
            ))
            .height(260)
            .into();
        }
        for port in &view.inputs {
            let key = (node, port.name.clone());
            let (stored, editable) = self
                .document
                .input_text(node, &port.name)
                .unwrap_or_default();
            let label = tooltip(
                text(port.label.clone()).size(12).width(150),
                self.tip(&look::input_tip(&self.document, port)),
                tooltip::Position::Right,
            );

            let choice = self.document.input_choice(node, &port.name);
            let fields = self
                .document
                .fields(&Target::Input(node, port.name.clone()));
            let drawing = self.document.curve_drawing(node, &port.name);
            // A list, a vector or a curve gets a line of its own, under its
            // label.
            let stacked = drawing.is_some()
                || fields
                    .as_ref()
                    .is_some_and(|fields| fields.card != Card::One || fields.components.len() > 1);
            let field: Element<'_, Message> = if let Some(drawing) = drawing {
                self.curve_field(node, &port.name, drawing)
            } else if self.document.can_draw_curve(node, &port.name) {
                button(text("draw a curve").size(11))
                    .padding([1, 6])
                    .on_press(Message::DrawCurve(node.raw(), port.name.clone()))
                    .into()
            } else if let Some((choices, picked)) = choice {
                let name = port.name.clone();
                let picked = choices[picked].clone();
                pick_list(Some(picked), choices, |choice: &String| choice.clone())
                    .text_size(12)
                    .on_select(move |choice| Message::Chosen(node.raw(), name.clone(), choice))
                    .into()
            } else if let Some(fields) = fields {
                self.value_fields(Target::Input(node, port.name.clone()), fields)
            } else if editable {
                let name = port.name.clone();
                let shown = self.edits.get(&key).cloned().unwrap_or(stored);
                text_input("", shown)
                    .size(12)
                    .on_input(move |text| Message::Edited(node.raw(), name.clone(), text))
                    .on_submit(Message::Committed(node.raw(), port.name.clone()))
                    .into()
            } else {
                text(stored).size(12).width(Fill).into()
            };
            let small = |label: &'static str, message| {
                button(text(label).size(11))
                    .padding([1, 6])
                    .on_press(message)
            };
            // An exposed input is a parameter of the graph, which is what
            // another graph sees of it as an input.
            let exposed = self.document.is_exposed(node, &port.name);
            let expose = small(
                if exposed { "exposed" } else { "expose" },
                Message::Expose(node.raw(), port.name.clone()),
            );
            let reset = small("reset", Message::Reset(node.raw(), port.name.clone()));
            // A graph can run once for each element of what is linked.
            let middle: Element<'_, Message> = if self.document.can_be_each(node, &port.name) {
                let each = self.document.is_each(node, &port.name);
                small(
                    if each { "each element" } else { "all at once" },
                    Message::Each(node.raw(), port.name.clone()),
                )
                .into()
            } else {
                expose.into()
            };
            rows = match stacked {
                true => rows.push(
                    column![
                        row![label, space::horizontal(), middle, reset]
                            .spacing(6)
                            .align_y(Center),
                        container(field).padding(iced::Padding::ZERO.left(8)),
                    ]
                    .spacing(3),
                ),
                false => rows.push(row![label, field, middle, reset].spacing(6).align_y(Center)),
            };
            if self.edit_notes {
                rows = rows.push(self.note_fields(node, Side::Input, port));
            }
        }
        for port in &view.outputs {
            let label = tooltip(
                text(port.label.clone()).size(12).width(Fill),
                self.tip(&look::port_tip(&self.document, port)),
                tooltip::Position::Right,
            );
            // An exported output is one of the whole graph.
            let exported = self.document.is_output(node, &port.name);
            let export = button(text(if exported { "exported" } else { "export" }).size(11))
                .padding([1, 6])
                .on_press(Message::Export(node.raw(), port.name.clone()));
            rows = rows.push(row![label, export].spacing(6).align_y(Center));
            if self.edit_notes {
                rows = rows.push(self.note_fields(node, Side::Output, port));
            }
        }
        container(scrollable(rows.padding(iced::Padding::ZERO.right(14))))
            .height(260)
            .into()
    }

    /// The parts of a join in their order: to move and to take away.
    fn parts_of_join<'a>(
        &'a self,
        node: NodeId,
        view: &NodeView,
        mut rows: iced::widget::Column<'a, Message>,
    ) -> iced::widget::Column<'a, Message> {
        let small = |label: &'static str, message| {
            button(text(label).size(11))
                .padding([1, 6])
                .on_press(message)
        };
        let parts: Vec<_> = view
            .inputs
            .iter()
            .filter(|port| port.name != NEW_PORT)
            .collect();
        if parts.is_empty() {
            rows =
                rows.push(text("Link outputs to the + pin to join them, in that order.").size(12));
        }
        let raw = node.raw();
        for part in parts {
            rows = rows.push(
                row![
                    text(part.label.clone()).size(12),
                    space::horizontal(),
                    small("up", Message::PortMoved(raw, part.name.clone(), -1)),
                    small("down", Message::PortMoved(raw, part.name.clone(), 1)),
                    small("remove", Message::PortRemoved(raw, part.name.clone())),
                ]
                .spacing(6)
                .align_y(Center),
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
        mut rows: iced::widget::Column<'a, Message>,
    ) -> iced::widget::Column<'a, Message> {
        let small = |label: &'static str, message| {
            button(text(label).size(11))
                .padding([1, 6])
                .on_press(message)
        };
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
            rows = rows.push(text(hint).size(12));
        }
        for name in names {
            let edited = self.edits.get(&(node, format!("name:{name}"))).cloned();
            let (raw, port) = (node.raw(), name.clone());
            let field = text_input("name", edited.unwrap_or_else(|| name.clone()))
                .size(12)
                .width(150)
                .on_input(move |text| Message::PortName(raw, port.clone(), text))
                .on_submit(Message::PortRenamed(raw, name.clone()));
            let mut row = row![field].spacing(6).align_y(Center);
            // What a parameter starts at, under its name if it is a list or
            // a vector.
            let mut below = None;
            if *kind == NodeKind::Input
                && let Some(fields) = self.document.fields(&Target::Param(name.clone()))
            {
                let stacked = fields.card != Card::One || fields.components.len() > 1;
                let fields = self.value_fields(Target::Param(name.clone()), fields);
                match stacked {
                    true => {
                        row = row.push(space::horizontal());
                        below = Some(container(fields).padding(iced::Padding::ZERO.left(8)));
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
                    text_input("default", default)
                        .size(12)
                        .on_input(move |text| Message::ParamDefault(raw, param.clone(), text))
                        .on_submit(Message::ParamDefaultCommitted(raw, name.clone())),
                );
            } else {
                row = row.push(space::horizontal());
            }
            row = row
                .push(small("up", Message::PortMoved(raw, name.clone(), -1)))
                .push(small("down", Message::PortMoved(raw, name.clone(), 1)))
                .push(small("remove", Message::PortRemoved(raw, name.clone())));
            rows = rows.push(row);
            if let Some(below) = below {
                rows = rows.push(below);
            }
        }
        rows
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
        let editor: Element<'_, Vec<glam::Vec2>> =
            canvas(CurveEdit { drawing }).width(Fill).height(110).into();
        let editor =
            editor.map(move |points| Message::CurveEdited(node.raw(), name.clone(), points));
        let mut column = column![editor].spacing(4);
        if inline {
            let name = input.to_string();
            let choices: Vec<String> = INTERPOLATIONS
                .iter()
                .map(|choice| choice.to_string())
                .collect();
            column = column.push(
                row![
                    text("interpolation").size(11),
                    pick_list(Some(picked), choices, |choice: &String| choice.clone())
                        .text_size(11)
                        .on_select(move |choice| Message::CurveInterpolation(
                            node.raw(),
                            name.clone(),
                            choice
                        )),
                ]
                .spacing(6)
                .align_y(Center),
            );
        }
        column = column
            .push(text("drag a point, click to add one, right click to take one out").size(10));
        column.into()
    }

    /// A field for every number of every element of `target`: in a row for
    /// a single element, or in a table with a row per element, to take
    /// out, and a button for another one.
    fn value_fields(&self, target: Target, fields: Fields) -> Element<'_, Message> {
        const INDEX: u32 = 22;
        // As wide as the button which takes an element out.
        const REMOVE: u32 = 24;
        let Fields {
            components,
            elements,
            card,
        } = fields;
        let input = |element: usize, component: usize, stored: &str| -> Element<'_, Message> {
            let key = (target.clone(), element, component);
            let typed = self.typing.get(&key);
            let scalar = components[component].scalar;
            let invalid = typed.is_some_and(|typed| parse_word(typed, scalar).is_none());
            let target = target.clone();
            text_input("", typed.map_or(stored, String::as_str).to_string())
                .size(12)
                .width(Fill)
                .padding([2, 4])
                .on_input(move |text| Message::Component(target.clone(), element, component, text))
                .style(move |theme: &Theme, status| {
                    let mut style = text_input::default(theme, status);
                    if invalid {
                        style.border.color = theme.palette().danger.base.color;
                    }
                    style
                })
                .into()
        };
        let label = |component: &oneiroi_editor::document::Component| {
            text(component.label.clone())
                .size(11)
                .color(look::axis_color(component.axis))
        };

        if card == Card::One {
            let mut line = row![].spacing(4).align_y(Center);
            for (index, (component, stored)) in components.iter().zip(&elements[0]).enumerate() {
                if !component.label.is_empty() {
                    line = line.push(label(component));
                }
                line = line.push(input(0, index, stored));
            }
            return line.into();
        }

        let mut table = column![].spacing(2);
        if components
            .iter()
            .any(|component| !component.label.is_empty())
            && !elements.is_empty()
        {
            let mut header = row![space().width(INDEX)].spacing(4);
            for component in &components {
                header = header.push(container(label(component)).width(Fill).padding([0, 4]));
            }
            table = table.push(header.push(space().width(REMOVE)));
        }
        for (element, numbers) in elements.iter().enumerate() {
            let mut line = row![text((element + 1).to_string()).size(11).width(INDEX)]
                .spacing(4)
                .align_y(Center);
            for (component, stored) in numbers.iter().enumerate() {
                line = line.push(input(element, component, stored));
            }
            line = line.push(
                button(text("×").size(11).center())
                    .width(REMOVE)
                    .padding([1, 0])
                    .style(button::text)
                    .on_press(Message::RemoveElement(target.clone(), element)),
            );
            table = table.push(line);
        }
        let count = match elements.len() {
            0 => "empty".to_string(),
            1 => "1 element".to_string(),
            len => format!("{len} elements"),
        };
        table = table.push(
            row![
                space().width(INDEX),
                button(text("+ add").size(11))
                    .padding([1, 6])
                    .on_press(Message::AddElement(target.clone())),
                text(count).size(11),
            ]
            .spacing(6)
            .align_y(Center),
        );
        table.width(Fill).into()
    }

    /// Fields for another name of `port` and how this node uses it. Left
    /// empty, the port is described as its node describes it.
    fn note_fields(
        &self,
        node: NodeId,
        side: Side,
        port: &oneiroi_editor::document::PortView,
    ) -> Element<'_, Message> {
        let note = self.document.note(node, side, &port.name);
        let name = port.name.clone();
        let label = text_input(port.label.clone(), note.label.unwrap_or_default())
            .size(11)
            .width(150)
            .on_input(move |label| Message::NoteLabel(node.raw(), side, name.clone(), label));
        let name = port.name.clone();
        let doc = text_input(
            "How it is used here (markdown)",
            note.doc.unwrap_or_default(),
        )
        .size(11)
        .on_input(move |doc| Message::NoteDoc(node.raw(), side, name.clone(), doc));
        row![label, doc].spacing(6).padding([0, 0]).into()
    }
}
