//! Materials: how a surface looks where it is drawn, worked out for every
//! pixel by a shader made of the material nodes of a graph.
//!
//! Material nodes live in the same graph as every other node. What they
//! work with are values per pixel, of the types [`Shaded`]: a Noise of a
//! list of points is a list of numbers, a Noise of the position of a pixel
//! is a number for every pixel. Such a value is never stored. Lowering
//! turns everything which leads to a Material Output into an expression of
//! [`Expr`]s, and [`generate`] writes the WGSL of the material from it.
//!
//! Every number which is typed in or linked from an ordinary node is a
//! constant of the material, read out of a buffer by the shader. Changing
//! one changes no shader, only what is in the buffer. The
//! [structure](Generated::structure) of a material says which shader it
//! needs: two materials with the same nodes and settings share it.

mod bake;
#[cfg(test)]
mod tests;

pub use bake::{
    BAKE_ENTRIES, BAKE_MAX_SIZE, BAKE_MIN_SIZE, BAKE_SIZE, BAKED_ORDER, BakeDomain, BakeImage,
    BakePlan, CostOf, Fineness, FinenessOf, Known, bake_plan, baked_material, baked_textures,
    cheap, default_baked_material,
};

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, LazyLock},
};

use crate::types::{FieldType, Layout, Scalar, TypeInfo};

/// Counts up whenever what the WGSL of materials means changes: the
/// interface, or a function every material uses. It is part of every
/// [structure](Generated::structure), so a shader of an older version is
/// never used for a newer material.
pub const LIBRARY_VERSION: u32 = 5;

/// The type of a value which is worked out for every pixel a surface is
/// drawn at. Lowering never stores one: it becomes part of the shader of
/// the material it ends up in.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shaded {
    F32,
    Vec3,
}

/// A type of values per pixel or of materials: only for the ports of
/// nodes, as nothing of it is ever stored. A word stands for it where a
/// size is asked for.
const fn lowered(name: &'static str, wgsl: &'static str, field: FieldType) -> TypeInfo {
    TypeInfo {
        name,
        wgsl,
        words: 1,
        scalar: Scalar::F32,
        layout: Layout::Value(field),
        composite: false,
        prototype: None,
    }
}

impl Shaded {
    pub const ALL: [Shaded; 2] = [Shaded::F32, Shaded::Vec3];

    /// The type of a number per pixel.
    pub const F32_INFO: TypeInfo = lowered("shaded<f32>", "f32", FieldType::F32);
    /// The type of a vector per pixel.
    pub const VEC3_INFO: TypeInfo = lowered("shaded<vec3>", "vec3<f32>", FieldType::Vec3);

    pub const fn info(self) -> TypeInfo {
        match self {
            Self::F32 => Self::F32_INFO,
            Self::Vec3 => Self::VEC3_INFO,
        }
    }

    /// The type of one value of it, which a single value of is the same
    /// for every pixel.
    pub fn uniform(self) -> TypeInfo {
        use crate::types::DataType;
        match self {
            Self::F32 => f32::INFO,
            Self::Vec3 => glam::Vec3::INFO,
        }
    }

    /// Which of these `ty` is, if any.
    pub fn of(ty: &TypeInfo) -> Option<Shaded> {
        Self::ALL.into_iter().find(|shaded| shaded.info() == *ty)
    }

    /// The type per pixel a single value of `ty` turns into, if any.
    pub fn lifted(ty: &TypeInfo) -> Option<Shaded> {
        Self::ALL.into_iter().find(|shaded| shaded.uniform() == *ty)
    }

    pub const fn wgsl(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::Vec3 => "vec3<f32>",
        }
    }
}

/// The type of a material, what Material Output makes and Set Material
/// takes. Like [`Shaded`] values it is never stored: lowering binds it to
/// the shapes it is set on.
pub const MATERIAL: TypeInfo = lowered("material", "u32", FieldType::U32);

/// The type of an image a material reads, what Image Texture takes. Like
/// a material it is never stored: a graph names the file, and lowering
/// makes it one of the [`TextureDecl`]s of the material it is read in.
pub const IMAGE: TypeInfo = lowered("image", "u32", FieldType::U32);

