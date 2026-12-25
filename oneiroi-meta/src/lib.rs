//! What people see of nodes, ports, data types and traits: their names,
//! their documentation in markdown, and the kinds and colors of values.
//!
//! Nothing here is needed to run a graph, so none of it lives with what
//! runs. Everything is looked up by the ids which are there already: the
//! name of a type or trait, the id of a node, the name of a port.
//!
//! What an editor draws of the inputs of a node in its viewport, and how
//! dragging changes them, is described here as well: see [`gizmo`].
//!
//! Documentation is markdown. Its first paragraph is a summary, short
//! enough for a tooltip, and the rest goes into detail.

use std::collections::HashMap;

pub mod gizmo;

use gizmo::GizmoMeta;

/// The hues of the Tailwind palette. Each [`Kind`] is drawn in the shade 300
/// of its hue, a pastel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hue {
    Red,
    Orange,
    Amber,
    Yellow,
    Lime,
    Green,
    Emerald,
    Teal,
    Cyan,
    Sky,
    Blue,
    Indigo,
    Violet,
    Purple,
    Fuchsia,
    Pink,
    Rose,
    Slate,
    Gray,
    Zinc,
    Neutral,
    Stone,
}

impl Hue {
    pub const ALL: [Hue; 22] = [
        Hue::Red,
        Hue::Orange,
        Hue::Amber,
        Hue::Yellow,
        Hue::Lime,
        Hue::Green,
        Hue::Emerald,
        Hue::Teal,
        Hue::Cyan,
        Hue::Sky,
        Hue::Blue,
        Hue::Indigo,
        Hue::Violet,
        Hue::Purple,
        Hue::Fuchsia,
        Hue::Pink,
        Hue::Rose,
        Hue::Slate,
        Hue::Gray,
        Hue::Zinc,
        Hue::Neutral,
        Hue::Stone,
    ];

    /// Its shade 300 as red, green and blue of a screen: light enough to read on a dark
    /// node, and still telling the hues apart.
    pub fn rgb(self) -> [u8; 3] {
        let rgb: u32 = match self {
            Hue::Red => 0xfca5a5,
            Hue::Orange => 0xfdba74,
            Hue::Amber => 0xfcd34d,
            Hue::Yellow => 0xfde047,
            Hue::Lime => 0xbef264,
            Hue::Green => 0x86efac,
            Hue::Emerald => 0x6ee7b7,
            Hue::Teal => 0x5eead4,
            Hue::Cyan => 0x67e8f9,
            Hue::Sky => 0x7dd3fc,
            Hue::Blue => 0x93c5fd,
            Hue::Indigo => 0xa5b4fc,
            Hue::Violet => 0xc4b5fd,
            Hue::Purple => 0xd8b4fe,
            Hue::Fuchsia => 0xf0abfc,
            Hue::Pink => 0xf9a8d4,
            Hue::Rose => 0xfda4af,
            Hue::Slate => 0xcbd5e1,
            Hue::Gray => 0xd1d5db,
            Hue::Zinc => 0xd4d4d8,
            Hue::Neutral => 0xd4d4d4,
            Hue::Stone => 0xd6d3d1,
        };
        [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]
    }

    /// The name in the palette, like `sky`.
    pub fn name(self) -> &'static str {
        match self {
            Hue::Red => "red",
            Hue::Orange => "orange",
            Hue::Amber => "amber",
            Hue::Yellow => "yellow",
            Hue::Lime => "lime",
            Hue::Green => "green",
            Hue::Emerald => "emerald",
            Hue::Teal => "teal",
            Hue::Cyan => "cyan",
            Hue::Sky => "sky",
            Hue::Blue => "blue",
            Hue::Indigo => "indigo",
            Hue::Violet => "violet",
            Hue::Purple => "purple",
            Hue::Fuchsia => "fuchsia",
            Hue::Pink => "pink",
            Hue::Rose => "rose",
            Hue::Slate => "slate",
            Hue::Gray => "gray",
            Hue::Zinc => "zinc",
            Hue::Neutral => "neutral",
            Hue::Stone => "stone",
        }
    }
}

