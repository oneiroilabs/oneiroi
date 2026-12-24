//! The inputs of a node of a graph as properties, for the inspector.

use std::collections::BTreeMap;

use godot::{
    prelude::*,
    register::info::{PropertyHint, PropertyHintInfo, PropertyInfo, PropertyUsageFlags},
};
use oneiroi::{graph::NodeId, material::IMAGE};
use oneiroi_document::{Document, Host, PortView, Target};

use super::graph::OneiroiGraphEditor;
use crate::{library::OneiroiLibrary, param::Param};

const RES: &str = "res://";

/// What can be set of a node in the inspector.
#[derive(Clone, PartialEq)]
enum Field {
    Numbers(Param),
    /// The path of an image, relative to the project.
    Image,
}

#[derive(Clone, PartialEq)]
struct Entry {
    /// What the property is called.
    name: String,
    section: &'static str,
    target: Target,
    field: Field,
}

/// What an entry is right now.
enum Held {
    Words(Vec<u32>),
    /// Of a file, relative to the project.
    Path(String),
}

/// A node of a graph for the inspector of Godot, which also takes back what is changed
/// there.
#[derive(GodotClass)]
#[class(tool, no_init, internal, base=RefCounted)]
pub struct OneiroiNodeValues {
    base: Base<RefCounted>,
    editor: Gd<OneiroiGraphEditor>,
    library: Gd<OneiroiLibrary>,
    graph: String,
    node: NodeId,
    title: String,
    /// They are called what the pins are, with a capital letter, as no property of the
    /// object itself is.
    entries: Vec<Entry>,
    /// One for each entry.
    held: Vec<Held>,
}

/// What nothing is linked to and somebody can type in.
fn entries<H: Host>(document: &Document<H>, node: NodeId) -> (Vec<Entry>, Vec<Held>) {
    let Some(view) = document.view(node) else {
        return Default::default();
    };
    let input = document.graph().input_nodes().any(|input| input == node);
    // The pins of an input node are the parameters: what they start at is set there.
    let (ports, target): (_, fn(NodeId, String) -> Target) = match input {
        true => (&view.outputs, |_, name| Target::Param(name)),
        false => (&view.inputs, Target::Input),
    };
    let mut labels: BTreeMap<&str, usize> = BTreeMap::new();
    for port in ports {
        *labels.entry(&port.label).or_default() += 1;
    }
    let entry = |port: &PortView| {
        let target = target(node, port.name.clone());
        let (field, held) = match port.typed() {
            Some(ty) if ty == IMAGE && !input => {
                let (path, _) = document
                    .input_text(node, &port.name)
                    .filter(|(_, can)| *can)?;
                (Field::Image, Held::Path(path))
            }
            _ => {
                let words = document.words(&target)?;
                let quantity = document.fields(&target).map(|fields| fields.quantity);
                let param = Param::new(PortView {
                    quantity: quantity.unwrap_or(port.quantity),
                    ..port.clone()
                })?;
                (Field::Numbers(param), Held::Words(words))
            }
        };
        let entry = Entry {
            // Two inputs with the same label can still be told apart.
            name: match !port.label.is_empty() && labels[&*port.label] == 1 {
                true => port.label.replace('/', " "),
                false => port.name.clone(),
            },
            section: port.section,
            target,
            field,
        };
        Some((entry, held))
    };
    ports.iter().filter_map(entry).unzip()
}

impl OneiroiNodeValues {
    pub fn new<H: Host>(
        editor: Gd<OneiroiGraphEditor>,
        library: Gd<OneiroiLibrary>,
        document: &Document<H>,
        node: NodeId,
    ) -> Gd<Self> {
        let (entries, held) = entries(document, node);
        Gd::from_init_fn(|base| Self {
            base,
            editor,
            library,
            graph: document.current().into(),
            node,
            title: document
                .view(node)
                .map_or_else(String::new, |view| view.title.clone()),
            entries,
            held,
        })
    }

    /// Follows the document. The inspector only makes its fields again if there are
    /// others now.
    pub fn follow<H: Host>(&mut self, document: &Document<H>) {
        if document.current() != self.graph {
            return;
        }
        let (entries, held) = entries(document, self.node);
        self.held = held;
        if self.entries != entries {
            self.entries = entries;
            self.base_mut().notify_property_list_changed();
        }
    }

    pub fn node(&self) -> NodeId {
        self.node
    }

