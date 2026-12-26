//! Material nodes: what a pixel knows about itself, Material Output, which
//! makes a material of values per pixel, and Set Material, which says what
//! a shape is drawn with.
//!
//! Every value node which has a variant per pixel, like Math, Mix or
//! Noise, works in a material too. See [`oneiroi_core::material`].

use glam::Vec3;
use oneiroi_core::{
    material::{
        AlphaMode, Baking, ColorSpace, Faces, Fineness, IMAGE, LayerMask, Lighting, MATERIAL,
        Shaded, ShadedInput, ShaderOp, TextureFilter, TextureWrap, cheap,
    },
    node::{GenericPort, NodeDef, NodeRegistry, PortDecl},
};

use crate::{
    generic::variant,
    value::{NUMBER, VECTOR, per_pixel},
};

describe_trait! {
    /// A shape which can be drawn as it is, and so drawn with a material.
    pub const DRAWABLE = "drawable" { kinds: [Curve, Surface] }
}

/// What the pixel knows of itself as an output, by the type it gives.
macro_rules! input_node {
    (
        $(#[doc = $doc:literal])*
        $name:ident = $id:literal, $label:literal, $port:literal: $ty:expr
    ) => {
        node! {
            $(#[doc = $doc])*
            pub static $name = $id {
                label: $label,
                category: "Material",
                version: 1,
                inputs {}
                outputs {
                    /// What the pixel knows, for every pixel.
                    port PortDecl::of($port, $ty);
                }
                cpu: per_pixel,
                gpu: &[],
            }
        }
    };
}

input_node! {
    /// Where on its patch every pixel is: `u` and `v` between `0` and `1` as `x`
    /// and `y`, and a `z` of `0`. Each patch of a surface has the whole square.
    SURFACE_UV = "material.surface_uv", "Surface UV", "uv": Shaded::VEC3_INFO
}

input_node! {
    /// Where on its shape every pixel is, in meters along it as `x` and `y`,
    /// and a `z` of `0`: an image laid on with it is the same size on a small
    /// sphere and a large one, and on every face of a cone. Plane, disk,
    /// cylinder and cone are rolled out exactly; a sphere is exact along its
    /// equator and from pole to pole, a torus around its tube and along the
    /// ring through it. Tubes and sweeps run along their curve as far as it
    /// is long and around their profile; NURBS surfaces give their surface
    /// UV.
    UV_METERS = "material.uv_meters", "UV in Meters", "uv": Shaded::VEC3_INFO
}

input_node! {
    /// Which part of its shape every pixel is on, as a number, like the sides,
    /// the top and the bottom of a cylinder.
    PART = "material.part", "Part", "part": Shaded::F32_INFO
}

input_node! {
    /// Where the origin of the reference is, for every pixel of it, in the
    /// world: references close together get close values.
    REFERENCE_POSITION = "material.instance_position", "Reference Position", "position": Shaded::VEC3_INFO
}

/// The names of the spaces [`POSITION`] gives positions in.
const SPACES: &[&str] = &["world", "rest"];

node! {
    /// Where every pixel is: in the world (`world`), or on the shape as it was
    /// when its material was set (`rest`). A pattern of the rest position sticks
    /// to the shape however it is moved, turned or copied afterwards; one of the
    /// world position stays where it is while the shape moves through it.
    pub static POSITION = "material.position" {
        label: "Position",
        category: "Material",
        version: 1,
        inputs {
            /// Which position.
            port PortDecl::new::<u32>("space").choices(SPACES);
        }
        outputs {
            /// The position of every pixel.
            port PortDecl::of("position", Shaded::VEC3_INFO);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

node! {
    /// Which way the surface faces at every pixel: in the world (`world`), or on
    /// the shape as it was when its material was set (`rest`), which turns
    /// along with the shape.
    pub static NORMAL = "material.normal" {
        label: "Normal",
        category: "Material",
        version: 2,
        inputs {
            /// Which normal.
            port PortDecl::new::<u32>("space").choices(SPACES);
        }
        outputs {
            /// The normal at every pixel, of length `1`.
            port PortDecl::of("normal", Shaded::VEC3_INFO);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

const POSITION_WGSL: &str = "
fn material_position(world: vec3<f32>, rest: vec3<f32>, space: u32) -> vec3<f32> {
    return select(world, rest, space == 1u);
}
";

node! {
    /// A random number between `0` and `1` for every reference, the same for all
    /// of its pixels: references to one shape each get another color, say.
    pub static RANDOM = "material.random" {
        label: "Random per Reference",
        category: "Material",
        version: 1,
        inputs {
            /// Other seeds give other numbers to the same references.
            port PortDecl::new::<u32>("seed").with_default(&[0u32]).one() => Seed;
        }
        outputs {
            /// The number of the reference, for every pixel of it.
            port PortDecl::of("value", Shaded::F32_INFO);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

const RANDOM_WGSL: &str = "
fn material_random(reference: u32, seed: u32) -> f32 {
    var h = (reference ^ (seed * 2654435769u)) * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return f32(h >> 8u) / 16777216.0;
}
";

node! {
    /// The color and alpha of an image file at every pixel, read where `uv`
    /// says: `x` and `y` from `0` to `1` cover the image once. Without a link
    /// it covers every patch once, as with a Surface UV.
    ///
    /// The file is a PNG or JPEG, by its path relative to the project. Until
    /// it is loaded, and if it can not be, a checker shows instead. Another
    /// file never makes a new shader, and saving the file again shows it
    /// right away.
    pub static TEXTURE = "material.texture" {
        label: "Image Texture",
        category: "Material",
        version: 1,
        inputs {
            /// The file, relative to the project, like `textures/brick.png`.
            port PortDecl::of("image", IMAGE);
            /// Where on the image every pixel reads, the Surface UV without a link.
            port PortDecl::of("uv", Shaded::VEC3_INFO).one();
            /// What is outside of `0..1`: the image again (`repeat`), or its edge
            /// (`clamp`).
            port PortDecl::new::<u32>("wrap").choices(TextureWrap::CHOICES);
            /// Blended between pixels (`linear`), or the `nearest` one, sharp like
            /// pixel art.
            port PortDecl::new::<u32>("filter").choices(TextureFilter::CHOICES);
            /// `srgb` for colors, like a photo, `linear` for numbers, like a
            /// roughness or a mask.
            port PortDecl::new::<u32>("color_space").choices(ColorSpace::CHOICES);
        }
        outputs {
            /// The color, red, green and blue from `0` to `1`.
            port PortDecl::of("color", Shaded::VEC3_INFO);
            /// The alpha, from `0` to `1`; `1` where the image has none.
            port PortDecl::of("alpha", Shaded::F32_INFO);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

node! {
    /// The color and alpha of an image file, laid onto the surface from the
    /// three sides, front, side and top, and blended where the surface turns
    /// between them: no UVs needed, and no stretching on steep faces. Good for
    /// stone, bark, dirt and anything else without a direction of its own.
    ///
    /// In `world` space the pattern stays where it is while the shape moves
    /// through it; in `rest` space it sticks to the shape, so references to it look
    /// alike however they are turned.
    pub static TRIPLANAR = "material.triplanar" {
        label: "Triplanar Texture",
        category: "Material",
        version: 1,
        inputs {
            /// The file, relative to the project, like `textures/stone.png`.
            port PortDecl::of("image", IMAGE);
            /// How many meters one repeat of the image covers.
            port PortDecl::new::<f32>("size").with_default(&[1.0f32]).one() => Size;
            /// How sharply the sides give way to each other where the surface
            /// turns: `1` blends softly, higher values cut more sharply.
            port PortDecl::new::<f32>("sharpness").with_default(&[4.0f32]).one() => Factor;
            /// Where the image is laid on: the `world`, or the shape as it was
            /// when its material was set (`rest`).
            port PortDecl::new::<u32>("space").choices(SPACES);
            /// Blended between pixels (`linear`), or the `nearest` one.
            port PortDecl::new::<u32>("filter").choices(TextureFilter::CHOICES);
            /// `srgb` for colors, `linear` for numbers.
            port PortDecl::new::<u32>("color_space").choices(ColorSpace::CHOICES);
        }
        outputs {
            /// The color, red, green and blue from `0` to `1`.
            port PortDecl::of("color", Shaded::VEC3_INFO);
            /// The alpha, from `0` to `1`.
            port PortDecl::of("alpha", Shaded::F32_INFO);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

generic_node! {
    /// A material: how a surface looks at every pixel. Link values per pixel,
    /// like a Mix of two colors by a Noise, or type in single values, which are
    /// the same everywhere. Set Material draws shapes with it.
    ///
    /// Changing a value which is typed in never makes a new shader, only
    /// linking other nodes does.
    pub static OUTPUT = "material.output" {
        label: "Material Output",
        category: "Material",
        inputs {
            /// The color of the surface, red, green and blue from `0` to `1`.
            port GenericPort::implementing("base_color", VECTOR)
                .with_default(&[Vec3::new(0.8, 0.8, 0.8)])
                .one(), "Base Color" => Color;
            /// How much of the surface is there, from `0` to `1`. Only a mask uses it.
            port GenericPort::implementing("alpha", NUMBER).with_default(&[1.0f32]).one() => Fraction in "Cut out";
            /// Below which alpha a mask cuts a hole.
            port GenericPort::exact::<f32>("alpha_cutoff").with_default(&[0.5f32]).one(), "Alpha Cutoff" => Fraction in "Cut out";
            /// `1` for metal, `0` for everything else.
            port GenericPort::implementing("metallic", NUMBER).with_default(&[0.0f32]).one() => Fraction;
            /// How rough the surface is, from `0` for a mirror to `1` for chalk.
            port GenericPort::implementing("perceptual_roughness", NUMBER)
                .with_default(&[0.5f32])
                .one(), "Roughness" => Fraction;
            /// How much light the surface reflects head on, which is about `0.5`
            /// for most things which are no metal.
            port GenericPort::implementing("reflectance", NUMBER).with_default(&[0.5f32]).one() => Fraction;
            /// Light the surface gives off itself, in the same units as its color.
            port GenericPort::implementing("emissive", VECTOR).with_default(&[Vec3::ZERO]).one() => Light in "Light";
            /// How much of the light from around reaches the surface, from `0` in a
            /// deep crack to `1` out in the open.
            port GenericPort::implementing("occlusion", NUMBER).with_default(&[1.0f32]).one() => Fraction in "Light";
            /// Whether alpha cuts holes: not at all (`opaque`), or where it is below
            /// the cutoff (`mask`).
            port GenericPort::exact::<u32>("alpha_mode").choices(AlphaMode::CHOICES), "Alpha Mode" => Number in "Cut out";
            /// Which sides are drawn: the `front` only, or `both`, like a leaf.
            port GenericPort::exact::<u32>("faces").choices(Faces::CHOICES) => Number in "Cut out";
            /// Whether light changes how it looks: `lit`, or `unlit`, its color
            /// everywhere.
            port GenericPort::exact::<u32>("lighting").choices(Lighting::CHOICES) => Number in "Light";
            /// Whether it is drawn from images it is baked into, where it
            /// reads nothing of the pixel but where on the surface it is:
            /// `auto` where it is so expensive that this is much faster,
            /// `live` never, exact at any distance, `bake` always, outside
            /// the budget of automatic bakes.
            port GenericPort::exact::<u32>("baking").choices(Baking::CHOICES) => Number in "Drawing";
        }
        outputs {
            /// The material.
            port GenericPort::exact_info("material", MATERIAL);
        }
    }
}

/// The only variant of [`OUTPUT`]: single values are values per pixel
/// which are the same everywhere.
pub static OUTPUT_PIXELS: NodeDef = NodeDef {
    id: "material.output<shaded>",
    version: 2,
    inputs: &OUTPUT.inputs_of::<12>(&[
        Shaded::VEC3_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
        Shaded::F32_INFO,
        Shaded::VEC3_INFO,
        Shaded::F32_INFO,
    ]),
    outputs: &[PortDecl::of("material", MATERIAL)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

node! {
    /// A material of single values, with what most surfaces of buildings and
    /// of scattered things need besides: references to slightly different color,
    /// and a second layer on top, like moss where the surface faces up.
    ///
    /// Every Standard Material with the same alpha mode, faces and lighting
    /// shares one shader, made when the editor starts, so none ever waits for
    /// one, however many there are and whatever their values. Use Material
    /// Output for anything which changes from pixel to pixel otherwise, like
    /// a Noise.
    pub static STANDARD = "material.standard" {
        label: "Standard Material",
        category: "Material",
        version: 1,
        inputs {
            /// The color of the surface, red, green and blue from `0` to `1`.
            port PortDecl::new::<Vec3>("base_color").with_default(&[Vec3::new(0.8, 0.8, 0.8)]).one() => Color;
            /// How much of the surface is there, from `0` to `1`. Only a mask uses it.
            port PortDecl::new::<f32>("alpha").with_default(&[1.0f32]).one() => Fraction in "Cut out";
            /// Below which alpha a mask cuts a hole.
            port PortDecl::new::<f32>("alpha_cutoff").with_default(&[0.5f32]).one() => Fraction in "Cut out";
            /// `1` for metal, `0` for everything else.
            port PortDecl::new::<f32>("metallic").with_default(&[0.0f32]).one() => Fraction;
            /// How rough the surface is, from `0` for a mirror to `1` for chalk.
            port PortDecl::new::<f32>("perceptual_roughness").with_default(&[0.5f32]).one(), "Roughness" => Fraction;
            /// How much light the surface reflects head on, about `0.5` for most
            /// things which are no metal.
            port PortDecl::new::<f32>("reflectance").with_default(&[0.5f32]).one() => Fraction;
            /// Light the surface gives off itself.
            port PortDecl::new::<Vec3>("emissive").with_default(&[Vec3::ZERO]).one() => Light in "Light";
            /// How much of the light from around reaches the surface.
            port PortDecl::new::<f32>("occlusion").with_default(&[1.0f32]).one() => Fraction in "Light";
            /// How far every reference strays from the color, at most: its hue in turns,
            /// its saturation and its value as parts of what they are. Each reference
            /// strays by a random amount of its own.
            port PortDecl::new::<Vec3>("tint").with_default(&[Vec3::ZERO]).one() => Fraction;
            /// The color of the second layer.
            port PortDecl::new::<Vec3>("layer_color").with_default(&[Vec3::new(0.25, 0.4, 0.15)]).one() => Color in "Second layer";
            /// How metallic the second layer is.
            port PortDecl::new::<f32>("layer_metallic").with_default(&[0.0f32]).one() => Fraction in "Second layer";
            /// How rough the second layer is.
            port PortDecl::new::<f32>("layer_roughness").with_default(&[0.9f32]).one() => Fraction in "Second layer";
            /// Where the second layer is: `none`, where the surface faces up
            /// (`facing`, by how much, from `-1` to `1`), where it is high
            /// (`height`, in meters), or on one `part`.
            port PortDecl::new::<u32>("mask").choices(LayerMask::CHOICES) => Number in "Second layer";
            /// Where the layer starts: how much the surface faces up, how high it
            /// is, or the number of the part.
            port PortDecl::new::<f32>("threshold").with_default(&[0.7f32]).one() => Number in "Second layer";
            /// How gradually the layer starts, around the threshold.
            port PortDecl::new::<f32>("softness").with_default(&[0.1f32]).one() => Factor in "Second layer";
            /// Whether alpha cuts holes: not at all (`opaque`), or where it is below
            /// the cutoff (`mask`).
            port PortDecl::new::<u32>("alpha_mode").choices(AlphaMode::CHOICES) => Number in "Cut out";
            /// Which sides are drawn: the `front` only, or `both`, like a leaf.
            port PortDecl::new::<u32>("faces").choices(Faces::CHOICES) => Number in "Cut out";
            /// Whether light changes how it looks: `lit`, or `unlit`.
            port PortDecl::new::<u32>("lighting").choices(Lighting::CHOICES) => Number in "Light";
        }
        outputs {
            /// The material.
            port PortDecl::of("material", MATERIAL);
        }
        cpu: per_pixel,
        gpu: &[],
    }
}

generic_node! {
    /// Draws shapes with a material, and everything made of them: references,
    /// references and shapes moved somewhere else keep it, until another one
    /// is set.
    ///
    /// Nothing of the shapes is copied or changed, and changing the material
    /// never makes them again.
    pub static SET = "material.set" {
        label: "Set Material",
        category: "Material",
        inputs {
            /// The shapes.
            port GenericPort::implementing("shape", DRAWABLE).required();
            /// What they are drawn with, from a Material Output.
            port GenericPort::exact_info("material", MATERIAL).required();
        }
        outputs {
            /// The same shapes, drawn with the material.
            port GenericPort::implementing("shape", DRAWABLE);
        }
    }
}

/// Registers every material node, and Set Material for every type which
/// can be drawn as it is now: call it after all of them are registered.
pub fn register(registry: &mut NodeRegistry) {
    use ShadedInput::*;
    for (node, op) in [
        (
            &NORMAL,
            ShaderOp::Function {
                name: "material_position",
                library: &[POSITION_WGSL],
                inputs: &[Normal, RestNormal],
                fineness: Fineness::unknown,
                cost: cheap,
            },
        ),
        (&SURFACE_UV, ShaderOp::Input(SurfaceUv)),
        (&UV_METERS, ShaderOp::Input(UvMeters)),
        (&PART, ShaderOp::Input(Part)),
        (&REFERENCE_POSITION, ShaderOp::Input(ReferencePosition)),
        (
            &POSITION,
            ShaderOp::Function {
                name: "material_position",
                library: &[POSITION_WGSL],
                inputs: &[WorldPosition, RestPosition],
                fineness: Fineness::unknown,
                cost: cheap,
            },
        ),
        (
            &RANDOM,
            ShaderOp::Function {
                name: "material_random",
                library: &[RANDOM_WGSL],
                inputs: &[Reference],
                fineness: Fineness::unknown,
                cost: cheap,
            },
        ),
    ] {
        registry.register_shader(node, op);
    }
    registry.register_variant(&OUTPUT, &OUTPUT_PIXELS);
    registry.register_shader(&OUTPUT_PIXELS, ShaderOp::Output);
    registry.register_shader(&STANDARD, ShaderOp::Standard);
    registry.register_shader(&TEXTURE, ShaderOp::Texture);
    registry.register_shader(&TRIPLANAR, ShaderOp::Triplanar);

    let mut types: Vec<_> = registry.drawables().map(|drawable| drawable.ty).collect();
    types.sort_unstable_by_key(|ty| ty.name);
    for ty in types {
        let node = variant(&SET, ty.name, |id| NodeDef {
            id,
            version: 1,
            inputs: Box::leak(Box::new([
                PortDecl::of("shape", ty).required(),
                PortDecl::of("material", MATERIAL).required(),
            ])),
            outputs: Box::leak(Box::new([PortDecl::of("shape", ty).follows(&[0])])),
            cpu: per_pixel,
            bounds: None,
            gpu: &[],
        });
        registry.register_variant(&SET, node);
        registry.register_shader(node, ShaderOp::Bind);
    }
}

/// What people see of the types of materials and of values per pixel.
#[cfg(feature = "meta")]
pub fn describe(meta: &mut crate::meta::MetaRegistry) {
    use crate::meta::{Kind, TypeMeta};
    for node in [
        &NORMAL_META,
        &SURFACE_UV_META,
        &UV_METERS_META,
        &PART_META,
        &REFERENCE_POSITION_META,
        &POSITION_META,
        &RANDOM_META,
        &OUTPUT_META,
        &STANDARD_META,
        &TEXTURE_META,
        &TRIPLANAR_META,
        &SET_META,
    ] {
        meta.add_node(*node);
    }
    meta.add_trait(DRAWABLE_META);
    meta.add_type(TypeMeta {
        name: Shaded::F32_INFO.name,
        label: "Number per pixel",
        kind: Kind::Number,
        note: "per pixel",
        many: false,
        doc: "A number for every pixel of a surface, which its material works out \
              where it is drawn, like a Noise of its position.",
    });
    meta.add_type(TypeMeta {
        name: Shaded::VEC3_INFO.name,
        label: "Vector per pixel",
        kind: Kind::Vector,
        note: "per pixel",
        many: false,
        doc: "A vector for every pixel of a surface, which its material works out \
              where it is drawn, like its position or a color.",
    });
    meta.add_type(TypeMeta {
        name: MATERIAL.name,
        label: "Material",
        kind: Kind::Material,
        note: "",
        many: false,
        doc: "How a surface looks at every pixel, made by Material Output.",
    });
    meta.add_type(TypeMeta {
        name: IMAGE.name,
        label: "Image",
        kind: Kind::Image,
        note: "",
        many: false,
        doc: "An image file a material reads, by its path relative to the project.",
    });
}
