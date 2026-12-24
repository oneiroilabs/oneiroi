//! The node editor inside of Godot.

use godot::{
    classes::{
        EditorDock, EditorPlugin, IEditorPlugin,
        editor_dock::{DockLayout, DockSlot},
    },
    prelude::*,
};

use self::{curve::OneiroiCurves, graph::OneiroiGraphEditor};
use crate::{instance::OneiroiInstance, library::OneiroiLibrary};

mod curve;
mod graph;
mod node;
mod palette;
mod values;

/// Opens the library which is picked in Godot in a dock.
#[derive(GodotClass)]
#[class(tool, init, internal, base=EditorPlugin)]
struct OneiroiEditorPlugin {
    base: Base<EditorPlugin>,
    dock: Option<Gd<EditorDock>>,
    editor: Option<Gd<OneiroiGraphEditor>>,
    curves: Option<Gd<OneiroiCurves>>,
    /// Whether somebody asked for the graph itself, and did not only pick a node which
    /// shows it.
    asked: bool,
}

#[godot_api]
impl IEditorPlugin for OneiroiEditorPlugin {
    fn enter_tree(&mut self) {
        let editor = OneiroiGraphEditor::new_alloc();
        let mut dock = EditorDock::new_alloc();
        dock.set_title("Oneiroi");
        dock.set_layout_key("oneiroi");
        // Below the scene, so what a graph makes is seen while it is edited.
        dock.set_default_slot(DockSlot::BOTTOM);
        dock.set_available_layouts(
            DockLayout::HORIZONTAL | DockLayout::MAIN_SCREEN | DockLayout::FLOATING,
        );
        dock.add_child(&editor);
        self.base_mut().add_dock(&dock);
        let curves = OneiroiCurves::new_gd();
        self.base_mut().add_inspector_plugin(&curves);
        self.curves = Some(curves);
        self.dock = Some(dock);
        self.editor = Some(editor);
    }

    fn exit_tree(&mut self) {
        self.editor = None;
        if let Some(curves) = self.curves.take() {
            self.base_mut().remove_inspector_plugin(&curves);
        }
        if let Some(mut dock) = self.dock.take() {
            self.base_mut().remove_dock(&dock);
            dock.queue_free();
        }
    }

    fn get_plugin_name(&self) -> GString {
        "Oneiroi".into()
    }

    fn handles(&self, object: Gd<Object>) -> bool {
        object.is_class("OneiroiLibrary") || object.is_class("OneiroiInstance")
    }

    fn edit(&mut self, object: Option<Gd<Object>>) {
        let (Some(object), Some(editor)) = (object, &mut self.editor) else {
            return;
        };
        match object.try_cast::<OneiroiLibrary>() {
            Ok(library) => {
                self.asked = true;
                editor.bind_mut().open(library, "");
            }
            Err(object) => {
                self.asked = false;
                let Ok(instance) = object.try_cast::<OneiroiInstance>() else {
                    return;
                };
                let shown = instance.bind().shown();
                if let Some((library, graph)) = shown {
                    editor.bind_mut().open(library, &graph);
                }
            }
        }
    }

    fn make_visible(&mut self, visible: bool) {
        if visible
            && self.asked
            && let Some(dock) = &mut self.dock
        {
            dock.make_visible();
        }
    }

    /// Godot saves scenes, this saves the libraries with them.
    fn save_external_data(&mut self) {
        if let Some(editor) = &mut self.editor {
            editor.bind_mut().save();
        }
    }

    fn get_unsaved_status(&self, scene: GString) -> GString {
        let unsaved = match (&self.editor, scene.is_empty()) {
            (Some(editor), true) => editor.bind().unsaved(),
            (None, _) | (_, false) => Vec::new(),
        };
        match unsaved.is_empty() {
            true => GString::new(),
            false => GString::from(&format!("Save changes to {}?", unsaved.join(", "))),
        }
    }
}