    /// The graph `from` is called `to` now.
    pub fn rename_graph(&mut self, from: &GString, to: &GString) {
        if self.graph == from.to_string() {
            self.graph = to.to_string();
        }
    }

    /// Which entry it is.
    fn at(&self, property: &StringName) -> Option<usize> {
        let mut entries = self.entries.iter();
        entries.position(|entry| *property == entry.name.as_str())
    }
}

#[godot_api]
impl IRefCounted for OneiroiNodeValues {
    fn on_get_property_list(&mut self) -> Vec<PropertyInfo> {
        let heading = |name: &str, usage| PropertyInfo {
            variant_type: VariantType::NIL,
            class_name: StringName::default(),
            property_name: name.into(),
            hint_info: PropertyHintInfo::none(),
            usage,
        };
        let mut properties = vec![heading(&self.title, PropertyUsageFlags::CATEGORY)];
        let mut section = "";
        for entry in &self.entries {
            if section != entry.section {
                section = entry.section;
                properties.push(heading(section, PropertyUsageFlags::GROUP));
            }
            let name = &entry.name;
            properties.push(match &entry.field {
                Field::Numbers(param) => param.info(name, false),
                Field::Image => PropertyInfo {
                    variant_type: VariantType::STRING,
                    class_name: StringName::default(),
                    property_name: StringName::from(name),
                    hint_info: PropertyHintInfo {
                        hint: PropertyHint::FILE,
                        hint_string: "*.png,*.jpg,*.jpeg,*.webp,*.exr,*.hdr,*.tga,*.bmp".into(),
                    },
                    usage: PropertyUsageFlags::EDITOR,
                },
            });
        }
        properties
    }

    /// What it is without asking the editor, which may have another graph open: the
    /// inspector asks all the time.
    fn on_get(&self, property: StringName) -> Option<Variant> {
        let at = self.at(&property)?;
        match (&self.entries[at].field, &self.held[at]) {
            (Field::Numbers(param), Held::Words(words)) => Some(param.variant(words)),
            (Field::Image, Held::Path(path)) => Some(match path.is_empty() {
                true => GString::new().to_variant(),
                false => format!("{RES}{path}").to_variant(),
            }),
            (Field::Numbers(_), Held::Path(_)) | (Field::Image, Held::Words(_)) => None,
        }
    }

    fn on_set(&mut self, property: StringName, value: Variant) -> bool {
        let Some(at) = self.at(&property) else {
            return false;
        };
        let entry = &self.entries[at];
        let held = match &entry.field {
            Field::Numbers(param) => param.words(&value).map(Held::Words),
            Field::Image => value.try_to::<GString>().ok().map(|path| {
                let path = path.to_string();
                Held::Path(path.strip_prefix(RES).unwrap_or(&path).into())
            }),
        };
        let Some(held) = held else {
            return false;
        };
        let editor = self.editor.clone();
        if !editor.is_instance_valid() {
            return false;
        }
        let mut editor = editor;
        let mut editor = editor.bind_mut();
        // It may not be: Godot still takes back what was changed in another graph.
        if !editor.open(self.library.clone(), &self.graph) {
            return false;
        }
        let set = match (&entry.field, &held) {
            // An input set to its default is not set, so it follows the node.
            (Field::Numbers(param), Held::Words(words))
                if matches!(entry.target, Target::Input(..)) && *words == param.default =>
            {
                editor.reset(&entry.target)
            }
            (_, Held::Words(words)) => editor.set_words(&entry.target, words),
            (_, Held::Path(path)) => editor.set_image(&entry.target, path),
        };
        editor.inspect(self.to_gd());
        drop(editor);
        if set {
            self.held[at] = held;
        }
        set
    }

    fn on_property_get_revert(&self, property: StringName) -> Option<Variant> {
        let entry = &self.entries[self.at(&property)?];
        match (&entry.field, &entry.target) {
            (Field::Numbers(param), Target::Input(..)) => Some(param.default()),
            (Field::Image, _) => Some(GString::new().to_variant()),
            (Field::Numbers(_), Target::Param(_)) => None,
        }
    }
}

#[godot_api]
impl OneiroiNodeValues {
    /// The inspector asks this, and has nothing of the object itself then.
    #[func]
    fn _hide_script_from_inspector(&self) -> bool {
        true
    }

    #[func]
    fn _hide_metadata_from_inspector(&self) -> bool {
        true
    }
}
