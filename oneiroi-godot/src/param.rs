//! Parameters of graphs as properties of Godot.

use godot::{
    builtin::VariantType,
    prelude::*,
    register::info::{PropertyHint, PropertyHintInfo, PropertyInfo, PropertyUsageFlags},
};
use oneiroi::{
    node::Cardinality,
    nodes::meta::{Quantity, label_of},
    types::{FieldType, Layout, Scalar, TypeInfo},
};
use oneiroi_document::{PinType, PortView};

/// What an element of a parameter is in Godot.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Element {
    Float,
    Int,
    Vector2,
    Vector3,
    /// Three numbers which are the light a color has.
    Color,
    Vector4,
}

impl Element {
    /// `None` for what nobody types in, like a curve.
    fn of(ty: &TypeInfo, quantity: Quantity) -> Option<Self> {
        let Layout::Value(field) = ty.layout else {
            return None;
        };
        let element = match field {
            FieldType::F32 => Self::Float,
            FieldType::U32 => Self::Int,
            FieldType::Vec2 => Self::Vector2,
            FieldType::Vec3 => match quantity {
                Quantity::Color | Quantity::Light => Self::Color,
                Quantity::Number
                | Quantity::Length
                | Quantity::Size
                | Quantity::Angle
                | Quantity::Fraction
                | Quantity::Factor
                | Quantity::Count
                | Quantity::Seed => Self::Vector3,
            },
            FieldType::Vec4 => Self::Vector4,
            FieldType::Mat4 | FieldType::Pad(_) | FieldType::Struct { .. } => return None,
        };
        (ty.words as usize == element.words()).then_some(element)
    }

    fn words(self) -> usize {
        match self {
            Self::Float | Self::Int => 1,
            Self::Vector2 => 2,
            Self::Vector3 | Self::Color => 3,
            Self::Vector4 => 4,
        }
    }

    fn scalar(self) -> Scalar {
        match self {
            Self::Int => Scalar::U32,
            Self::Float | Self::Vector2 | Self::Vector3 | Self::Color | Self::Vector4 => {
                Scalar::F32
            }
        }
    }
}

/// A parameter somebody can set.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    element: Element,
    /// Whether it is a list.
    many: bool,
    pub default: Vec<u32>,
    quantity: Quantity,
    choices: Vec<String>,
}

impl Param {
    /// `None` for what can't be typed in.
    pub fn new(view: PortView) -> Option<Self> {
        let PinType::Exact(ty) = view.ty else {
            return None;
        };
        let many = match view.cardinality {
            Cardinality::One => false,
            Cardinality::Many => true,
            Cardinality::Grouped => return None,
        };
        let element = Element::of(&ty, view.quantity)?;
        (many || view.default.len() == element.words()).then_some(Self {
            name: view.name,
            element,
            many,
            default: view.default,
            quantity: view.quantity,
            choices: view.choices,
        })
    }

    /// How it is shown, under the name `property`. Godot only saves it if it is `set`:
    /// it does not know the default of a property which only some nodes have.
    pub fn info(&self, property: &str, set: bool) -> PropertyInfo {
        PropertyInfo {
            variant_type: self.default().get_type(),
            class_name: StringName::default(),
            property_name: property.into(),
            hint_info: self.hint(),
            usage: match set {
                true => PropertyUsageFlags::DEFAULT,
                false => PropertyUsageFlags::EDITOR,
            },
        }
    }

    fn hint(&self) -> PropertyHintInfo {
        let (hint, text) = match self.element {
            _ if self.many => (PropertyHint::NONE, String::new()),
            Element::Int if !self.choices.is_empty() => {
                let labels: Vec<_> = self.choices.iter().map(|name| label_of(name)).collect();
                (PropertyHint::ENUM, labels.join(","))
            }
            // Bright light has the intensity Godot's own picker has for it.
            Element::Color => (PropertyHint::COLOR_NO_ALPHA, String::new()),
            Element::Int
            | Element::Float
            | Element::Vector2
            | Element::Vector3
            | Element::Vector4 => (PropertyHint::RANGE, self.range()),
        };
        PropertyHintInfo {
            hint,
            hint_string: GString::from(&text),
        }
    }

    /// From where to where it is dragged. An end which is no limit can be passed.
    fn range(&self) -> String {
        let [low, high] = self.quantity.limits();
        let low = match self.element.scalar() {
            Scalar::U32 => low.max(0.0),
            Scalar::F32 => low,
        };
        let far = match self.quantity {
            Quantity::Angle => 360.0,
            _ => 100.0,
        };
        let step = match (self.element.scalar(), self.quantity) {
            (Scalar::U32, _) => "1",
            (Scalar::F32, Quantity::Angle) => "0.1",
            (Scalar::F32, _) => "0.001",
        };
        let mut text = match low == f32::MIN {
            true => format!("{},", -far),
            false => format!("{low},"),
        };
        match high == f32::MAX {
            true => text += &format!("{far},{step},or_greater"),
            false => text += &format!("{high},{step}"),
        }
        if low == f32::MIN {
            text += ",or_less";
        }
        // A slider over a range nobody chose says nothing.
        if low == f32::MIN || high == f32::MAX {
            text += ",hide_slider";
        }
        match self.quantity.unit() {
            "" => {}
            unit => text += &format!(",suffix:{unit}"),
        }
        text
    }

    pub fn default(&self) -> Variant {
        self.variant(&self.default)
    }