/// How many images one material reads at most: what a device without
/// binding arrays of textures binds for every draw.
pub const MAX_MATERIAL_TEXTURES: usize = 8;

/// How the colours of an image are to be read.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorSpace {
    /// Colours as people see them, like a photo or a painted texture:
    /// read as the light they stand for.
    #[default]
    Srgb,
    /// Numbers, like a normal map, roughness or a mask: read as they are.
    Linear,
}

impl ColorSpace {
    pub const CHOICES: &[&str] = &["srgb", "linear"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Srgb,
            _ => Self::Linear,
        }
    }
}

/// What an image is outside of `0..1`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextureWrap {
    /// It repeats, like tiles.
    #[default]
    Repeat,
    /// Its edge goes on.
    Clamp,
}

impl TextureWrap {
    pub const CHOICES: &[&str] = &["repeat", "clamp"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Repeat,
            _ => Self::Clamp,
        }
    }
}

/// How an image is read between its pixels.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextureFilter {
    /// Blended between them, and from smaller copies of it far away.
    #[default]
    Linear,
    /// The nearest one, sharp like pixel art.
    Nearest,
}

impl TextureFilter {
    pub const CHOICES: &[&str] = &["linear", "nearest"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Linear,
            _ => Self::Nearest,
        }
    }
}

/// How many ways an image can be read, see [`sampler`].
pub const SAMPLERS: u32 = 4;

/// The number `material_sample` gets for reading an image with `wrap`
/// and `filter`, below [`SAMPLERS`].
pub const fn sampler(wrap: TextureWrap, filter: TextureFilter) -> u32 {
    wrap as u32 * 2 + filter as u32
}

/// The wrap and filter of sampler `index`, see [`sampler`].
pub const fn sampler_of(index: u32) -> (TextureWrap, TextureFilter) {
    let wrap = match index / 2 {
        0 => TextureWrap::Repeat,
        _ => TextureWrap::Clamp,
    };
    let filter = match index % 2 {
        0 => TextureFilter::Linear,
        _ => TextureFilter::Nearest,
    };
    (wrap, filter)
}

/// An image a material reads: a file, by its path relative to the
/// project, and how its colours are read. The host loads it and tells the
/// shader where it is. Which image it is is no part of the shader, so
/// another image needs no other one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextureDecl {
    pub path: Arc<str>,
    pub color: ColorSpace,
}

/// What a material knows about the pixel it is worked out for, the fields
/// of `MaterialInput` in [`MATERIAL_INTERFACE`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShadedInput {
    /// Where the pixel is in the world.
    WorldPosition,
    /// Where it is on the shape as it was when its material was set,
    /// before it was placed anywhere: the same however the shape is moved,
    /// turned or copied afterwards.
    RestPosition,
    /// Which way the surface faces there, in the world.
    Normal,
    /// Which way it faces on the shape as it was when its material was
    /// set, like [`ShadedInput::RestPosition`].
    RestNormal,
    /// Where on its patch: `u` and `v` from `0` to `1`, and `0`.
    SurfaceUv,
    /// Where on the surface, in meters along it: across and along, and
    /// `0`. Surfaces which can not say yet give their [`ShadedInput::SurfaceUv`].
    UvMeters,
    /// Which part of the shape it is on, like the side of a box, as a
    /// number.
    Part,
    /// A number per copy: the same for all of it, and from frame to frame.
    Instance,
    /// Where the origin of the copy is in the world.
    InstancePosition,
}

impl ShadedInput {
    /// The field of `MaterialInput` it is read from.
    pub const fn field(self) -> &'static str {
        match self {
            Self::WorldPosition => "world_position",
            Self::RestPosition => "rest_position",
            Self::Normal => "normal",
            Self::RestNormal => "rest_normal",
            Self::SurfaceUv => "surface_uv",
            Self::UvMeters => "uv_meters",
            Self::Part => "part",
            Self::Instance => "instance",
            Self::InstancePosition => "instance_position",
        }
    }
}