/// What people see a value as. There are many more data types than these:
/// how a circle is stored makes it cheap, but whoever links it only wants to
/// know that it is a curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Number,
    Vector,
    Points,
    Curve,
    Surface,
    Material,
    Image,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Number,
        Kind::Vector,
        Kind::Points,
        Kind::Curve,
        Kind::Surface,
        Kind::Material,
        Kind::Image,
    ];

    pub const fn text(self) -> KindText {
        match self {
            Kind::Number => KindText {
                label: "Number",
                noun: "a number",
                plural: "numbers",
                hue: Hue::Sky,
                doc: "A number, like a length in meters, an angle in degrees or a count.",
            },
            Kind::Vector => KindText {
                label: "Vector",
                noun: "a vector",
                plural: "vectors",
                hue: Hue::Violet,
                doc: "Three numbers together: a place, a direction, a size or a color.",
            },
            Kind::Points => KindText {
                label: "Points",
                noun: "points",
                plural: "points",
                hue: Hue::Yellow,
                doc: "Places to put something, each with the way it is turned. \
                      Vectors can be linked wherever points are taken.",
            },
            Kind::Curve => KindText {
                label: "Curve",
                noun: "a curve",
                plural: "curves",
                hue: Hue::Amber,
                doc: "A line through space, open or closed, like a circle or the path of a \
                      sweep. It is exact at any size.",
            },
            Kind::Surface => KindText {
                label: "Surface",
                noun: "a surface",
                plural: "surfaces",
                hue: Hue::Teal,
                doc: "A shape which can be seen and spread points over, like a sphere or \
                      what a sweep leaves behind. It is exact at any size.",
            },
            Kind::Material => KindText {
                label: "Material",
                noun: "a material",
                plural: "materials",
                hue: Hue::Pink,
                doc: "How a surface looks at every pixel, made by Material Output.",
            },
            Kind::Image => KindText {
                label: "Image",
                noun: "an image",
                plural: "images",
                hue: Hue::Rose,
                doc: "An image file, by its path relative to the project.",
            },
        }
    }

    /// What values of any of `kinds` are called together: curves and surfaces
    /// are shapes.
    pub fn text_of(kinds: &[Kind]) -> KindText {
        match kinds {
            [kind, rest @ ..] if rest.iter().all(|other| other == kind) => kind.text(),
            [_, ..]
                if kinds
                    .iter()
                    .all(|kind| matches!(kind, Kind::Curve | Kind::Surface)) =>
            {
                KindText {
                    label: "Shape",
                    noun: "a shape",
                    plural: "shapes",
                    hue: Hue::Lime,
                    doc: "A curve or a surface.",
                }
            }
            _ => KindText {
                label: "Anything",
                noun: "anything",
                plural: "anything",
                hue: Hue::Zinc,
                doc: "",
            },
        }
    }
}

/// How a [`Kind`], or several of them together, is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindText {
    pub label: &'static str,
    /// One of them within a sentence, like `a curve`.
    pub noun: &'static str,
    /// Many of them within a sentence, like `curves`.
    pub plural: &'static str,
    /// Its color. No two kinds share one.
    pub hue: Hue,
    pub doc: &'static str,
}

/// A data type, by the name it is registered under.
#[derive(Debug, Clone, Copy)]
pub struct TypeMeta {
    pub name: &'static str,
    /// What it is called where it matters how a value is made, like `Tube`.
    /// Everywhere else its `kind` says enough.
    pub label: &'static str,
    pub kind: Kind,
    /// What people have to know besides its kind, as it decides where a value
    /// fits, like `per pixel`. Empty if there is nothing.
    pub note: &'static str,
    /// Whether a value stands for many, however few elements hold it, like
    /// points spread over a surface which are made where they are drawn.
    pub many: bool,
    pub doc: &'static str,
}

