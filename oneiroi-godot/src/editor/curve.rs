//! Curves drawn as a graph over `x`, in the inspector.

use godot::{
    builtin::Side as Edge,
    classes::{
        Button, Control, EditorInspectorPlugin, EditorInterface, EditorProperty, IControl,
        IEditorInspectorPlugin, IEditorProperty, InputEvent, InputEventMouseButton,
        InputEventMouseMotion,
    },
    global::MouseButton,
    prelude::*,
    register::info::{PropertyHint, PropertyUsageFlags},
};
use oneiroi::glam::Vec2;
use oneiroi_document::{CurveDrawing, CurveInfo, remove_point};

use super::values::OneiroiNodeValues;

const HEIGHT: f32 = 120.0;

pub fn points_of(points: &PackedVector2Array) -> Vec<Vec2> {
    let points = points.as_slice().iter();
    points.map(|point| Vec2::new(point.x, point.y)).collect()
}

pub fn array_of(points: &[Vec2]) -> PackedVector2Array {
    let points = points.iter().map(|point| to_godot(*point));
    points.collect()
}

fn to_godot(point: Vec2) -> Vector2 {
    Vector2::new(point.x, point.y)
}

/// A point which is being dragged.
#[derive(Clone, Copy)]
struct Dragged {
    index: usize,
    /// What was shown when that began, see [`CurveInfo::dragged`].
    began: CurveInfo,
    moved: bool,
}

/// The graph of a curve: its points can be dragged, a click where there is none adds one,
/// and the right button takes one out.
#[derive(GodotClass)]
#[class(tool, init, internal, base=Control)]
struct OneiroiCurve {
    base: Base<Control>,
    drawing: Option<CurveDrawing>,
    dragged: Option<Dragged>,
    /// For screens with many pixels.
    #[init(val = 1.0)]
    scale: f32,
}

#[godot_api]
impl OneiroiCurve {
    /// Other points, and whether somebody still drags one of them.
    #[signal]
    fn edited(points: PackedVector2Array, dragging: bool);
}

impl OneiroiCurve {
    fn info(&self, points: &[Vec2]) -> CurveInfo {
        let size = self.base().get_size();
        CurveInfo::new(points, Vec2::new(size.x, size.y), self.scale)
    }

    fn show(&mut self, drawing: Option<CurveDrawing>) {
        if self.drawing != drawing {
            self.drawing = drawing;
            self.base_mut().queue_redraw();
        }
    }

    fn publish(&mut self, points: Vec<Vec2>) {
        let array = array_of(&points);
        if let Some(drawing) = &mut self.drawing {
            drawing.points = points;
        }
        self.base_mut().queue_redraw();
        let dragging = self.dragged.is_some();
        self.signals().edited().emit(&array, dragging);
    }

    /// What a press or a release of the mouse does.
    fn on_button(&mut self, event: &Gd<InputEventMouseButton>) -> bool {
        let Some(drawing) = &self.drawing else {
            return false;
        };
        let mut points = drawing.points.clone();
        let at = event.get_position();
        let at = Vec2::new(at.x, at.y);
        let info = self.info(&points);
        let picked = info.picked(&points, at);
        match (event.get_button_index(), event.is_pressed()) {
            (MouseButton::LEFT, true) => {
                let index = picked.unwrap_or_else(|| info.add(&mut points, at));
                self.dragged = Some(Dragged {
                    index,
                    began: info,
                    moved: false,
                });
                if picked.is_none() {
                    self.publish(points);
                }
                true
            }
            (MouseButton::LEFT, false) => {
                // Once more, as the end of the drag.
                if let Some(Dragged {
                    index,
                    began,
                    moved,
                }) = self.dragged.take()
                {
                    if moved && let Some(point) = points.get_mut(index) {
                        *point = began.dragged(at);
                    }
                    self.publish(points);
                }
                true
            }
            (MouseButton::RIGHT, true) => {
                if let Some(index) = picked
                    && self.dragged.is_none()
                    && remove_point(&mut points, index)
                {
                    self.publish(points);
                }
                true
            }
            _ => false,
        }
    }

    /// Godot joins what the mouse does in a frame, so this is one edit for each.
    fn on_motion(&mut self, event: &Gd<InputEventMouseMotion>) -> bool {
        let (Some(dragged), Some(drawing)) = (&mut self.dragged, &self.drawing) else {
            return false;
        };
        dragged.moved = true;
        let Dragged { index, began, .. } = *dragged;
        let mut points = drawing.points.clone();
        let at = event.get_position();
        // Also outside of the graph, which then shows more.
        let to = began.dragged(Vec2::new(at.x, at.y));
        let Some(point) = points.get_mut(index) else {
            return false;
        };
        if *point != to {
            *point = to;
            self.publish(points);
        }
        true
    }
}

#[godot_api]
impl IControl for OneiroiCurve {
    fn gui_input(&mut self, event: Gd<InputEvent>) {
        let used = match event.try_cast::<InputEventMouseButton>() {
            Ok(event) => self.on_button(&event),
            Err(event) => event
                .try_cast::<InputEventMouseMotion>()
                .is_ok_and(|event| self.on_motion(&event)),
        };
        if used {
            self.base_mut().accept_event();
        }
    }