/// What the host puts around every material: what it gets, what it gives
/// back, and where its constants and images are. The host defines
/// `fn material_constant(index: u32) -> vec4<f32>` and
/// `fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32>`,
/// which reads image `image` of the material's
/// [textures](Generated::textures) the way [`sampler`] `sampler_index` says. It takes the
/// derivatives of `uv` itself, so it is only called where every pixel of
/// a quad calls it.
pub const MATERIAL_INTERFACE: &str = "
struct MaterialInput {
    world_position: vec3<f32>,
    rest_position: vec3<f32>,
    normal: vec3<f32>,
    rest_normal: vec3<f32>,
    surface_uv: vec3<f32>,
    uv_meters: vec3<f32>,
    part: f32,
    instance: u32,
    instance_position: vec3<f32>,
}

struct MaterialSurface {
    base_color: vec3<f32>,
    alpha: f32,
    alpha_cutoff: f32,
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    emissive: vec3<f32>,
    occlusion: f32,
}
";

/// The fields of `MaterialSurface`, which are the inputs of Material
/// Output in this order, and their types.
pub const SURFACE_FIELDS: [(&str, Shaded); 8] = [
    ("base_color", Shaded::Vec3),
    ("alpha", Shaded::F32),
    ("alpha_cutoff", Shaded::F32),
    ("metallic", Shaded::F32),
    ("perceptual_roughness", Shaded::F32),
    ("reflectance", Shaded::F32),
    ("emissive", Shaded::Vec3),
    ("occlusion", Shaded::F32),
];

/// What a material node is to lowering, by the id of its variant which
/// takes and gives values per pixel. See
/// [`NodeRegistry::register_shader`](crate::node::NodeRegistry::register_shader).
#[derive(Debug, Clone, Copy)]
pub enum ShaderOp {
    /// Gives what the pixel knows about itself.
    Input(ShadedInput),
    /// Calls the WGSL function `name`: with the fields `inputs` first, and
    /// then with every input of the node in their order. A value per pixel
    /// is passed as it is, a choice as the number it is (`2u`), which
    /// makes it part of the shader, and any other single value as a
    /// constant. `library` defines `name` and everything it uses; equal
    /// strings are written once. A node of several outputs gets the
    /// fields of what `name` returns, by the names of the outputs.
    /// `fineness` says how fine what it gives is and `cost` what it takes
    /// for each pixel, for baking.
    Function {
        name: &'static str,
        library: &'static [&'static str],
        inputs: &'static [ShadedInput],
        fineness: FinenessOf,
        cost: CostOf,
    },
    /// Material Output: its inputs are the [`SURFACE_FIELDS`], and then
    /// the choices of [`MaterialSettings`], see [`OutputInput`].
    Output,
    /// Set Material: its inputs are a shape and a material, its output is
    /// the shape, which is drawn with that material from then on.
    Bind,
    /// Standard Material: a material whose shader is always the same, see
    /// [`STANDARD_WGSL`]. Every input but the last three is a constant,
    /// choices too, so that all standard materials of the same
    /// [`MaterialSettings`] share one shader; the last three are those
    /// settings, as in [`OutputInput`].
    Standard,
    /// Image Texture: its inputs are an [`IMAGE`], where on it to read as
    /// a value per pixel, and the choices of [`TextureInput`]; its outputs
    /// are the colour and the alpha there.
    Texture,
    /// Triplanar Texture: an [`IMAGE`] read three times, along the axes of
    /// a space, and blended by the normal there, see [`TRIPLANAR_WGSL`].
    /// Its inputs are in the order of [`TriplanarInput`]; its outputs are
    /// the colour and the alpha.
    Triplanar,
}

/// The inputs of Triplanar Texture, by their place.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriplanarInput {
    Image,
    Size,
    Sharpness,
    Space,
    Filter,
    Color,
}

/// What Triplanar Texture calls: where on the image a point is seen from
/// each axis, and how much each of the three counts for a normal.
pub const TRIPLANAR_WGSL: &str = "
fn triplanar_space(world: vec3<f32>, rest: vec3<f32>, space: u32) -> vec3<f32> {
    return select(world, rest, space == 1u);
}

