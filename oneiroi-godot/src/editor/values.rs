//! The inputs of a node of a graph as properties, for the inspector.

use std::collections::BTreeMap;

use godot::{
    prelude::*,
    register::info::{PropertyHint, PropertyHintInfo, PropertyInfo, PropertyUsageFlags},
};
use oneiroi::{graph::NodeId, material::IMAGE, nodes::curve::curve2d::INTERPOLATIONS};
use oneiroi_document::{CurveDrawing, Document, Host, PinInfo, Target};

use super::{
    curve::{array_of, points_of},
    graph::OneiroiGraphEditor,
};
use crate::{library::OneiroiLibrary, param::Param};

const RES: &str = "res://";

/// What can be set of a node in the inspector.
#[derive(Clone, PartialEq)]
enum Field {
    Numbers(Param),
    /// The path of an image, relative to the project.
    Image,
    /// The points of a curve, none while none is drawn.
    Curve,
    /// How the curve right at an input gets from point to point.
    Bend,
}

#[derive(Clone, PartialEq)]
struct Entry {
    /// What the property is called.
    name: String,
    heading: &'static str,
    target: Target,
    field: Field,
}

/// What an entry is right now.
enum Held {
    Words(Vec<u32>),
    /// Of a file, relative to the project.
    Path(String),
    Drawing(CurveDrawing),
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

const NO_CURVE: CurveDrawing = CurveDrawing {
    points: Vec::new(),
    interpolation: 0,
    inline: true,
};

/// What nothing is linked to and somebody can type in.
fn entries<H: Host>(document: &Document<H>, node: NodeId) -> (Vec<Entry>, Vec<Held>) {
    let Some(view) = document.info(node) else {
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
    // Two inputs with the same label can still be told apart.
    let name = |port: &PinInfo| match !port.label.is_empty() && labels[&*port.label] == 1 {
        true => port.label.replace('/', " "),
        false => port.name.clone(),
    };
    let curve = |port: &PinInfo| {
        let drawing = document.curve_drawing(node, &port.name);
        if input || (drawing.is_none() && !document.can_draw_curve(node, &port.name)) {
            return None;
        }
        let entry = |name: String, field| Entry {
            name,
            heading: port.heading,
            target: target(node, port.name.clone()),
            field,
        };
        let points = entry(name(port), Field::Curve);
        // A node which is a curve has an input for it.
        let bend = drawing.as_ref().filter(|drawing| drawing.inline);
        let bend = bend.map(|_| entry(format!("{} interpolation", name(port)), Field::Bend));
        let drawing = drawing.unwrap_or(NO_CURVE);
        let entries = [Some(points), bend].into_iter().flatten();
        Some(
            entries
                .map(|entry| (entry, Held::Drawing(drawing.clone())))
                .collect::<Vec<_>>(),
        )
    };
    let entry = |port: &PinInfo| {
        if let Some(curve) = curve(port) {
            return Some(curve);
        }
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
                let param = Param::new(PinInfo {
                    quantity: quantity.unwrap_or(port.quantity),
                    ..port.clone()
                })?;
                (Field::Numbers(param), Held::Words(words))
            }
        };
        let entry = Entry {
            name: name(port),
            heading: port.heading,
            target,
            field,
        };
        Some(vec![(entry, held)])
    };
    ports.iter().filter_map(entry).flatten().unzip()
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
                .info(node)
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

    pub fn is_curve(&self, property: &StringName) -> bool {
        let at = self.at(property);
        at.is_some_and(|at| self.entries[at].field == Field::Curve)
    }

    /// The curve drawn there, if there is one.
    pub fn drawing(&self, property: &StringName) -> Option<CurveDrawing> {
        match &self.held[self.at(property)?] {
            Held::Drawing(drawing) if !drawing.points.is_empty() => Some(drawing.clone()),
            Held::Drawing(_) | Held::Words(_) | Held::Path(_) => None,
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
        let property_heading = |name: &str, usage| PropertyInfo {
            variant_type: VariantType::NIL,
            class_name: StringName::default(),
            property_name: name.into(),
            hint_info: PropertyHintInfo::none(),
            usage,
        };
        let mut properties = vec![property_heading(&self.title, PropertyUsageFlags::CATEGORY)];
        let mut heading = "";
        for entry in &self.entries {
            if heading != entry.heading {
                heading = entry.heading;
                properties.push(property_heading(heading, PropertyUsageFlags::GROUP));
            }
            let name = &entry.name;
            properties.push(match &entry.field {
                Field::Numbers(param) => param.info(name, false),
                Field::Curve => PropertyInfo {
                    variant_type: VariantType::PACKED_VECTOR2_ARRAY,
                    class_name: StringName::default(),
                    property_name: StringName::from(name),
                    hint_info: PropertyHintInfo::none(),
                    usage: PropertyUsageFlags::EDITOR,
                },
                Field::Bend => PropertyInfo {
                    variant_type: VariantType::INT,
                    class_name: StringName::default(),
                    property_name: StringName::from(name),
                    hint_info: PropertyHintInfo {
                        hint: PropertyHint::ENUM,
                        hint_string: GString::from(&INTERPOLATIONS.join(",")),
                    },
                    usage: PropertyUsageFlags::EDITOR,
                },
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
            (Field::Curve, Held::Drawing(drawing)) => Some(array_of(&drawing.points).to_variant()),
            (Field::Bend, Held::Drawing(drawing)) => {
                Some((drawing.interpolation as i64).to_variant())
            }
            // Each is held as its field says.
            (Field::Numbers(_) | Field::Image | Field::Curve | Field::Bend, _) => None,
        }
    }

    fn on_set(&mut self, property: StringName, value: Variant) -> bool {
        let Some(at) = self.at(&property) else {
            return false;
        };
        let entry = &self.entries[at];
        let drawn = || match &self.held[at] {
            Held::Drawing(drawing) => Some(drawing.clone()),
            Held::Words(_) | Held::Path(_) => None,
        };
        let held = match &entry.field {
            Field::Curve => drawn().and_then(|drawing| {
                let points = value.try_to::<PackedVector2Array>().ok()?;
                let points = points_of(&points);
                Some(Held::Drawing(CurveDrawing { points, ..drawing }))
            }),
            Field::Bend => drawn().and_then(|drawing| {
                let interpolation = usize::try_from(value.try_to::<i64>().ok()?).ok()?;
                Some(Held::Drawing(CurveDrawing {
                    interpolation,
                    ..drawing
                }))
            }),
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
            (_, Held::Drawing(drawing)) => editor.set_curve(&entry.target, drawing),
        };
        editor.inspect(self.to_gd());
        drop(editor);
        if set {
            self.held[at] = held;
        }
        set
    }

    fn on_property_get_revert(&self, property: StringName) -> Option<Variant> {
        let at = self.at(&property)?;
        let entry = &self.entries[at];
        // One right at an input can be taken away.
        let inline = matches!(&self.held[at], Held::Drawing(drawing) if drawing.inline);
        match (&entry.field, &entry.target) {
            (Field::Numbers(param), Target::Input(..)) => Some(param.default()),
            (Field::Image, _) => Some(GString::new().to_variant()),
            (Field::Curve, _) if inline => Some(PackedVector2Array::new().to_variant()),
            (Field::Bend, _) => Some(0i64.to_variant()),
            (Field::Numbers(_) | Field::Curve, _) => None,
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