    fn draw(&mut self) {
        let Some(drawing) = self.drawing.clone() else {
            return;
        };
        let (scale, info) = (self.scale, self.info(&drawing.points));
        let mut base = self.base_mut();
        let color = |name: &str| base.get_theme_color_ex(name).theme_type("Editor").done();
        let (dark, accent) = (color("dark_color_1"), color("accent_color"));
        let text = base
            .get_theme_color_ex("font_color")
            .theme_type("Label")
            .done();
        let size = base.get_size();
        base.draw_rect(Rect2::new(Vector2::ZERO, size), dark);
        // A line every quarter along `x`, and at `0` and `1` up `y`.
        let faint = text.with_alpha(0.2);
        let quarters = (0..=4).map(|quarter| {
            let x = quarter as f32 / 4.0;
            [Vec2::new(x, info.min.y), Vec2::new(x, info.max.y)]
        });
        let ends = [0.0, 1.0].map(|y| [Vec2::new(info.min.x, y), Vec2::new(info.max.x, y)]);
        for [from, to] in quarters.chain(ends) {
            let [from, to] = [from, to].map(|point| to_godot(info.to_screen(point)));
            base.draw_line(from, to, faint);
        }
        let line = drawing.line().into_iter();
        let line: PackedVector2Array = line.map(|point| to_godot(info.to_screen(point))).collect();
        if line.len() > 1 {
            base.draw_polyline_ex(&line, accent)
                .width(2.0 * scale)
                .antialiased(true)
                .done();
        }
        let half = Vector2::splat(3.5 * scale);
        for point in &drawing.points {
            let at = to_godot(info.to_screen(*point));
            base.draw_rect(Rect2::new(at - half, half * 2.0), text);
        }
    }
}

/// A property of a node which is a curve.
#[derive(GodotClass)]
#[class(tool, init, internal, base=EditorProperty)]
struct OneiroiCurveProperty {
    base: Base<EditorProperty>,
    curve: Option<Gd<OneiroiCurve>>,
    /// While there is no curve.
    start: Option<Gd<Button>>,
    /// What it was before somebody started to drag.
    before: Option<Variant>,
}

impl OneiroiCurveProperty {
    /// Sets the points at once, and once nobody drags them anymore all of it is a step to
    /// take back. Godot would join what comes within 0.8 seconds: a drag which rests is
    /// several steps then, and two quick clicks are one.
    fn set(&mut self, points: &PackedVector2Array, dragging: bool) {
        let property = self.base().get_edited_property();
        let Some(mut object) = self.base().get_edited_object() else {
            return;
        };
        let now = object.get(&property);
        let before = self.before.take().unwrap_or(now);
        let points = points.to_variant();
        object.set(&property, &points);
        if dragging {
            self.before = Some(before);
            return;
        }
        if before == points {
            return;
        }
        if let Some(mut history) = EditorInterface::singleton().get_editor_undo_redo() {
            history.create_action(&format!("Set {property}"));
            history.add_do_property(&object, &property, &points);
            history.add_undo_property(&object, &property, &before);
            history.commit_action_ex().execute(false).done();
        }
        self.follow();
    }

    fn follow(&mut self) {
        let object = self.base().get_edited_object();
        let values = object.and_then(|object| object.try_cast::<OneiroiNodeValues>().ok());
        let property = self.base().get_edited_property();
        let drawing = values.and_then(|values| values.bind().drawing(&property));
        if let Some(start) = &mut self.start {
            start.set_visible(drawing.is_none());
        }
        if let Some(curve) = &mut self.curve {
            curve.set_visible(drawing.is_some());
            curve.bind_mut().show(drawing);
        }
    }
}

#[godot_api]
impl IEditorProperty for OneiroiCurveProperty {
    fn ready(&mut self) {
        let scale = EditorInterface::singleton().get_editor_scale();
        let mut start = Button::new_alloc();
        start.set_text("Draw a curve");
        start.signals().pressed().connect_other(self, |this| {
            // Flat at `1`, to edit from there.
            this.set(&array_of(&[Vec2::Y, Vec2::ONE]), false);
        });
        let mut curve = OneiroiCurve::new_alloc();
        curve.bind_mut().scale = scale;
        curve.set_custom_minimum_size(Vector2::new(0.0, HEIGHT * scale));
        curve.set_offset(Edge::LEFT, 0.0);
        curve.set_tooltip_text(
            "Drag a point, click to add one, take one out with the right mouse button",
        );
        curve
            .signals()
            .edited()
            .connect_other(self, |this, points, dragging| this.set(&points, dragging));
        let mut base = self.base_mut();
        base.add_child(&start);
        base.add_focusable(&start);
        base.add_child(&curve);
        base.set_bottom_editor(&curve);
        drop(base);
        self.start = Some(start);
        self.curve = Some(curve);
        self.follow();
    }

    fn update_property(&mut self) {
        self.follow();
    }
}

/// Lets curves of nodes be drawn in the inspector.
#[derive(GodotClass)]
#[class(tool, init, internal, base=EditorInspectorPlugin)]
pub struct OneiroiCurves {
    base: Base<EditorInspectorPlugin>,
}

#[godot_api]
impl IEditorInspectorPlugin for OneiroiCurves {
    fn can_handle(&self, object: Option<Gd<Object>>) -> bool {
        object.is_some_and(|object| object.is_class("OneiroiNodeValues"))
    }

    fn parse_property(
        &mut self,
        object: Option<Gd<Object>>,
        _: VariantType,
        name: GString,
        _: PropertyHint,
        _: GString,
        _: PropertyUsageFlags,
        _: bool,
    ) -> bool {
        let values = object.and_then(|object| object.try_cast::<OneiroiNodeValues>().ok());
        let property = StringName::from(&name);
        let curve = values.is_some_and(|values| values.bind().is_curve(&property));
        if curve {
            let editor = OneiroiCurveProperty::new_alloc();
            self.base_mut().add_property_editor(&name, &editor);
        }
        curve
    }
}