// Seen along x, y and z: the other two axes, in repeats of the image, with
// v growing downwards like the rows of an image.
fn triplanar_uv_x(position: vec3<f32>, size: f32) -> vec3<f32> {
    return vec3<f32>(position.z, -position.y, 0.0) / size;
}

fn triplanar_uv_y(position: vec3<f32>, size: f32) -> vec3<f32> {
    return vec3<f32>(position.x, -position.z, 0.0) / size;
}

fn triplanar_uv_z(position: vec3<f32>, size: f32) -> vec3<f32> {
    return vec3<f32>(position.x, -position.y, 0.0) / size;
}

// How much each side counts, summing to 1.
fn triplanar_weights(normal: vec3<f32>, sharpness: f32) -> vec3<f32> {
    let w = pow(abs(normal), vec3<f32>(max(sharpness, 1.0)));
    return w / max(w.x + w.y + w.z, 1e-6);
}

fn triplanar_blend(x: vec4<f32>, y: vec4<f32>, z: vec4<f32>, weights: vec3<f32>) -> vec4<f32> {
    return x * weights.x + y * weights.y + z * weights.z;
}
";

/// The inputs of Image Texture, by their place.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureInput {
    Image,
    Uv,
    Wrap,
    Filter,
    Color,
}

/// Where the second layer of a standard material covers the first, see
/// [`STANDARD_WGSL`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LayerMask {
    /// Nowhere.
    #[default]
    None,
    /// Where the surface faces up, by the `y` of its normal.
    Facing,
    /// Where it is high, by the height of its world position.
    Height,
    /// On the part whose number is the threshold.
    Part,
}

impl LayerMask {
    const WGSL: &str = crate::wgsl_words!(LayerMask {
        None,
        Facing,
        Height,
        Part,
    });

    pub const CHOICES: &[&str] = &["none", "facing", "height", "part"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            1 => Self::Facing,
            2 => Self::Height,
            3 => Self::Part,
            _ => Self::None,
        }
    }
}

/// The function of every standard material, which Standard Material calls
/// with what the pixel knows and its constants. Whatever is not used
/// costs a branch every pixel of a draw takes the same way.
///
/// - `tint`: how far the hue (in turns), saturation and value of each
///   copy stray from the base colour, at most.
/// - The second layer has a colour, metallic and roughness of its own and
///   covers the first by `mask`, see [`LayerMask`]: fully above
///   `threshold + softness`, not at all below `threshold - softness`.
pub const STANDARD_WGSL: &str = crate::wgsl!(
    LayerMask::WGSL,
    "
fn standard_hash(instance: u32, salt: u32) -> f32 {
    var h = (instance ^ (salt * 2654435769u)) * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return f32(h >> 8u) / 16777216.0;
}

fn standard_hsv(rgb: vec3<f32>) -> vec3<f32> {
    let high = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    let range = high - low;
    var hue = 0.0;
    if (range > 0.0) {
        if (high == rgb.r) {
            hue = (rgb.g - rgb.b) / range;
        } else if (high == rgb.g) {
            hue = 2.0 + (rgb.b - rgb.r) / range;
        } else {
            hue = 4.0 + (rgb.r - rgb.g) / range;
        }
    }
    return vec3<f32>(fract(hue / 6.0), select(0.0, range / high, high > 0.0), high);
}

fn standard_rgb(hsv: vec3<f32>) -> vec3<f32> {
    let k = fract(vec3<f32>(hsv.x) + vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0));
    let p = abs(k * 6.0 - vec3<f32>(3.0)) - vec3<f32>(1.0);
    return hsv.z * mix(vec3<f32>(1.0), clamp(p, vec3<f32>(0.0), vec3<f32>(1.0)), hsv.y);
}

