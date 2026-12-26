use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec2, Vec3};

mod bounds;
mod distribute;

pub use bounds::Bounds;
pub use distribute::{DistributeRecipe, Domain, Spacing, Strategy};

/// What the 32-bit words of a [`DataType`] are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    F32,
    U32,
}

/// One part of a [`DataType`], in the order it is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    F32,
    U32,
    Vec2,
    Vec3,
    Vec4,
    /// Four columns of four floats.
    Mat4,
    /// Words which are stored but mean nothing.
    Pad(u32),
    /// Another struct, with its fields right in place.
    Struct {
        wgsl: &'static str,
        fields: &'static [Field],
    },
}

impl FieldType {
    pub const fn words(&self) -> u32 {
        match self {
            Self::F32 | Self::U32 => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 => 4,
            Self::Mat4 => 16,
            Self::Pad(words) => *words,
            Self::Struct { fields, .. } => Layout::Struct(fields).words(),
        }
    }

    /// The WGSL type, which padding has none of.
    pub const fn wgsl(&self) -> Option<&'static str> {
        Some(match self {
            Self::F32 => "f32",
            Self::U32 => "u32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec4 => "vec4<f32>",
            Self::Mat4 => "mat4x4<f32>",
            Self::Struct { wgsl, .. } => wgsl,
            Self::Pad(_) => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub ty: FieldType,
}

impl Field {
    pub const fn new(name: &'static str, ty: FieldType) -> Self {
        Self { name, ty }
    }

    pub const fn pad(words: u32) -> Self {
        Self::new("", FieldType::Pad(words))
    }

    /// A field which is a whole other data type.
    pub const fn nested(name: &'static str, ty: TypeInfo) -> Self {
        match ty.layout {
            Layout::Value(field) => Self::new(name, field),
            Layout::Struct(fields) => Self::new(
                name,
                FieldType::Struct {
                    wgsl: ty.wgsl,
                    fields,
                },
            ),
        }
    }
}

/// How the words of a [`DataType`] are laid out. Shaders are generated
/// from this, so a type never has to be described twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// A type WGSL has built in.
    Value(FieldType),
    /// A struct with these fields, one right after the other.
    Struct(&'static [Field]),
}

impl Layout {
    pub const fn words(&self) -> u32 {
        match self {
            Self::Value(ty) => ty.words(),
            Self::Struct(fields) => {
                let mut words = 0;
                let mut index = 0;
                while index < fields.len() {
                    words += fields[index].ty.words();
                    index += 1;
                }
                words
            }
        }
    }
}

/// Layout information of a [`DataType`] shared by every backend.
#[derive(Debug, Clone, Copy)]
pub struct TypeInfo {
    /// Unique name. Ports are type-checked by comparing it.
    pub name: &'static str,
    /// The WGSL type the generated page loader decodes into.
    pub wgsl: &'static str,
    /// Size of one element in 32-bit words.
    pub words: u32,
    /// What those words are, which is how a value is written by hand.
    pub scalar: Scalar,
    pub layout: Layout,
    /// Whether an element is only a part of a shape, and a whole group of
    /// them is one: the segments of a curve, the patches of a surface. One
    /// such shape is all elements of a value without offsets, and a list of
    /// them comes with offsets, a group for each. See [`Items`](crate::node::Items).
    pub composite: bool,
    /// For references to a shape: the type of the shape. A value of such a type is a
    /// table of [`ReferenceRow`]s, and the shape is a companion of it, see
    /// [`TypeInfo::references`].
    pub prototype: Option<&'static TypeInfo>,
}

impl TypeInfo {
    /// The type of references to `prototype`: rows which each put a group of a value of
    /// `prototype` somewhere. The shape is passed along by reference, behind the
    /// rows. `name` has to be unique like any other, by convention
    /// `instances<name of the prototype>`.
    pub const fn references(name: &'static str, prototype: &'static TypeInfo) -> TypeInfo {
        TypeInfo {
            name,
            prototype: Some(prototype),
            ..ReferenceRow::INFO
        }
    }
}

impl TypeInfo {
    /// Whether values of this type are stored as elements of `element`:
    /// of the type itself, or for a type with a prototype, reference rows or
    /// any other type which is laid out the same, which a type for every
    /// shape is made of the way [`TypeInfo::references`] makes references.
    pub fn stored_as(&self, element: &TypeInfo) -> bool {
        self == element
            || (self.prototype.is_some()
                && (*element == ReferenceRow::INFO
                    || (self.words == element.words && self.layout == element.layout)))
    }
}

impl PartialEq for TypeInfo {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.words == other.words
    }
}

/// A set of data types which can stand in for each other at a port.
///
/// A generic node names a trait instead of a type at such a port. Which
/// data types implement it is decided by the node variants registered for
/// them, see [`NodeRegistry::register_variant`].
///
/// [`NodeRegistry::register_variant`]: crate::node::NodeRegistry::register_variant
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Trait {
    /// Unique name.
    pub name: &'static str,
}

/// A type whose values can flow between nodes.
///
/// Every value is stored as a slice of `Self` inside the word pages of the
/// [`Store`](crate::store::Store), so a type must be made of whole 32-bit
/// words and must not need more than 4 byte alignment.
pub trait DataType: Pod {
    const NAME: &'static str;
    const WGSL: &'static str;
    const SCALAR: Scalar;
    const LAYOUT: Layout;
    /// See [`TypeInfo::composite`].
    const COMPOSITE: bool = false;

