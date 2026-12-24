//! Values as they are typed in and drawn.

use glam::Vec2;
use oneiroi_core::{
    node::Cardinality,
    types::{Scalar, TypeInfo},
};
use oneiroi_graph::{NodeId, Value};
use oneiroi_nodes::{
    curve::{Interpolation, curve_through},
    meta::Quantity,
};

pub fn format_value(value: &Value) -> String {
    let join = |values: Vec<String>| values.join(", ");
    match value {
        Value::F32(values) => join(values.iter().map(|v| v.to_string()).collect()),
        Value::U32(values) => join(values.iter().map(|v| v.to_string()).collect()),
        Value::Text(text) => text.clone(),
    }
}

/// Reads numbers separated by commas or spaces.
pub fn parse_value(text: &str, scalar: Scalar) -> Option<Value> {
    let numbers = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty());
    Some(match scalar {
        Scalar::F32 => Value::F32(numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?),
        Scalar::U32 => Value::U32(numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?),
    })
}

pub(crate) fn words_to_value(words: &[u32], scalar: Scalar) -> Value {
    match scalar {
        Scalar::F32 => Value::F32(bytemuck::cast_slice(words).to_vec()),
        Scalar::U32 => Value::U32(words.to_vec()),
    }
}

pub(crate) fn value_words(value: &Value) -> Vec<u32> {
    match value {
        Value::F32(values) => bytemuck::cast_slice(values).to_vec(),
        Value::U32(values) => values.clone(),
        // Names are no numbers: an input which takes one is typed into as
        // text, see `crate::Document::set_input`.
        Value::Text(_) => Vec::new(),
    }
}

/// One number of every element of a type, as it is typed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    /// What it is called: the axis of a vector, the name of a field, both
    /// for a vector which is one of many fields, or nothing at all for a
    /// plain number.
    pub label: String,
    /// `x`, `y`, `z` or `w` if it is one of a vector.
    pub axis: Option<&'static str>,
    pub scalar: Scalar,
}

const AXES: [&str; 4] = ["x", "y", "z", "w"];

/// The numbers an element of `ty` is typed in as, one after the other like
/// its words. None for a type which is not typed in but linked, like a
/// curve: one with matrices, padding or more than four numbers.
pub fn components(ty: &TypeInfo) -> Option<Vec<Component>> {
    use oneiroi_core::types::{FieldType, Layout};

    fn of(
        field: &'static str,
        ty: FieldType,
        vectors: usize,
        out: &mut Vec<Component>,
    ) -> Option<()> {
        let axes = match ty {
            FieldType::F32 | FieldType::U32 => 0,
            FieldType::Vec2 => 2,
            FieldType::Vec3 => 3,
            FieldType::Vec4 => 4,
            FieldType::Mat4 | FieldType::Pad(_) | FieldType::Struct { .. } => return None,
        };
        let scalar = match ty {
            FieldType::U32 => Scalar::U32,
            _ => Scalar::F32,
        };
        if axes == 0 {
            out.push(Component {
                label: field.into(),
                axis: None,
                scalar,
            });
        }
        for axis in &AXES[..axes] {
            // A vector among other vectors needs the name of its field.
            let label = match vectors > 1 {
                true => format!("{field} {axis}"),
                false => axis.to_string(),
            };
            out.push(Component {
                label,
                axis: Some(axis),
                scalar,
            });
        }
        Some(())
    }

    let mut out = Vec::new();
    match ty.layout {
        Layout::Value(field) => of("", field, 1, &mut out)?,
        Layout::Struct(fields) => {
            let is_vector = |field: &&oneiroi_core::types::Field| {
                matches!(
                    field.ty,
                    FieldType::Vec2 | FieldType::Vec3 | FieldType::Vec4
                )
            };
            let vectors = fields.iter().filter(is_vector).count();
            for field in fields {
                of(field.name, field.ty, vectors, &mut out)?;
            }
        }
    }
    (out.len() <= 4 && out.len() == ty.words as usize).then_some(out)
}

/// A number as it is shown to edit.
pub(crate) fn format_word(word: u32, scalar: Scalar) -> String {
    match scalar {
        Scalar::F32 => f32::from_bits(word).to_string(),
        Scalar::U32 => word.to_string(),
    }
}

/// The number of `word` to read at a glance: to a thousandth.
pub(crate) fn short_number(word: u32, scalar: Scalar) -> String {
    match scalar {
        // Adding zero makes a negative one positive.
        Scalar::F32 => {
            let rounded = (f64::from(f32::from_bits(word)) * 1000.0).round() / 1000.0 + 0.0;
            rounded.to_string()
        }
        Scalar::U32 => word.to_string(),
    }
}

/// A number typed in, as its word: a finite one for a float.
pub fn parse_word(text: &str, scalar: Scalar) -> Option<u32> {
    let text = text.trim();
    match scalar {
        Scalar::F32 => text
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .map(f32::to_bits),
        Scalar::U32 => text.parse::<u32>().ok(),
    }
}

/// `word` within the limits of `quantity`.
pub(crate) fn limited(word: u32, scalar: Scalar, quantity: Quantity) -> u32 {
    let [min, max] = quantity.limits();
    match scalar {
        Scalar::F32 => f32::from_bits(word).clamp(min, max).to_bits(),
        Scalar::U32 => word,
    }
}

/// What can be typed in, number by number: an input of a node, or what a
/// parameter of the open graph starts at.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Input(NodeId, String),
    Param(String),
}

/// A curve drawn as a graph over `x`, see [`crate::Document::curve_drawing`].
#[derive(Debug, Clone, PartialEq)]
pub struct CurveDrawing {
    /// The points it goes through or is pulled by.
    pub points: Vec<Vec2>,
    /// Which of [`INTERPOLATIONS`] gets it from point to point.
    pub interpolation: usize,
    /// Whether it is drawn right at an input, without a node of its own.
    pub inline: bool,
}

impl CurveDrawing {
    /// The curve as points close enough together to draw it as straight
    /// lines between them.
    pub fn line(&self) -> Vec<Vec2> {
        const STEPS: usize = 16;
        curve_through(&self.points, Interpolation::from_choice(self.interpolation))
            .iter()
            .flat_map(|segment| {
                (0..=STEPS)
                    .map(move |step| segment.evaluate(step as f32 / STEPS as f32).0.truncate())
            })
            .collect()
    }
}

/// What a [`Target`] holds, to type in number by number.
#[derive(Debug, Clone, PartialEq)]
pub struct Fields {
    pub components: Vec<Component>,
    /// The number of every component of every element, one after the other.
    pub words: Vec<u32>,
    /// Whether it takes a single element, or as many as there are.
    pub cardinality: Cardinality,
    /// What the numbers are, all of them the same.
    pub quantity: Quantity,
}

impl Fields {
    /// How many elements there are.
    pub fn len(&self) -> usize {
        self.words.len() / self.components.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    fn word(&self, element: usize, component: usize) -> u32 {
        self.words[element * self.components.len() + component]
    }

    /// The number `component` of an element, as it is shown.
    pub fn text(&self, element: usize, component: usize) -> String {
        let word = self.word(element, component);
        format_word(word, self.components[component].scalar)
    }

    /// The same number to calculate with.
    pub fn number(&self, element: usize, component: usize) -> f64 {
        let word = self.word(element, component);
        match self.components[component].scalar {
            Scalar::F32 => f32::from_bits(word).into(),
            Scalar::U32 => word.into(),
        }
    }
}