fn standard_material(
    world: vec3<f32>,
    normal: vec3<f32>,
    part: f32,
    instance: u32,
    base_color: vec3<f32>,
    alpha: f32,
    alpha_cutoff: f32,
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    emissive: vec3<f32>,
    occlusion: f32,
    tint: vec3<f32>,
    layer_color: vec3<f32>,
    layer_metallic: f32,
    layer_roughness: f32,
    mask: u32,
    threshold: f32,
    softness: f32,
) -> MaterialSurface {
    var surface: MaterialSurface;
    surface.base_color = base_color;
    surface.alpha = alpha;
    surface.alpha_cutoff = alpha_cutoff;
    surface.metallic = metallic;
    surface.perceptual_roughness = perceptual_roughness;
    surface.reflectance = reflectance;
    surface.emissive = emissive;
    surface.occlusion = occlusion;
    if (mask != LayerMask_None) {
        var at = 0.0;
        switch mask {
            case LayerMask_Facing: { at = normalize(normal).y; }
            case LayerMask_Height: { at = world.y; }
            default: { at = 1.0 - abs(part - threshold); }
        }
        let edge = max(softness, 1e-4);
        let center = select(threshold, 0.5, mask == LayerMask_Part);
        let cover = smoothstep(center - edge, center + edge, at);
        surface.base_color = mix(surface.base_color, layer_color, cover);
        surface.metallic = mix(surface.metallic, layer_metallic, cover);
        surface.perceptual_roughness = mix(surface.perceptual_roughness, layer_roughness, cover);
    }
    if (any(tint != vec3<f32>(0.0))) {
        let jitter = vec3<f32>(
            standard_hash(instance, 1u),
            standard_hash(instance, 2u),
            standard_hash(instance, 3u),
        ) * 2.0 - vec3<f32>(1.0);
        var hsv = standard_hsv(surface.base_color);
        hsv.x = fract(hsv.x + jitter.x * tint.x);
        hsv.y = clamp(hsv.y * (1.0 + jitter.y * tint.y), 0.0, 1.0);
        hsv.z = max(hsv.z * (1.0 + jitter.z * tint.z), 0.0);
        surface.base_color = standard_rgb(hsv);
    }
    return surface;
}
"
);

/// The constants [`STANDARD_WGSL`] reads after [`STANDARD_INPUTS`], the
/// inputs of Standard Material but its settings, in their order.
pub const STANDARD_CONSTANTS: [ConstantKind; 15] = {
    use ConstantKind::{F32, U32, Vec3};
    [
        Vec3, F32, F32, F32, F32, F32, Vec3, F32, Vec3, Vec3, F32, F32, U32, F32, F32,
    ]
};

/// The shader of every standard material of `settings`, the same as
/// Standard Material lowers to: what is compiled up front. Its constants
/// are the [`STANDARD_CONSTANTS`] in their order.
pub fn standard_material(settings: &MaterialSettings) -> Generated {
    let mut exprs: Vec<Expr> = STANDARD_INPUTS
        .iter()
        .map(|input| Expr::Input(*input))
        .collect();
    exprs.extend(STANDARD_CONSTANTS.iter().map(|kind| Expr::Constant(*kind)));
    let call = exprs.len() as ExprId;
    exprs.push(Expr::Call {
        name: "standard_material",
        library: &[STANDARD_WGSL],
        args: (0..call).collect(),
        fineness: Fineness::unknown,
        cost: cheap,
    });
    let fields: Vec<ExprId> = SURFACE_FIELDS
        .iter()
        .map(|(field, _)| {
            exprs.push(Expr::Field { of: call, field });
            exprs.len() as ExprId - 1
        })
        .collect();
    generate(&exprs, &fields, settings)
}

/// What [`STANDARD_WGSL`] reads of the pixel, before its constants.
pub const STANDARD_INPUTS: [ShadedInput; 4] = [
    ShadedInput::WorldPosition,
    ShadedInput::Normal,
    ShadedInput::Part,
    ShadedInput::Instance,
];

/// The inputs of Material Output behind the [`SURFACE_FIELDS`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputInput {
    AlphaMode = SURFACE_FIELDS.len() as u32,
    Faces,
    Lighting,
    Baking,
}