    const INFO: TypeInfo = {
        assert!(
            align_of::<Self>() <= 4 && size_of::<Self>().is_multiple_of(4) && size_of::<Self>() > 0,
            "a DataType must be made of whole 32-bit words"
        );
        assert!(
            Self::LAYOUT.words() as usize * 4 == size_of::<Self>(),
            "the layout of a DataType must cover all of it"
        );
        TypeInfo {
            name: Self::NAME,
            wgsl: Self::WGSL,
            words: (size_of::<Self>() / 4) as u32,
            scalar: Self::SCALAR,
            layout: Self::LAYOUT,
            composite: Self::COMPOSITE,
            prototype: None,
        }
    };
}

macro_rules! data_type {
    ($ty:ty, $name:literal, $wgsl:literal, $scalar:ident, $field:ident) => {
        impl DataType for $ty {
            const NAME: &'static str = $name;
            const WGSL: &'static str = $wgsl;
            const SCALAR: Scalar = Scalar::$scalar;
            const LAYOUT: Layout = Layout::Value(FieldType::$field);
        }
    };
}

data_type!(u32, "u32", "u32", U32, U32);
data_type!(f32, "f32", "f32", F32, F32);
data_type!(Vec2, "vec2", "vec2<f32>", F32, Vec2);
data_type!(Vec3, "vec3", "vec3<f32>", F32, Vec3);
// glam's Vec4 is 16 byte aligned, so the plain array is the storage form.
data_type!([f32; 4], "vec4", "vec4<f32>", F32, Vec4);

/// Turning, scaling by the same amount in every direction, and then
/// moving. Lengths only change by the scale and angles not at all, so
/// everything a shape keeps about itself, like the lengths and poses of
/// a curve, stays true of it once it is placed.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Similarity {
    /// A unit quaternion, `x`, `y`, `z` and then `w`.
    pub rotation: [f32; 4],
    pub offset: Vec3,
    pub scale: f32,
}

impl Similarity {
    pub const IDENTITY: Self = Self {
        rotation: [0.0, 0.0, 0.0, 1.0],
        offset: Vec3::ZERO,
        scale: 1.0,
    };

    pub fn new(rotation: Quat, scale: f32, offset: Vec3) -> Self {
        Self {
            rotation: rotation.normalize().to_array(),
            offset,
            scale,
        }
    }

    pub fn rotation(&self) -> Quat {
        Quat::from_array(self.rotation)
    }

    /// Where `point` goes.
    pub fn point(&self, point: Vec3) -> Vec3 {
        self.rotation() * point * self.scale + self.offset
    }

    /// Where a direction goes: only turned.
    pub fn direction(&self, direction: Vec3) -> Vec3 {
        self.rotation() * direction
    }

    /// `inner` first and then `self`.
    pub fn then(&self, inner: &Similarity) -> Similarity {
        let rotation = self.rotation() * inner.rotation();
        Similarity {
            rotation: rotation.normalize().to_array(),
            offset: self.point(inner.offset),
            scale: self.scale * inner.scale,
        }
    }
}

impl DataType for Similarity {
    const NAME: &'static str = "similarity";
    const WGSL: &'static str = "Similarity";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("rotation", FieldType::Vec4),
        Field::new("offset", FieldType::Vec3),
        Field::new("scale", FieldType::F32),
    ]);
}

