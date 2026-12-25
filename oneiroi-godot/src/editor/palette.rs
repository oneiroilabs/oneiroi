//! The window to pick a node from which is added.

use godot::{
    classes::{LineEdit, PopupPanel, Tree, TreeItem, VBoxContainer, control::SizeFlags},
    prelude::*,
};
use oneiroi_document::PaletteEntry;

pub struct Palette {
    pub popup: Gd<PopupPanel>,
    pub search: Gd<LineEdit>,
    pub tree: Gd<Tree>,
}

impl Palette {
    pub fn new(scale: f32) -> Self {
        let mut search = LineEdit::new_alloc();
        search.set_placeholder("Search nodes");
        search.set_clear_button_enabled(true);
        let mut tree = Tree::new_alloc();
        tree.set_hide_root(true);
        tree.set_v_size_flags(SizeFlags::EXPAND_FILL);
        let mut rows = VBoxContainer::new_alloc();
        rows.set_custom_minimum_size(Vector2::new(280.0, 360.0) * scale);
        rows.add_child(&search);
        rows.add_child(&tree);
        let mut popup = PopupPanel::new_alloc();
        popup.add_child(&rows);
        Self {
            popup,
            search,
            tree,
        }
    }

    /// Lists the entries which have every word of what is searched for. The first is
    /// picked, so enter adds it.
    pub fn fill(&mut self, entries: &[PaletteEntry]) {
        let text = self.search.get_text().to_string().to_lowercase();
        self.tree.clear();
        let Some(root) = self.tree.create_item() else {
            return;
        };
        let mut category: Option<(&str, Gd<TreeItem>)> = None;
        let mut first: Option<Gd<TreeItem>> = None;
        for (index, entry) in found(entries, &text) {
            let parent = match &category {
                Some((name, item)) if *name == entry.category => item.clone(),
                _ => {
                    let Some(mut item) = self.tree.create_item_ex().parent(&root).done() else {
                        continue;
                    };
                    item.set_text(0, &entry.category);
                    item.set_selectable(0, false);
                    item.set_collapsed(text.is_empty());
                    category = Some((&entry.category, item.clone()));
                    item
                }
            };
            let Some(mut item) = self.tree.create_item_ex().parent(&parent).done() else {
                continue;
            };
            item.set_text(0, &entry.label);
            item.set_metadata(0, &(index as i64).to_variant());
            first.get_or_insert(item);
        }
        if let Some(mut first) = first
            && !text.is_empty()
        {
            first.select(0);
        }
    }

    /// Which entry is picked.
    pub fn picked(&self) -> Option<usize> {
        let item = self.tree.get_selected()?;
        let index = item.get_metadata(0).try_to::<i64>().ok()?;
        usize::try_from(index).ok()
    }
}

/// The entries with every word of `text` in their label or category, which is in lower
/// case, with where they are among all.
fn found<'a>(
    entries: &'a [PaletteEntry],
    text: &str,
) -> impl Iterator<Item = (usize, &'a PaletteEntry)> {
    entries.iter().enumerate().filter(move |(_, entry)| {
        let name = entry.to_string().to_lowercase();
        text.split_whitespace().all(|word| name.contains(word))
    })
}