/// Whether a material is drawn from images it is baked into, see
/// [`bake_plan`]. It never changes its shader.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Baking {
    /// Where it is so expensive that reading images is much faster, and
    /// there is room in the budget of automatic bakes: what saves the most
    /// per byte first.
    #[default]
    Auto,
    /// Never: worked out for every pixel, exact at any distance.
    Live,
    /// Wherever it can be, outside the budget, like an image read from a
    /// file.
    Bake,
}

impl Baking {
    pub const CHOICES: &[&str] = &["auto", "live", "bake"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Auto,
            1 => Self::Live,
            _ => Self::Bake,
        }
    }
}

/// How what is behind a surface shows through it.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AlphaMode {
    /// Not at all: alpha is ignored.
    #[default]
    Opaque,
    /// Fully where alpha is below the cutoff, else not at all.
    Mask,
}

impl AlphaMode {
    pub const CHOICES: &[&str] = &["opaque", "mask"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Opaque,
            _ => Self::Mask,
        }
    }
}

/// Which sides of a surface are drawn.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Faces {
    /// Only the side its normal points out of. The other is never seen
    /// on a closed shape, so it is not drawn.
    #[default]
    Front,
    /// Both, like a leaf or a sheet.
    Both,
}

impl Faces {
    pub const CHOICES: &[&str] = &["front", "both"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Front,
            _ => Self::Both,
        }
    }
}

/// Whether light changes how a surface looks.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lighting {
    #[default]
    Lit,
    /// It is its base color everywhere, like a sky or a sign which glows.
    Unlit,
}

impl Lighting {
    pub const CHOICES: &[&str] = &["lit", "unlit"];

    pub fn of_choice(choice: u32) -> Self {
        match choice {
            0 => Self::Lit,
            _ => Self::Unlit,
        }
    }
}

/// What a material changes about how it is drawn, apart from its shader:
/// part of its [structure](Generated::structure).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MaterialSettings {
    pub alpha_mode: AlphaMode,
    pub faces: Faces,
    pub lighting: Lighting,
}

/// What a constant of a material is, by the type of the value it comes
/// from. The host writes each as a `vec4<f32>`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstantKind {
    /// In `x`.
    F32,
    /// In `x`, `y` and `z`.
    Vec3,
    /// The bits of `x`.
    U32,
}

impl ConstantKind {
    pub fn of(ty: &TypeInfo) -> Option<Self> {
        use crate::types::DataType;
        [
            (f32::INFO, Self::F32),
            (glam::Vec3::INFO, Self::Vec3),
            (u32::INFO, Self::U32),
        ]
        .into_iter()
        .find(|(info, _)| info == ty)
        .map(|(_, kind)| kind)
    }

    fn read(self, index: usize) -> String {
        match self {
            Self::F32 => format!("material_constant({index}u).x"),
            Self::Vec3 => format!("material_constant({index}u).xyz"),
            Self::U32 => format!("bitcast<u32>(material_constant({index}u).x)"),
        }
    }
}

/// An index into the expressions of [`generate`].
pub type ExprId = u32;

/// One step of working out a material, which reads earlier ones.
#[derive(Debug, Clone)]
pub enum Expr {
    /// A field of `MaterialInput`.
    Input(ShadedInput),
    /// A value the same for every pixel, read from the constants of the
    /// material. Each constant expression is one constant, even if two
    /// have the same value, so that changing one never changes a shader.
    Constant(ConstantKind),
    /// A number which is part of the shader, like a choice.
    Literal(u32),
    /// A call of a function of a library; `fineness` says how fine what
    /// it gives is, see [`Fineness`], and `cost` what it takes, see
    /// [`CostOf`].
    Call {
        name: &'static str,
        library: &'static [&'static str],
        args: Box<[ExprId]>,
        fineness: FinenessOf,
        cost: CostOf,
    },
    /// A field of what an earlier expression is, like `x` of a vector.
    Field { of: ExprId, field: &'static str },
    /// The colour and alpha of an image at `uv`, a `vec3` of which `x`
    /// and `y` are read, the way sampler `sampler` says, see [`sampler`].
    Texture {
        texture: TextureDecl,
        sampler: u32,
        uv: ExprId,
    },
}