/// How a shape is turned where it is put onto a point.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// As the pose there is turned.
    Pose = 0,
    /// Upright: its `x` along where the curve heads, seen from above, and
    /// its `y` up, like a fence along a path.
    Upright = 1,
    /// Not at all: only moved.
    Position = 2,
}

impl Align {
    pub const CHOICES: &[&str] = &["pose", "upright", "position"];

    pub const WGSL: &str = crate::wgsl_words!(Align {
        Pose,
        Upright,
        Position,
    });

    /// The alignment of choice `index`, see
    /// [`Inputs::choice`](crate::node::Inputs::choice). Like the
    /// shader, anything beyond the last is the last.
    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Pose,
            1 => Self::Upright,
            _ => Self::Position,
        }
    }
}

/// One reference to a shape: where a group of the shape goes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ReferenceRow {
    pub transform: Similarity,
    /// Which group of the shape.
    pub group: u32,
    /// How many elements of the shape all rows before this one have
    /// together. Every element of all references has an index of its own
    /// that way, and the row of one is found by a binary search.
    ///
    /// In the rows a view makes for itself, a number of the reference which
    /// stays the same from frame to frame.
    pub first: u32,
}

/// How many elements all references have together, and how their
/// rows repeat: in blocks of `block_rows` rows which cover `block_elements`
/// elements each, every block with the same groups in the same order.
///
/// References on points are a block per point, for example. The row of an
/// element of all references is then found by dividing, and by looking among
/// the rows of one block only. Without any blocks (`block_rows` of zero)
/// all rows are a single one.
///
/// Many references to many references are not written out: with
/// `places` the value holds that many rows which each put a whole block somewhere, and
/// behind them the rows of a single block. With `outer` those places are in places
/// themselves, whose rows are in front of theirs. See [`ReferenceTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReferenceTotal {
    pub elements: u32,
    pub block_rows: u32,
    pub block_elements: u32,
    /// How many rows in front are the places of blocks, 0 if every reference has a row.
    pub places: u32,
    /// How many rows in front of those are places of all of them together, 0 if each of
    /// `places` is there once. Three levels are enough for any nesting: which ones are
    /// folded together says Reference on Points.
    pub outer: u32,
}

impl ReferenceTotal {
    pub const WORDS: usize = 5;

    /// References which are a single block.
    pub fn single(rows: u32, elements: u32) -> Self {
        Self {
            elements,
            block_rows: rows,
            block_elements: elements,
            places: 0,
            outer: 0,
        }
    }

    /// `count` times the references to `block`, one after the other.
    pub fn repeated(count: u32, block: ReferenceTotal, rows: u32) -> Self {
        Self {
            elements: count.saturating_mul(block.elements),
            block_rows: rows,
            block_elements: block.elements,
            places: 0,
            outer: 0,
        }
    }

    /// How many references a value of `rows` rows is.
    pub fn references(&self, rows: u32) -> u32 {
        match self.places {
            0 => rows,
            places => (self.outer.max(1))
                .saturating_mul(places)
                .saturating_mul(self.block_rows),
        }
    }

    /// How many rows are in front of those of the block.
    pub fn place_rows(&self) -> u32 {
        self.outer + self.places
    }

    pub fn words(&self) -> Vec<u32> {
        vec![
            self.elements,
            self.block_rows,
            self.block_elements,
            self.places,
            self.outer,
        ]
    }

    pub fn of_words(words: &[u32]) -> Self {
        let word = |index: usize| words.get(index).copied().unwrap_or(0);
        Self {
            elements: word(0),
            block_rows: word(1),
            block_elements: word(2),
            places: word(3),
            outer: word(4),
        }
    }
}

/// The rows of references, whichever way they are kept, see [`ReferenceTotal::places`]: reference
/// `index` is the one of row `index % block` in place `index / block`. That is a row of
/// `places`, or with `outer` place `index / block % places` in the outer one before it.
#[derive(Debug, Clone, Copy)]
pub struct ReferenceTable<'a> {
    /// Where all of `places` are, if they are in places themselves.
    pub outer: &'a [ReferenceRow],
    /// Where each block is. The [`first`](ReferenceRow::first) of a place is the first element
    /// of its block, its [`group`](ReferenceRow::group) means nothing.
    pub places: &'a [ReferenceRow],
    /// The rows of one block, or of all references without any places.
    pub rows: &'a [ReferenceRow],
}

