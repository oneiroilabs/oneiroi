//! Materials worked out once into images instead of for every pixel.
//!
//! A material whose fields read nothing of the pixel but where on its
//! patch it is, its surface UV, looks the same every frame: it can be
//! drawn into three images once, and then drawn with a shader which only
//! reads them, the same for all such materials of the same settings. So
//! a baked material compiles no draw shader of its own, and costs three
//! reads per pixel however many nodes it is made of. Its bake is drawn
//! again whenever the graph is worked out again, which keeps it live
//! while values are dragged.

use std::sync::LazyLock;

use super::{
    ColorSpace, Expr, ExprId, Generated, MaterialSettings, SURFACE_FIELDS, ShadedInput,
    TextureDecl, TextureFilter, TextureWrap, generate, sampler,
};

/// The images a material is baked into, by what is in their channels.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BakeImage {
    /// Base colour and alpha, eight bits each, the colour stored as sRGB.
    Color,
    /// Metallic, perceptual roughness, reflectance and occlusion, eight
    /// bits each.
    Surface,
    /// Emissive light and the alpha cutoff, half floats, since light can
    /// be brighter than `1`.
    Glow,
}

impl BakeImage {
    pub const ALL: [Self; 3] = [Self::Color, Self::Surface, Self::Glow];

    /// The fields of the material in its channels, in their order, see
    /// [`SURFACE_FIELDS`]: a `vec3` takes three.
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Color => &["base_color", "alpha"],
            Self::Surface => &[
                "metallic",
                "perceptual_roughness",
                "reflectance",
                "occlusion",
            ],
            Self::Glow => &["emissive", "alpha_cutoff"],
        }
    }

    /// The entry point of the bake shader which draws it, see
    /// [`bake_wgsl`].
    pub fn entry_point(self) -> &'static str {
        match self {
            Self::Color => "fs_bake_color",
            Self::Surface => "fs_bake_surface",
            Self::Glow => "fs_bake_glow",
        }
    }

    /// How many bytes a texel of it takes.
    pub fn texel_bytes(self) -> u64 {
        match self {
            Self::Color | Self::Surface => 4,
            Self::Glow => 8,
        }
    }
}

/// How large each image of a bake is, by [`BakeImage`]: `1` where none of
/// its fields reads where on the patch the pixel is, so a material of
/// single values takes three texels.
pub const BAKE_SIZE: u32 = 1024;

/// What lowering found out about a material which can be baked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BakePlan {
    /// The width and height of each image, by [`BakeImage`].
    pub sizes: [u32; 3],
    /// How many expressions the material has: what baking saves per
    /// pixel, which decides who gets the room when there is not enough
    /// for all.
    pub cost: u32,
}

impl BakePlan {
    /// The bytes its images take on the GPU, with their mips.
    pub fn bytes(&self) -> u64 {
        BakeImage::ALL
            .iter()
            .zip(self.sizes)
            .map(|(image, size)| {
                let texels = u64::from(size) * u64::from(size);
                // Every mip is a quarter of the one before.
                (texels + texels / 3) * image.texel_bytes()
            })
            .sum()
    }
}