/// A material which reads no constants: the defaults of Material Output,
/// what a surface without a material of its own is lit with.
#[derive(Debug, Clone)]
pub struct DefaultMaterial {
    pub wgsl: Arc<str>,
    pub structure: u64,
    pub settings: MaterialSettings,
}

/// See [`DefaultMaterial`].
pub fn default_material() -> &'static DefaultMaterial {
    static DEFAULT: LazyLock<DefaultMaterial> = LazyLock::new(|| {
        let wgsl: Arc<str> = Arc::from(
            "fn material(input: MaterialInput) -> MaterialSurface {
    var surface: MaterialSurface;
    surface.base_color = vec3<f32>(0.8, 0.8, 0.8);
    surface.alpha = 1.0;
    surface.alpha_cutoff = 0.5;
    surface.metallic = 0.0;
    surface.perceptual_roughness = 0.5;
    surface.reflectance = 0.5;
    surface.emissive = vec3<f32>(0.0);
    surface.occlusion = 1.0;
    return surface;
}
",
        );
        let settings = MaterialSettings::default();
        DefaultMaterial {
            structure: structure(&wgsl, &settings),
            wgsl,
            settings,
        }
    });
    &DEFAULT
}

/// The WGSL of a material and what goes with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Generated {
    /// The libraries it uses and
    /// `fn material(input: MaterialInput) -> MaterialSurface`, without
    /// [`MATERIAL_INTERFACE`].
    pub wgsl: Arc<str>,
    /// The constant expressions it reads, by the index it reads them at.
    pub constants: Vec<ExprId>,
    /// The images it reads, by the number `material_sample` gets for
    /// them, each once.
    pub textures: Vec<TextureDecl>,
    /// Which shader and pipeline it needs: a hash of everything which
    /// changes them, and of nothing else. See [`structure`].
    pub structure: u64,
}

/// The hash two materials have the same of exactly when they can share a
/// shader and a pipeline.
pub fn structure(wgsl: &str, settings: &MaterialSettings) -> u64 {
    let mut hasher = DefaultHasher::new();
    (LIBRARY_VERSION, wgsl, settings).hash(&mut hasher);
    hasher.finish()
}

/// Whether `wgsl` of a [`Generated`] material reads where on the surface a pixel is, as
/// for an image which is laid along it. Everything else it can read is the same at every
/// pixel of a flat patch, or follows from where the pixel is.
pub fn reads_coordinates(wgsl: &str) -> bool {
    [ShadedInput::SurfaceUv, ShadedInput::UvMeters]
        .iter()
        .any(|input| wgsl.contains(&format!("input.{}", input.field())))
}