/// A trait, by its name.
#[derive(Debug, Clone, Copy)]
pub struct TraitMeta {
    pub name: &'static str,
    /// What values of its types are seen as.
    pub kinds: &'static [Kind],
    pub doc: &'static str,
}

/// A node or a generic node, by its id. The versions of a generic node are
/// described by it.
#[derive(Debug, Clone, Copy)]
pub struct NodeMeta {
    pub id: &'static str,
    pub label: &'static str,
    /// Where it is found in a palette, like `Curve`.
    pub category: &'static str,
    pub doc: &'static str,
    pub inputs: &'static [PortMeta],
    pub outputs: &'static [PortMeta],
}

/// A port of a node, by its name: how the node uses it.
#[derive(Debug, Clone, Copy)]
pub struct PortMeta {
    pub name: &'static str,
    /// Empty to make one of the name.
    pub label: &'static str,
    pub doc: &'static str,
    /// What the numbers of an input are.
    pub quantity: Quantity,
    /// The heading it is under where the inputs of a node are listed, empty for the
    /// ones above all headings. A node can have its inputs in another order.
    pub section: &'static str,
}

/// What the numbers typed into an input are: how they are shown and dragged, and
/// which ones make sense. Nothing which runs knows of it, so what is linked can be
/// any number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Quantity {
    /// Nothing more is known of it.
    #[default]
    Number,
    /// A place or a way, in meters.
    Length,
    /// A length which is never negative, like a radius.
    Size,
    /// In degrees.
    Angle,
    /// From nothing at `0` to all of it at `1`.
    Fraction,
    /// How many times, never negative.
    Factor,
    Count,
    /// Any other gives another result, and none is larger than another.
    Seed,
    /// Red, green and blue from `0` to `1`, as light adds up, not as a file of an
    /// image has them.
    Color,
    /// Like a color, as bright as one likes.
    Light,
}

impl Quantity {
    /// What stands behind the number.
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Length | Self::Size => "m",
            Self::Angle => "°",
            Self::Number
            | Self::Fraction
            | Self::Factor
            | Self::Count
            | Self::Seed
            | Self::Color
            | Self::Light => "",
        }
    }

    /// The smallest and the largest number to type in.
    pub const fn limits(self) -> [f32; 2] {
        match self {
            Self::Number | Self::Length | Self::Angle => [f32::MIN, f32::MAX],
            Self::Size | Self::Factor | Self::Count | Self::Seed | Self::Light => [0.0, f32::MAX],
            Self::Fraction | Self::Color => [0.0, 1.0],
        }
    }

    /// How much a number of `value` changes for each pixel it is dragged.
    pub fn step(self, value: f64) -> f64 {
        match self {
            Self::Angle => 1.0,
            Self::Fraction | Self::Color => 0.01,
            Self::Seed => 0.1,
            Self::Count => (value.abs() / 100.0).max(0.1),
            // A hundredth of its size, as a power of ten: a wall of 5 m and a
            // screw of 5 mm can both be dragged.
            Self::Number | Self::Length | Self::Size | Self::Factor | Self::Light => {
                match value.abs() {
                    0.0 => 0.01,
                    value => 10f64.powf(value.log10().floor() - 2.0).max(0.0001),
                }
            }
        }
    }
}

impl PortMeta {
    /// The label, or one made of the name: `ring_count` is `Ring count`.
    pub fn label(&self) -> String {
        match self.label.is_empty() {
            true => label_of(self.name),
            false => self.label.into(),
        }
    }
}