impl<'a> ReferenceTable<'a> {
    pub fn new(rows: &'a [ReferenceRow], total: ReferenceTotal) -> Self {
        let (outer, rows) = rows.split_at((total.outer as usize).min(rows.len()));
        let (places, rows) = rows.split_at((total.places as usize).min(rows.len()));
        Self {
            outer,
            places,
            rows,
        }
    }

    /// How many references there are.
    pub fn len(&self) -> usize {
        match self.places {
            [] => self.rows.len(),
            places => self.outer.len().max(1) * places.len() * self.rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The row of reference `index` as it would be written out.
    pub fn reference(&self, index: usize) -> ReferenceRow {
        match self.places {
            [] => self.rows[index],
            places => {
                let (place, row) = (index / self.rows.len(), index % self.rows.len());
                let reference = places[place % places.len()].put(&self.rows[row]);
                match self.outer {
                    [] => reference,
                    outer => outer[place / places.len()].put(&reference),
                }
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = ReferenceRow> {
        (0..self.len()).map(|index| self.reference(index))
    }
}

impl ReferenceRow {
    /// `row` of the block which `self` is the place of, see [`ReferenceTable`].
    pub fn put(&self, row: &ReferenceRow) -> ReferenceRow {
        ReferenceRow {
            transform: self.transform.then(&row.transform),
            group: row.group,
            // More elements than a number counts are never made into any.
            first: self.first.wrapping_add(row.first),
        }
    }
}

impl DataType for ReferenceRow {
    const NAME: &'static str = "copy_row";
    const WGSL: &'static str = "ReferenceRow";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("transform", Similarity::INFO),
        Field::new("group", FieldType::U32),
        Field::new("first", FieldType::U32),
    ]);
}

/// The value an input has while nothing is connected to it: elements of
/// its type, as the words they are stored as.
///
/// Whether an input is optional is said by its default too, so there is
/// nothing else to keep: [`PortDefault::EMPTY`] makes it optional, and a
/// kernel reads no elements as nothing given, [`PortDefault::NONE`] makes
/// it required. Any other default is always there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortDefault {
    /// The name of the type of the elements, or none for no elements.
    /// [`REQUIRED`] is no type, see [`PortDefault::NONE`].
    ty: Option<&'static str>,
    words: &'static [u32],
}

/// The name no type has, which marks [`PortDefault::NONE`].
const REQUIRED: &str = "";

impl PortDefault {
    /// No elements at all: the input is optional.
    pub const EMPTY: Self = Self {
        ty: None,
        words: &[],
    };

    /// No default at all: the input is required, and lowering fails while nothing is
    /// linked to it. It has no elements, like [`Self::EMPTY`].
    pub const NONE: Self = Self {
        ty: Some(REQUIRED),
        words: &[],
    };

    /// Whether the input is required, see [`Self::NONE`].
    pub const fn is_none(&self) -> bool {
        match self.ty {
            Some(name) => same(name, REQUIRED),
            None => false,
        }
    }

    /// The elements `values`.
    pub const fn of<T: DataType>(values: &'static [T]) -> Self {
        let info = T::INFO;
        assert!(
            align_of::<T>() == 4,
            "a default must be made of aligned words"
        );
        // SAFETY: `T` is `Pod`, made of whole words and aligned like them,
        // which `T::INFO` and the line above make sure of.
        let words = unsafe {
            std::slice::from_raw_parts(
                values.as_ptr().cast::<u32>(),
                values.len() * info.words as usize,
            )
        };
        Self {
            ty: Some(info.name),
            words,
        }
    }

    pub const fn words(&self) -> &'static [u32] {
        self.words
    }

    /// The name of the type of the elements, if there are any.
    pub fn type_name(&self) -> Option<&'static str> {
        self.ty.filter(|_| !self.is_none())
    }

    pub const fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Whether the elements are of type `ty`. No elements are of every type.
    pub const fn fits(&self, ty: &TypeInfo) -> bool {
        match self.ty {
            None => true,
            Some(name) => self.is_none() || same(name, ty.name),
        }
    }
}

/// Whether two names are the same, in a constant.
const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }
        index += 1;
    }
    true
}