/// Writes the shader of a material whose [`SURFACE_FIELDS`] are `fields`,
/// expressions of `exprs`. Only what they read is written, in the order
/// they first read it, so the same nodes always give the same WGSL.
///
/// Panics if `fields` are not one for every field, or an expression reads
/// one which is not before it.
pub fn generate(exprs: &[Expr], fields: &[ExprId], settings: &MaterialSettings) -> Generated {
    assert_eq!(fields.len(), SURFACE_FIELDS.len());
    struct Writer<'a> {
        exprs: &'a [Expr],
        /// The local each written expression is, by expression.
        names: Vec<Option<String>>,
        body: String,
        libraries: Vec<&'static str>,
        constants: Vec<ExprId>,
        textures: Vec<TextureDecl>,
        locals: usize,
    }

    impl Writer<'_> {
        fn write(&mut self, id: ExprId) -> String {
            if let Some(name) = &self.names[id as usize] {
                return name.clone();
            }
            let value = match &self.exprs[id as usize] {
                Expr::Input(input) => format!("input.{}", input.field()),
                Expr::Constant(kind) => {
                    self.constants.push(id);
                    kind.read(self.constants.len() - 1)
                }
                Expr::Literal(value) => format!("{value}u"),
                Expr::Call {
                    name,
                    library,
                    args,
                    ..
                } => {
                    let args: Vec<String> = args.iter().map(|arg| self.write(*arg)).collect();
                    for code in library.iter() {
                        if !self.libraries.contains(code) {
                            self.libraries.push(code);
                        }
                    }
                    format!("{name}({})", args.join(", "))
                }
                Expr::Field { of, field } => format!("{}.{field}", self.write(*of)),
                Expr::Texture {
                    texture,
                    sampler,
                    uv,
                } => {
                    let uv = self.write(*uv);
                    let index = match self.textures.iter().position(|t| t == texture) {
                        Some(index) => index,
                        None => {
                            self.textures.push(texture.clone());
                            self.textures.len() - 1
                        }
                    };
                    format!("material_sample({index}u, {sampler}u, {uv}.xy)")
                }
            };
            let name = format!("v{}", self.locals);
            self.locals += 1;
            self.body.push_str(&format!("    let {name} = {value};\n"));
            self.names[id as usize] = Some(name.clone());
            name
        }
    }

    let mut writer = Writer {
        exprs,
        names: vec![None; exprs.len()],
        body: String::new(),
        libraries: Vec::new(),
        constants: Vec::new(),
        textures: Vec::new(),
        locals: 0,
    };
    let values: Vec<String> = fields.iter().map(|field| writer.write(*field)).collect();
    let mut wgsl = String::new();
    for library in &writer.libraries {
        wgsl.push_str(library.trim());
        wgsl.push_str("\n\n");
    }
    wgsl.push_str("fn material(input: MaterialInput) -> MaterialSurface {\n");
    wgsl.push_str(&writer.body);
    wgsl.push_str("    var surface: MaterialSurface;\n");
    for ((field, _), value) in SURFACE_FIELDS.iter().zip(values) {
        wgsl.push_str(&format!("    surface.{field} = {value};\n"));
    }
    wgsl.push_str("    return surface;\n}\n");
    let structure = structure(&wgsl, settings);
    Generated {
        wgsl: wgsl.into(),
        constants: writer.constants,
        textures: writer.textures,
        structure,
    }
}

/// Checks the WGSL of a material the way a device would, with a stand-in
/// for what the host puts around it, and says what is wrong with it.
pub fn validate(wgsl: &str) -> Result<(), String> {
    let source = format!(
        "{MATERIAL_INTERFACE}
@group(0) @binding(0) var<storage, read> constants: array<vec4<f32>>;

fn material_constant(index: u32) -> vec4<f32> {{
    return constants[index];
}}

@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var picture_sampler: sampler;

fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{
    return textureSampleGrad(picture, picture_sampler, uv, dpdx(uv), dpdy(uv));
}}

{wgsl}

@fragment
fn fs_validate(@location(0) position: vec3<f32>) -> @location(0) vec4<f32> {{
    var input: MaterialInput;
    input.world_position = position;
    let surface = material(input);
    return vec4<f32>(surface.base_color, surface.alpha);
}}
"
    );
    let module =
        naga::front::wgsl::parse_str(&source).map_err(|error| error.emit_to_string(&source))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map(|_| ())
    .map_err(|error| error.emit_to_string(&source))
}

/// A material of a [`Program`](crate::program::Program), which outputs of
/// it are drawn with. Its constants are hidden outputs of the program, so
/// they are computed like any value, and a graph which calls the program
/// gets them back like any output.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialDecl {
    /// See [`Generated::wgsl`].
    pub wgsl: Arc<str>,
    /// See [`Generated::structure`].
    pub structure: u64,
    pub settings: MaterialSettings,
    /// The outputs of the program which are its constants, by the index
    /// the shader reads them at. Each is a single `f32`, `vec3` or `u32`,
    /// see [`ConstantKind`].
    pub constants: Box<[u32]>,
    /// See [`Generated::textures`].
    pub textures: Box<[TextureDecl]>,
    /// Whether it can be baked, and into how large images, see
    /// [`bake_plan`].
    pub bake: Option<BakePlan>,
}
