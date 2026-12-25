//! The handles of the node in the inspector, over the scene.

use std::collections::BTreeMap;

use godot::{
    classes::{
        Camera3D, Control, EditorInterface, EditorPlugin, InputEvent, InputEventKey,
        InputEventMouseButton, InputEventMouseMotion, InputEventWithModifiers,
        editor_plugin::AfterGuiInput,
    },
    global::{Key, MouseButton},
    prelude::*,
};
use oneiroi::{
    glam::Vec2,
    graph::{Library, NodeId},
};
use oneiroi_document::{GizmoState, GizmoView, Held, Lens, Mark, Moves, Paint, Target, Tint};

use super::{OneiroiGraphEditor, in_editor};
use crate::{
    draw::{clip_from_world, matrix},
    instance::OneiroiInstance,
    library::Nobody,
    runtime::Runtime,
};

/// How many views of the scene Godot can show at once.
const VIEWS: i32 = 4;

/// What is done with the handles.
#[derive(Default)]
pub struct Handles {
    state: GizmoState,
    /// The view the mouse is in and where it is there, in pixels of a plain screen.
    mouse: Option<(InstanceId, Vec2)>,
    /// What to go back to while one is dragged.
    before: Option<Before>,
    /// Who asks to draw them.
    plugin: Option<Gd<EditorPlugin>>,
    /// The instance which was picked in the scene last.
    picked: Option<InstanceId>,
}

/// How everything was when a drag began.
struct Before {
    library: Library,
    /// The parameters of the instance which were set.
    params: Option<(Gd<OneiroiInstance>, BTreeMap<String, Variant>)>,
}

fn plain(at: Vector2, scale: f32) -> Vec2 {
    Vec2::new(at.x, at.y) / scale
}

/// The view of the scene `camera` is of, and its size.
fn view_of(camera: &Gd<Camera3D>) -> Option<(InstanceId, Vector2)> {
    let view = camera.get_viewport()?.get_parent()?;
    let size = view.clone().try_cast::<Control>().ok()?.get_size();
    Some((view.get_parent()?.instance_id(), size))
}

fn held(event: &Gd<InputEventWithModifiers>) -> Held {
    let mut held = Held {
        shift: event.is_shift_pressed(),
        control: event.is_command_or_control_pressed(),
    };
    // The key itself is not one of its own modifiers.
    if let Ok(key) = event.clone().try_cast::<InputEventKey>() {
        match key.get_keycode() {
            Key::SHIFT => held.shift = key.is_pressed(),
            Key::CTRL | Key::META => held.control = key.is_pressed(),
            _ => {}
        }
    }
    held
}

impl OneiroiGraphEditor {
    pub fn set_plugin(&mut self, plugin: Option<Gd<EditorPlugin>>) {
        self.handles.plugin = plugin;
    }

    /// The handles are over what `instance` shows, if it shows the open graph.
    pub fn pick_instance(&mut self, instance: &Gd<OneiroiInstance>) {
        self.handles.picked = Some(instance.instance_id());
    }

    pub(super) fn draw_handles_again(&self) {
        if let Some(plugin) = &self.handles.plugin {
            plugin.update_overlays();
        }
    }

    /// The node in the inspector: with another object there, the scene is edited.
    fn handled(&self) -> Option<NodeId> {
        let values = self.values.as_ref()?;
        let inspector = EditorInterface::singleton().get_inspector()?;
        let inspected = inspector.get_edited_object()?;
        (inspected.instance_id() == values.instance_id()).then(|| values.bind().node())
    }

    /// The instance which was picked if it shows the open graph, or else the first which
    /// does.
    pub(super) fn seen_in(&self) -> Option<Gd<OneiroiInstance>> {
        let (library, document) = self.opened.as_ref()?;
        let shows = |instance: &Gd<OneiroiInstance>| {
            let shown = instance.bind().shown();
            shown.is_some_and(|(of, graph)| of == *library && graph == document.current())
                && instance.is_visible_in_tree()
        };
        let mut nodes = Runtime::running(|runtime| runtime.nodes()).unwrap_or_default();
        nodes.sort_by_key(|node| (Some(*node) != self.handles.picked, *node));
        let nodes = nodes.into_iter();
        let mut instances =
            nodes.filter_map(|node| Gd::<OneiroiInstance>::try_from_instance_id(node).ok());
        instances.find(shows)
    }