/// Whether the material of `fields`, expressions of `exprs`, can be
/// baked: none of them reads anything of the pixel but its surface UV.
/// Then how large its images are.
pub fn bake_plan(exprs: &[Expr], fields: &[ExprId]) -> Option<BakePlan> {
    // What of the pixel each expression reads, by expression: an
    // expression only reads ones before it.
    let mut reads = vec![Reads::default(); exprs.len()];
    for (at, expr) in exprs.iter().enumerate() {
        reads[at] = match expr {
            Expr::Input(ShadedInput::SurfaceUv) => Reads {
                uv: true,
                other: false,
            },
            Expr::Input(
                ShadedInput::WorldPosition
                | ShadedInput::RestPosition
                | ShadedInput::Normal
                | ShadedInput::RestNormal
                | ShadedInput::UvMeters
                | ShadedInput::Part
                | ShadedInput::Instance
                | ShadedInput::InstancePosition,
            ) => Reads {
                uv: false,
                other: true,
            },
            Expr::Constant(_) | Expr::Literal(_) => Reads::default(),
            Expr::Call { args, .. } => args
                .iter()
                .fold(Reads::default(), |all, arg| all.and(reads[*arg as usize])),
            Expr::Field { of, .. } => reads[*of as usize],
            Expr::Texture { uv, .. } => reads[*uv as usize],
        };
    }
    let read = |field: &str| {
        let at = SURFACE_FIELDS.iter().position(|(name, _)| *name == field)?;
        Some(reads[*fields.get(at)? as usize])
    };
    let mut sizes = [1; 3];
    for (size, image) in sizes.iter_mut().zip(BakeImage::ALL) {
        for field in image.fields() {
            let read = read(field)?;
            if read.other {
                return None;
            }
            if read.uv {
                *size = BAKE_SIZE;
            }
        }
    }
    Some(BakePlan {
        sizes,
        cost: exprs.len() as u32,
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct Reads {
    uv: bool,
    other: bool,
}

impl Reads {
    fn and(self, other: Self) -> Self {
        Self {
            uv: self.uv || other.uv,
            other: self.other || other.other,
        }
    }
}

/// The fragment entry points of the bake shader of a material, behind its
/// WGSL with the constants and images it reads around it: each draws the
/// fields of one [`BakeImage`] where the patch is at the texel. With the
/// vertex stage `vs_bake`, a triangle over all of the image.
pub const BAKE_ENTRIES: &str = "
struct BakeOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_bake(@builtin(vertex_index) index: u32) -> BakeOut {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: BakeOut;
    out.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn bake_surface(uv: vec2<f32>) -> MaterialSurface {
    var input: MaterialInput;
    input.surface_uv = vec3<f32>(uv, 0.0);
    return material(input);
}

@fragment
fn fs_bake_color(in: BakeOut) -> @location(0) vec4<f32> {
    let surface = bake_surface(in.uv);
    return vec4<f32>(surface.base_color, surface.alpha);
}

@fragment
fn fs_bake_surface(in: BakeOut) -> @location(0) vec4<f32> {
    let surface = bake_surface(in.uv);
    return vec4<f32>(
        surface.metallic,
        surface.perceptual_roughness,
        surface.reflectance,
        surface.occlusion,
    );
}

@fragment
fn fs_bake_glow(in: BakeOut) -> @location(0) vec4<f32> {
    let surface = bake_surface(in.uv);
    return vec4<f32>(surface.emissive, surface.alpha_cutoff);
}
";

/// The images of a baked material in the order [`baked_material`] reads
/// them, which is the order of the fields: what the host gives a draw of
/// it.
pub const BAKED_ORDER: [BakeImage; 3] = [BakeImage::Color, BakeImage::Glow, BakeImage::Surface];

/// The images of a baked material, by [`BakeImage`], as
/// [`Generated::textures`] names them: stand-ins, since every baked
/// material has images of its own.
pub fn baked_textures() -> [TextureDecl; 3] {
    BakeImage::ALL.map(|image| TextureDecl {
        path: format!("#baked/{image:?}").into(),
        color: match image {
            BakeImage::Color => ColorSpace::Srgb,
            BakeImage::Surface | BakeImage::Glow => ColorSpace::Linear,
        },
    })
}

/// The material every baked material of `settings` is drawn with: its
/// three images read at the surface UV, nothing else. Compiled up front
/// like the standard material.
pub fn baked_material(settings: &MaterialSettings) -> Generated {
    let mut exprs = vec![Expr::Input(ShadedInput::SurfaceUv)];
    // Clamped, so the edge of a patch never reads the other side of it.
    let way = sampler(TextureWrap::Clamp, TextureFilter::Linear);
    let images: Vec<ExprId> = baked_textures()
        .into_iter()
        .map(|texture| {
            exprs.push(Expr::Texture {
                texture,
                sampler: way,
                uv: 0,
            });
            exprs.len() as ExprId - 1
        })
        .collect();
    let mut field = |image: BakeImage, field: &'static str| {
        exprs.push(Expr::Field {
            of: images[image as usize],
            field,
        });
        exprs.len() as ExprId - 1
    };
    // In the order of the fields, see [`SURFACE_FIELDS`].
    let fields = [
        field(BakeImage::Color, "rgb"),
        field(BakeImage::Color, "a"),
        field(BakeImage::Glow, "a"),
        field(BakeImage::Surface, "r"),
        field(BakeImage::Surface, "g"),
        field(BakeImage::Surface, "b"),
        field(BakeImage::Glow, "rgb"),
        field(BakeImage::Surface, "a"),
    ];
    let generated = generate(&exprs, &fields, settings);
    debug_assert_eq!(
        generated.textures,
        BAKED_ORDER.map(|image| baked_textures()[image as usize].clone())
    );
    generated
}

/// [`baked_material`] of the default settings, the one the editor starts
/// with.
pub fn default_baked_material() -> &'static Generated {
    static BAKED: LazyLock<Generated> =
        LazyLock::new(|| baked_material(&MaterialSettings::default()));
    &BAKED
}
