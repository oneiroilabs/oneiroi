//! One node which is shown in the scene in place of the whole graph.

use godot::{
    classes::{Button, GraphNode},
    prelude::*,
};
use oneiroi::graph::{NodeId, NodeKind};

use super::OneiroiGraphEditor;

impl OneiroiGraphEditor {
    /// The button in the title of a node which shows only that. The ends of the graph
    /// have none: they are all of it, or nothing to see.
    pub(super) fn add_eye(
        &mut self,
        node: &Gd<GraphNode>,
        id: NodeId,
        kind: &NodeKind,
    ) -> Option<Gd<Button>> {
        match kind {
            NodeKind::Input | NodeKind::Output => return None,
            NodeKind::Node(_) | NodeKind::Graph(_) | NodeKind::Join => {}
        }
        let mut eye = Button::new_alloc();
        eye.set_flat(true);
        eye.set_name("Show");
        eye.set_tooltip_text("Show only this in the scene");
        let base = self.base();
        let icon = base.get_theme_icon_ex("GuiVisibilityVisible");
        if let Some(icon) = icon.theme_type("EditorIcons").done() {
            eye.set_button_icon(&icon);
        }
        drop(base);
        eye.set_self_modulate(OFF);
        eye.signals()
            .pressed()
            .connect_other(self, move |this| this.toggle_preview(id));
        node.get_titlebar_hbox()?.add_child(&eye);
        Some(eye)
    }

    /// Shows only `node`, or the whole graph again if it was shown already.
    pub(super) fn toggle_preview(&mut self, node: NodeId) {
        let node = (self.preview != Some(node)).then_some(node);
        self.show_only(node);
    }

    /// It is in no file and no step to take back: only what is seen in the editor is
    /// another thing.
    pub(super) fn show_only(&mut self, node: Option<NodeId>) {
        self.preview = node;
        if let Some((library, document)) = &mut self.opened {
            let of = node.map(|node| (document.current().to_string(), node));
            library.bind_mut().set_preview(of);
        }
        self.show_eyes();
    }

    /// Forgets a node which is gone, and says which one is shown.
    pub(super) fn show_eyes(&mut self) {
        if let Some(node) = self.preview
            && !self.shown.contains_key(&node)
        {
            return self.show_only(None);
        }
        for (id, shown) in &mut self.shown {
            if let Some(eye) = &mut shown.eye {
                eye.set_self_modulate(match self.preview == Some(*id) {
                    true => ON,
                    false => OFF,
                });
            }
        }
        if let Some(whole) = &mut self.whole {
            whole.set_visible(self.preview.is_some());
        }
    }
}

const ON: Color = Color::from_rgb(1.0, 0.8, 0.3);
const OFF: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.3);