/// A name for people made of an identifier: `ring_count` is `Ring count`.
pub fn label_of(name: &str) -> String {
    let mut label = name.replace(['_', '-'], " ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}

/// Documentation as written in doc comments, as markdown: the space every
/// line starts with in a doc comment taken off.
pub fn markdown(doc: &str) -> String {
    doc.lines()
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// The first paragraph of some documentation: what a tooltip shows.
pub fn summary(doc: &str) -> String {
    let doc = markdown(doc);
    doc.split("\n\n")
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Everything that is described, by id.
#[derive(Debug, Default, Clone)]
pub struct MetaRegistry {
    types: HashMap<&'static str, TypeMeta>,
    traits: HashMap<&'static str, TraitMeta>,
    nodes: HashMap<&'static str, NodeMeta>,
    gizmos: HashMap<&'static str, GizmoMeta>,
}

impl MetaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_type(&mut self, meta: TypeMeta) {
        self.types.insert(meta.name, meta);
    }

    pub fn add_trait(&mut self, meta: TraitMeta) {
        self.traits.insert(meta.name, meta);
    }

    pub fn add_node(&mut self, meta: NodeMeta) {
        self.nodes.insert(meta.id, meta);
    }

    pub fn add_gizmo(&mut self, gizmo: GizmoMeta) {
        self.gizmos.insert(gizmo.node, gizmo);
    }

    /// The gizmo of the node `id`, if it has one.
    pub fn gizmo(&self, id: &str) -> Option<&GizmoMeta> {
        self.gizmos.get(id)
    }

    pub fn ty(&self, name: &str) -> Option<&TypeMeta> {
        self.types.get(name)
    }

    pub fn tr(&self, name: &str) -> Option<&TraitMeta> {
        self.traits.get(name)
    }

    /// A node, or for a version of a generic node, which is called like
    /// `curve.sweep<circle>`, the generic node.
    pub fn node(&self, id: &str) -> Option<&NodeMeta> {
        self.nodes.get(id).or_else(|| {
            let generic = id.split_once('<')?.0;
            self.nodes.get(generic)
        })
    }

    pub fn types(&self) -> impl Iterator<Item = &TypeMeta> {
        self.types.values()
    }

    pub fn traits(&self) -> impl Iterator<Item = &TraitMeta> {
        self.traits.values()
    }

    pub fn nodes(&self) -> impl Iterator<Item = &NodeMeta> {
        self.nodes.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_comments_become_markdown() {
        let doc = " The first line.\n continued.\n\n More `detail`.\n";
        assert_eq!(
            markdown(doc),
            "The first line.\ncontinued.\n\nMore `detail`."
        );
        assert_eq!(summary(doc), "The first line.\ncontinued.");
    }

    #[test]
    fn kinds_are_told_apart() {
        let texts: Vec<_> = Kind::ALL.iter().map(|kind| kind.text()).collect();
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                assert!(a.hue != b.hue && a.label != b.label, "{a:?} {b:?}");
            }
        }
        let of = |kinds: &[Kind]| Kind::text_of(kinds).label;
        assert_eq!(of(&[Kind::Curve]), "Curve");
        assert_eq!(of(&[Kind::Surface, Kind::Surface]), "Surface");
        assert_eq!(of(&[Kind::Surface, Kind::Curve]), "Shape");
        assert_eq!(of(&[Kind::Surface, Kind::Number]), "Anything");
        assert_eq!(of(&[]), "Anything");
        let shape = Kind::text_of(&[Kind::Surface, Kind::Curve]);
        assert!(texts.iter().all(|kind| kind.hue != shape.hue));
    }

    #[test]
    fn labels_are_made_of_names() {
        assert_eq!(label_of("ring_count"), "Ring count");
        assert_eq!(label_of("t"), "T");
        let port = PortMeta {
            name: "points",
            label: "Control points",
            doc: "",
            quantity: Quantity::Number,
            section: "",
        };
        assert_eq!(port.label(), "Control points");
    }

    #[test]
    fn versions_are_described_by_their_generic_node() {
        let mut meta = MetaRegistry::new();
        meta.add_node(NodeMeta {
            id: "curve.sweep",
            label: "Sweep",
            category: "Curve",
            doc: "",
            inputs: &[],
            outputs: &[],
        });
        assert_eq!(meta.node("curve.sweep<circle>").unwrap().label, "Sweep");
        assert!(meta.node("curve.nope").is_none());
    }
}