    /// Calls `act` with the handles as `camera` sees them, if there are some.
    fn with_handles<R>(
        &mut self,
        camera: &Gd<Camera3D>,
        size: Vector2,
        act: impl FnOnce(&GizmoView<'_, Nobody>, &mut GizmoState) -> R,
    ) -> Option<R> {
        let node = self.handled()?;
        let instance = self.seen_in()?;
        let (_, document) = self.opened.as_mut()?;
        document.see_with(instance.bind().set_words());
        let gizmo = document.gizmo(node)?;
        if gizmo.handles.is_empty() && gizmo.guides.is_empty() {
            return None;
        }
        let place = document.placement_within(node, self.preview);
        let lens = Lens::new(
            clip_from_world(camera),
            matrix(camera.get_camera_transform()),
            plain(size, self.scale),
        );
        let lens = lens.within(matrix(instance.get_global_transform()));
        let view = GizmoView {
            document,
            node,
            gizmo,
            lens: lens.placed(&place),
        };
        Some(act(&view, &mut self.handles.state))
    }

    /// Something happened over the scene. Returns whether it was for a handle.
    pub fn on_scene_input(
        &mut self,
        camera: &Gd<Camera3D>,
        event: Gd<InputEvent>,
    ) -> AfterGuiInput {
        let used = match event.try_cast::<InputEventWithModifiers>() {
            Ok(event) => {
                let follows = self.handles.state.hold(held(&event));
                match event.try_cast::<InputEventMouseButton>() {
                    Ok(event) => self.on_scene_button(camera, &event),
                    Err(event) => match event.try_cast::<InputEventMouseMotion>() {
                        Ok(event) => self.on_scene_motion(camera, &event),
                        Err(event) => {
                            let key = event.try_cast::<InputEventKey>();
                            let key = key.ok().filter(|key| key.is_pressed());
                            match key.map(|key| key.get_keycode()) {
                                Some(Key::ESCAPE) => self.cancel_drag(),
                                // It snaps right away, without waiting for the mouse.
                                _ if follows => self.follow_mouse(camera),
                                _ => false,
                            }
                        }
                    },
                }
            }
            Err(_) => false,
        };
        match used {
            true => AfterGuiInput::STOP,
            false => AfterGuiInput::PASS,
        }
    }

    fn on_scene_button(
        &mut self,
        camera: &Gd<Camera3D>,
        event: &Gd<InputEventMouseButton>,
    ) -> bool {
        let Some((view, size)) = view_of(camera) else {
            return false;
        };
        let at = plain(event.get_position(), self.scale);
        self.handles.mouse = Some((view, at));
        match (event.get_button_index(), event.is_pressed()) {
            (MouseButton::LEFT, true) => {
                let shift = event.is_shift_pressed();
                let taken = self.with_handles(camera, size, |view, state| {
                    // Without shift, a click on nothing is for the scene.
                    view.press(state, at) || (shift && view.press_rectangle(state, at))
                });
                if self.handles.state.drags() {
                    self.begin_drag();
                }
                self.draw_handles_again();
                let taken = taken.unwrap_or(false);
                if !taken && !event.is_alt_pressed() {
                    self.begin_click(view, event.get_position());
                }
                taken
            }
            (MouseButton::LEFT, false) if self.handles.state.is_busy() => {
                let last =
                    self.with_handles(camera, size, |view, state| view.release(state, Some(at)));
                self.drag(last.flatten());
                self.end_drag();
                self.draw_handles_again();
                true
            }
            (MouseButton::LEFT, false) => {
                let adds = event.is_shift_pressed() || event.is_command_or_control_pressed();
                self.end_click(camera, (view, size), event.get_position(), adds);
                false
            }
            (MouseButton::RIGHT, true) => self.cancel_drag(),
            _ => false,
        }
    }

    /// Godot joins what the mouse does in a frame, so this is one edit for each.
    fn on_scene_motion(
        &mut self,
        camera: &Gd<Camera3D>,
        event: &Gd<InputEventMouseMotion>,
    ) -> bool {
        let Some((view, size)) = view_of(camera) else {
            return false;
        };
        let at = plain(event.get_position(), self.scale);
        self.handles.mouse = Some((view, at));
        let seen = self.with_handles(camera, size, |view, state| view.hover(state, Some(at)));
        if seen == Some(true) {
            self.follow_mouse(camera);
            self.draw_handles_again();
        }
        self.handles.state.is_busy()
    }

    /// Drags what is dragged to where the mouse is.
    fn follow_mouse(&mut self, camera: &Gd<Camera3D>) -> bool {
        let Some(((_, size), (_, at))) = view_of(camera).zip(self.handles.mouse) else {
            return false;
        };
        let moves = self.with_handles(camera, size, |view, state| view.follow(state, at));
        self.drag(moves.flatten());
        self.handles.state.drags()
    }

    /// Sets what the handles stand for: in the instance what is set there, and in the graph
    /// everything else.
    fn drag(&mut self, moves: Option<Moves>) {
        let Some(moves) = moves else {
            return;
        };
        let (Some(node), Some(mut instance)) = (self.handled(), self.seen_in()) else {
            return;
        };
        let Some((_, document)) = &self.opened else {
            return;
        };
        let Some(gizmo) = document.gizmo(node) else {
            return;
        };
        let moves = moves.iter();
        let moves: Vec<_> = moves
            .filter_map(|(index, to)| Some((gizmo.handles.get(*index)?, *to)))
            .collect();
        let Some(edits) = document.dragged(node, &moves) else {
            return;
        };
        let set = instance.bind().set_words();
        let (there, here): (Vec<_>, Vec<_>) = edits.into_iter().partition(
            |(target, _)| matches!(target, Target::Param(name) if set.contains_key(name)),
        );
        for (target, words) in there {
            if let Target::Param(name) = target {
                instance.bind_mut().put_words(&name, &words);
            }
        }
        if !here.is_empty() {
            self.change_value(|document| document.set_all(&here));
        }
    }

    fn begin_drag(&mut self) {
        let instance = self.seen_in();
        let params = instance.map(|instance| {
            let set = instance.bind().set_params().clone();
            (instance, set)
        });
        if let Some((library, _)) = &self.opened {
            self.handles.before = Some(Before {
                library: library.bind().library().clone(),
                params,
            });
        }
    }

    /// All of a drag is one step to take back.
    fn end_drag(&mut self) {
        let Some(Before { library, params }) = self.handles.before.take() else {
            return;
        };
        let Some((opened, _)) = &self.opened else {
            return;
        };
        const NAME: &str = "Drag a handle";
        if *opened.bind().library() != library {
            self.remember(NAME, &library, None);
        }
        // Another file knows of these: the scene.
        let Some((instance, before)) = params else {
            return;
        };
        let now = instance.bind().set_params().clone();
        if now == before {
            return;
        }
        let Some(mut history) = EditorInterface::singleton().get_editor_undo_redo() else {
            return;
        };
        history.create_action(NAME);
        for (name, before) in &before {
            // What was dragged to the default is not set anymore.
            let now = now.get(name).cloned();
            let now = now.or_else(|| instance.bind().default_of(name));
            let Some(now) = now.filter(|now| now != before) else {
                continue;
            };
            let property = OneiroiInstance::property(name);
            history.add_do_property(&instance, &property, &now);
            history.add_undo_property(&instance, &property, before);
        }
        history.commit_action_ex().execute(false).done();
    }

    /// Puts everything back to where it was. Returns whether something was dragged.
    fn cancel_drag(&mut self) -> bool {
        if !self.handles.state.is_busy() {
            return false;
        }
        self.handles.state.cancel();
        if let Some(Before { library, params }) = self.handles.before.take() {
            if let Some((mut instance, before)) = params {
                for (name, value) in before {
                    instance.set(&OneiroiInstance::property(&name), &value);
                }
            }
            // The document follows it, as after an undo.
            if let Some((opened, _)) = &mut self.opened {
                opened.bind_mut().replace(library);
            }
        }
        self.draw_handles_again();
        true
    }

    /// Draws the handles over the view of the scene `overlay` is on.
    pub fn draw_handles(&mut self, mut overlay: Gd<Control>) {
        if !in_editor() || self.values.is_none() {
            return;
        }
        let Some(own) = overlay.get_parent().map(|parent| parent.instance_id()) else {
            return;
        };
        let interface = EditorInterface::singleton();
        let mut views = (0..VIEWS).filter_map(|index| {
            let view = interface.get_editor_viewport_3d_ex().idx(index).done()?;
            view.get_camera_3d()
        });
        let camera = views.find(|camera| view_of(camera).is_some_and(|(view, _)| view == own));
        let Some(camera) = camera else {
            return;
        };
        let size = overlay.get_size();
        let mouse = self.handles.mouse.filter(|(view, _)| *view == own);
        let mouse = mouse.map(|(_, at)| at);
        let drawn = self.with_handles(&camera, size, |view, state| {
            let text = mouse.map(|_| view.text(state));
            (view.marks(state, mouse), text.unwrap_or_default())
        });
        let Some((marks, text)) = drawn else {
            return;
        };
        for mark in &marks {
            paint(&mut overlay, mark, self.scale);
        }
        if let Some(at) = mouse.filter(|_| !text.is_empty()) {
            write(&mut overlay, Vector2::new(at.x, at.y), &text, self.scale);
        }
    }

    /// Where the middle of a handle is in the first view of the scene, for checks.
    pub(super) fn handle_seen(&mut self, index: usize) -> Option<Vector2> {
        let interface = EditorInterface::singleton();
        let camera = interface.get_editor_viewport_3d()?.get_camera_3d()?;
        let (_, size) = view_of(&camera)?;
        let at = self.with_handles(&camera, size, |view, _| {
            let handle = view.gizmo.handles.get(index)?;
            view.lens.project(handle.at.into())
        });
        let at = at.flatten()? * self.scale;
        Some(Vector2::new(at.x, at.y))
    }
}

fn paint(overlay: &mut Gd<Control>, mark: &Mark, scale: f32) {
    let of_theme = |name: &str| {
        let color = overlay.get_theme_color_ex(name);
        color.theme_type("Editor").done()
    };
    let color = match mark.tint {
        Tint::Outline => Color::BLACK,
        Tint::Plain => Color::WHITE,
        Tint::Guide => of_theme("accent_color").darkened(0.2),
        Tint::Active => of_theme("accent_color"),
        Tint::Axis(axis) => of_theme(["axis_x_color", "axis_y_color", "axis_z_color"][axis]),
    };
    let color = Color {
        a: mark.alpha,
        ..color
    };
    let array = |points: &[Vec2]| -> PackedVector2Array {
        let points = points.iter().map(|at| Vector2::new(at.x, at.y) * scale);
        points.collect()
    };
    match &mark.paint {
        Paint::Line(points, width) => {
            let line = array(points);
            let line = overlay.draw_polyline_ex(&line, color);
            line.width(width * scale).antialiased(true).done();
        }
        Paint::Area(corners) => overlay.draw_colored_polygon(&array(corners), color),
    }
}

/// `lines` of text next to the mouse, on the side with room for them.
fn write(overlay: &mut Gd<Control>, mouse: Vector2, lines: &[String], scale: f32) {
    let Some(font) = overlay.get_theme_default_font() else {
        return;
    };
    let size = overlay.get_theme_default_font_size();
    let row = font.get_height_ex().font_size(size).done();
    let pad = 5.0 * scale;
    let wide = lines.iter().map(|line| {
        let line = font.get_string_size_ex(line).font_size(size).done();
        line.x
    });
    let room = Vector2::new(wide.fold(0.0, f32::max), row * lines.len() as f32);
    let room = room + Vector2::new(pad, pad) * 2.0;
    let (mouse, away, all) = (mouse * scale, 18.0 * scale, overlay.get_size());
    let beside = |at: f32, length: f32, all: f32| match at + away + length > all {
        true => (at - away - length).max(0.0),
        false => at + away,
    };
    let corner = Vector2::new(
        beside(mouse.x, room.x, all.x),
        beside(mouse.y, room.y, all.y),
    );
    overlay.draw_rect(
        Rect2::new(corner, room),
        Color::from_rgba(0.0, 0.0, 0.0, 0.7),
    );
    let first = corner + Vector2::new(pad, pad + font.get_ascent_ex().font_size(size).done());
    for (index, line) in lines.iter().enumerate() {
        let at = first + Vector2::new(0.0, row * index as f32);
        overlay
            .draw_string_ex(&font, at, line)
            .font_size(size)
            .done();
    }
}