    /// `words` as Godot has them.
    pub fn variant(&self, words: &[u32]) -> Variant {
        let floats: Vec<f32> = words.iter().map(|word| f32::from_bits(*word)).collect();
        let vec2 = |at: &[f32; 2]| Vector2::new(at[0], at[1]);
        let vec3 = |at: &[f32; 3]| Vector3::new(at[0], at[1], at[2]);
        let vec4 = |at: &[f32; 4]| Vector4::new(at[0], at[1], at[2], at[3]);
        let color = |at: &[f32; 3]| Color::from_rgb(at[0], at[1], at[2]).linear_to_srgb();
        if !self.many {
            return match self.element {
                // The shortest number which is the same, so a file says 1.6 and
                // not 1.60000002384186.
                Element::Float => {
                    let short = floats[0].to_string().parse::<f64>();
                    short.unwrap_or(floats[0].into()).to_variant()
                }
                Element::Int => i64::from(words[0]).to_variant(),
                Element::Vector2 => vec2(&floats.as_chunks().0[0]).to_variant(),
                Element::Vector3 => vec3(&floats.as_chunks().0[0]).to_variant(),
                Element::Color => color(&floats.as_chunks().0[0]).to_variant(),
                Element::Vector4 => vec4(&floats.as_chunks().0[0]).to_variant(),
            };
        }
        match self.element {
            Element::Float => PackedFloat32Array::from(floats).to_variant(),
            Element::Int => {
                let ints = words.iter().map(|word| i64::from(*word));
                ints.collect::<PackedInt64Array>().to_variant()
            }
            Element::Vector2 => {
                let all = floats.as_chunks().0.iter().map(vec2);
                all.collect::<PackedVector2Array>().to_variant()
            }
            Element::Vector3 => {
                let all = floats.as_chunks().0.iter().map(vec3);
                all.collect::<PackedVector3Array>().to_variant()
            }
            Element::Color => {
                let all = floats.as_chunks().0.iter().map(color);
                all.collect::<PackedColorArray>().to_variant()
            }
            Element::Vector4 => {
                let all = floats.as_chunks().0.iter().map(vec4);
                all.collect::<PackedVector4Array>().to_variant()
            }
        }
    }

    /// The words of what Godot gives. `None` if it is something else than this
    /// parameter. A number which is not negative in the graph becomes 0 before it is.
    pub fn words(&self, value: &Variant) -> Option<Vec<u32>> {
        let int = |value: i64| value.clamp(0, i64::from(u32::MAX)) as u32;
        let color = |color: Color| {
            let light = color.srgb_to_linear();
            [light.r, light.g, light.b]
        };
        let bits = |floats: &[f32]| -> Vec<u32> { floats.iter().map(|at| at.to_bits()).collect() };
        if self.many {
            return Some(match self.element {
                Element::Float => bits(value.try_to::<PackedFloat32Array>().ok()?.as_slice()),
                Element::Int => match value.get_type() {
                    VariantType::PACKED_INT32_ARRAY => {
                        let ints = value.try_to::<PackedInt32Array>().ok()?;
                        ints.as_slice().iter().map(|at| int((*at).into())).collect()
                    }
                    _ => {
                        let ints = value.try_to::<PackedInt64Array>().ok()?;
                        ints.as_slice().iter().map(|at| int(*at)).collect()
                    }
                },
                Element::Vector2 => {
                    let all = value.try_to::<PackedVector2Array>().ok()?;
                    let all = all.as_slice().iter().flat_map(|at| [at.x, at.y]);
                    all.map(f32::to_bits).collect()
                }
                Element::Vector3 => {
                    let all = value.try_to::<PackedVector3Array>().ok()?;
                    let all = all.as_slice().iter().flat_map(|at| [at.x, at.y, at.z]);
                    all.map(f32::to_bits).collect()
                }
                Element::Color => {
                    let all = value.try_to::<PackedColorArray>().ok()?;
                    let all = all.as_slice().iter().flat_map(|at| color(*at));
                    all.map(f32::to_bits).collect()
                }
                Element::Vector4 => {
                    let all = value.try_to::<PackedVector4Array>().ok()?;
                    let all = all.as_slice().iter();
                    let all = all.flat_map(|at| [at.x, at.y, at.z, at.w]);
                    all.map(f32::to_bits).collect()
                }
            });
        }
        // What a script says without a point is an integer.
        let float = || match value.get_type() {
            VariantType::INT => value.try_to::<i64>().ok().map(|value| value as f32),
            _ => value.try_to::<f64>().ok().map(|value| value as f32),
        };
        Some(match self.element {
            Element::Float => bits(&[float()?]),
            Element::Int => match value.get_type() {
                VariantType::FLOAT => vec![int(value.try_to::<f64>().ok()? as i64)],
                _ => vec![int(value.try_to::<i64>().ok()?)],
            },
            Element::Vector2 => {
                let at = value.try_to::<Vector2>().ok()?;
                bits(&[at.x, at.y])
            }
            Element::Vector3 => {
                let at = value.try_to::<Vector3>().ok()?;
                bits(&[at.x, at.y, at.z])
            }
            Element::Color => bits(&color(value.try_to::<Color>().ok()?)),
            Element::Vector4 => {
                let at = value.try_to::<Vector4>().ok()?;
                bits(&[at.x, at.y, at.z, at.w])
            }
        })
    }
}
