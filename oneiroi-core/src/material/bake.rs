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
//!
//! Reading images is not free either, and they take memory. So by itself
//! only a material is baked which is very expensive, by what its nodes say
//! they cost: see [`BakePlan::is_worth_it`].

use std::sync::LazyLock;

use super::{
    ColorSpace, Expr, ExprId, Generated, MaterialSettings, SURFACE_FIELDS, ShadedInput,
    TextureDecl, TextureFilter, TextureWrap, generate, sampler, sampler_of,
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
    /// `shader::bake` of oneiroi-wgpu.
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

/// How large an image of a bake is where lowering cannot tell how fine
/// its pattern gets, see [`Fineness`].
pub const BAKE_SIZE: u32 = 1024;
/// The smallest image of a bake which reads where on the patch the pixel
/// is: a pattern no finer than a gradient still gets enough texels to be
/// smooth under the filter.
pub const BAKE_MIN_SIZE: u32 = 64;
/// The largest image of a bake: a pattern finer than it holds keeps only
/// what it holds.
pub const BAKE_MAX_SIZE: u32 = 4096;

/// What a shader does for each pixel, about, whatever the graphics card.
/// Image reads are on their own, as what they take next to instructions
/// differs most from card to card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Work {
    /// Arithmetic instructions. One which runs on a slower unit counts as
    /// many as it takes the time of.
    pub instructions: u32,
    /// Images read, filtered between their mips.
    pub image_reads: u32,
}

impl Work {
    pub const NONE: Self = Self::instructions(0);
    /// What a baked material does: it reads its images.
    pub const BAKED: Self = Self {
        instructions: 0,
        image_reads: BakeImage::ALL.len() as u32,
    };

    pub const fn instructions(instructions: u32) -> Self {
        Self {
            instructions,
            image_reads: 0,
        }
    }

    pub fn and(self, other: Self) -> Self {
        Self {
            instructions: self.instructions.saturating_add(other.instructions),
            image_reads: self.image_reads.saturating_add(other.image_reads),
        }
    }
}

/// What [`Work`] takes on a graphics card, in picoseconds for each pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    pub instruction: f32,
    pub image_read: f32,
}

impl Prices {
    /// Measured on an RX 7800 XT with its clock held at 1295 MHz, see
    /// `benchmarks/baking.md`. Games run at almost twice that.
    pub const REFERENCE: Self = Self {
        instruction: 0.2,
        image_read: 5.0,
    };

    pub fn of(&self, work: Work) -> f32 {
        work.instructions as f32 * self.instruction + work.image_reads as f32 * self.image_read
    }
}

/// How many picoseconds a bake has to save for each pixel before a material
/// is baked by itself: 0.9 ms for a picture of 2560 by 1440 full of it, or
/// about 0.5 ms with the clock of a game. That is five octaves of noise.
pub const LEAST_SAVED: f32 = 250.0;

/// What a function does for each pixel, given how fine its arguments are and
/// what lowering knows of them: see
/// [`ShaderOp::Function`](super::ShaderOp::Function). Only what is far more
/// than a dozen instructions decides anything.
pub type CostOf = fn(&[Fineness]) -> Work;

/// The [`CostOf`] of a function which only does a few sums.
pub fn cheap(_: &[Fineness]) -> Work {
    Work::instructions(4)
}

/// How finely what an expression gives changes over the surface, in units
/// of surface UV, as far as lowering can tell; what decides how large the
/// images of a bake are. Infinite where it cannot tell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fineness {
    /// At most how fast it changes per unit of surface UV: a pattern
    /// which reads it as where it is gets this much finer. For a vector,
    /// how fast its length can change.
    pub rate: f32,
    /// How many texels per unit of surface UV an image needs to hold it
    /// as it is; `0` for a single value, and for what is linear in the
    /// UV, which the filter of the image draws as it is.
    pub texels: f32,
    /// Its value where it is the same for every pixel and known when
    /// lowering.
    pub known: Known,
    /// After how long it repeats along both axes of the coordinate it
    /// reads, in its units: `0` where it is the same everywhere, infinite
    /// where it never repeats.
    pub period: f32,
    /// Where it is made of the coordinate without bending it: the step
    /// `s` such that each of its numbers is a whole multiple of `s` times
    /// `u`, plus one of `s` times `v`, plus a constant. A whole number of
    /// repeats of what reads it then fits whole steps. `0` where it is the
    /// same everywhere, infinite where it bends.
    pub step: f32,
}

/// A value the same for every pixel which lowering knows, see
/// [`Fineness::known`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Known {
    /// It changes, or is worked out on the GPU.
    No,
    /// A number in `x`, or a vector.
    Value(glam::Vec3),
    /// A choice, by its number.
    Choice(u32),
}

/// How fine what a function gives is, from how fine its arguments are, in
/// their order: see [`ShaderOp::Function`](super::ShaderOp::Function).
pub type FinenessOf = fn(&[Fineness]) -> Fineness;

impl Fineness {
    /// What lowering cannot tell: a bake of it is [`BAKE_SIZE`].
    pub const UNKNOWN: Self = Self {
        rate: f32::INFINITY,
        texels: f32::INFINITY,
        known: Known::No,
        period: f32::INFINITY,
        step: f32::INFINITY,
    };
    /// Where on its patch the pixel is: its surface UV, or its UV in
    /// meters.
    pub const COORDINATE: Self = Self {
        rate: 1.0,
        texels: 0.0,
        known: Known::No,
        period: f32::INFINITY,
        step: 1.0,
    };

    /// A single value, which lowering may know.
    pub fn single(known: Known) -> Self {
        Self {
            rate: 0.0,
            texels: 0.0,
            known,
            period: 0.0,
            step: 0.0,
        }
    }

    /// The shortest period both of periods `a` and `b` fit a whole number
    /// of times into, see [`Fineness::period`].
    pub fn common_period(a: f32, b: f32) -> f32 {
        match (a, b) {
            (0.0, other) | (other, 0.0) => other,
            _ if whole(a.max(b) / a.min(b)) => a.max(b),
            _ => f32::INFINITY,
        }
    }

    /// The longest step both of steps `a` and `b` are whole multiples of,
    /// see [`Fineness::step`].
    pub fn common_step(a: f32, b: f32) -> f32 {
        match (a, b) {
            (0.0, other) | (other, 0.0) => other,
            _ if whole(a.max(b) / a.min(b)) => a.min(b),
            _ => f32::INFINITY,
        }
    }

    /// The rule of a function lowering knows nothing about.
    pub fn unknown(_: &[Fineness]) -> Self {
        Self::UNKNOWN
    }

    /// Its value where lowering knows it, as a vector: a number in `x`.
    pub fn value(&self) -> Option<glam::Vec3> {
        match self.known {
            Known::Value(value) => Some(value),
            Known::No | Known::Choice(_) => None,
        }
    }

    /// The width and height of an image which holds it.
    pub fn size(&self) -> u32 {
        if !self.texels.is_finite() {
            return BAKE_SIZE;
        }
        let wanted = self.texels.ceil().min(BAKE_MAX_SIZE as f32) as u32;
        wanted
            .next_power_of_two()
            .clamp(BAKE_MIN_SIZE, BAKE_MAX_SIZE)
    }
}

/// Whether `ratio` is a whole number, as far as `f32` tells.
fn whole(ratio: f32) -> bool {
    ratio.is_finite() && (ratio - ratio.round()).abs() < 1e-4 * ratio.max(1.0)
}

/// What of the pixel a baked material is drawn by.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BakeDomain {
    /// Its surface UV: the bake covers each patch once.
    SurfaceUv,
    /// Its UV in meters: the bake is one tile of [`BakePlan::period`]
    /// meters, repeated over the surface.
    Meters,
}

/// What lowering found out about a material which can be baked.
#[derive(Debug, Clone, Copy)]
pub struct BakePlan {
    /// The width and height of each image, by [`BakeImage`].
    pub sizes: [u32; 3],
    /// What the material does for each pixel while it is drawn live.
    pub cost: Work,
    pub domain: BakeDomain,
    /// How many meters a tile of a bake of [`BakeDomain::Meters`] is wide
    /// and high; `1` for one of the surface UV.
    pub period: f32,
    /// Whether the graph asks for it to be baked, see
    /// [`Baking::Bake`](super::Baking::Bake): it then always has room, and
    /// takes none of the budget of automatic bakes.
    pub forced: bool,
}

impl PartialEq for BakePlan {
    fn eq(&self, other: &Self) -> bool {
        (self.sizes, self.cost, self.domain, self.period.to_bits())
            == (
                other.sizes,
                other.cost,
                other.domain,
                other.period.to_bits(),
            )
    }
}

impl Eq for BakePlan {}

impl std::hash::Hash for BakePlan {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let key = (
            self.sizes,
            self.cost,
            self.domain,
            self.period.to_bits(),
            self.forced,
        );
        key.hash(state);
    }
}

impl BakePlan {
    /// How many picoseconds baking saves for each pixel, less than none if
    /// reading the images takes longer. It decides who gets the room when
    /// there is not enough for all.
    pub fn saved(&self, prices: &Prices) -> f32 {
        prices.of(self.cost) - prices.of(Work::BAKED)
    }

    /// Whether baking it gains enough that it is done without being asked
    /// for.
    pub fn is_worth_it(&self, prices: &Prices) -> bool {
        self.saved(prices) >= LEAST_SAVED
    }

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
/// baked: none of them reads anything of the pixel but its surface UV,
/// or none anything but its UV in meters, and all of those repeat. Then
/// how large its images are: each as large as the finest field in it
/// needs, a texel where all its fields are single values. `value` gives
/// what lowering knows of the constant expressions.
pub fn bake_plan(
    exprs: &[Expr],
    fields: &[ExprId],
    value: impl Fn(ExprId) -> Option<glam::Vec3>,
) -> Option<BakePlan> {
    // What of the pixel each expression reads, and how fine it is, by
    // expression: an expression only reads ones before it.
    let mut reads = vec![Reads::default(); exprs.len()];
    let mut fine = vec![Fineness::UNKNOWN; exprs.len()];
    let mut args = Vec::new();
    let only = |uv, meters, other| Reads { uv, meters, other };
    for (at, expr) in exprs.iter().enumerate() {
        (reads[at], fine[at]) = match expr {
            Expr::Input(ShadedInput::SurfaceUv) => (only(true, false, false), Fineness::COORDINATE),
            Expr::Input(ShadedInput::UvMeters) => (only(false, true, false), Fineness::COORDINATE),
            Expr::Input(
                ShadedInput::WorldPosition
                | ShadedInput::RestPosition
                | ShadedInput::Normal
                | ShadedInput::RestNormal
                | ShadedInput::Part
                | ShadedInput::Instance
                | ShadedInput::InstancePosition,
            ) => (only(false, false, true), Fineness::UNKNOWN),
            Expr::Constant(_) => (
                Reads::default(),
                Fineness::single(value(at as ExprId).map_or(Known::No, Known::Value)),
            ),
            Expr::Literal(choice) => (Reads::default(), Fineness::single(Known::Choice(*choice))),
            Expr::Call {
                args: of, fineness, ..
            } => {
                args.clear();
                args.extend(of.iter().map(|arg| fine[*arg as usize]));
                let read = of
                    .iter()
                    .fold(Reads::default(), |all, arg| all.and(reads[*arg as usize]));
                (read, fineness(&args))
            }
            Expr::Field { of, .. } => (
                reads[*of as usize],
                Fineness {
                    known: Known::No,
                    ..fine[*of as usize]
                },
            ),
            Expr::Texture {
                uv: place, sampler, ..
            } => {
                let uv = fine[*place as usize];
                // An image which repeats repeats once a unit of where it
                // is read; how large it is is not known while lowering.
                let period = match sampler_of(*sampler).0 {
                    _ if uv.period.is_finite() => uv.period,
                    TextureWrap::Repeat if uv.step > 0.0 => 1.0 / uv.step,
                    TextureWrap::Repeat | TextureWrap::Clamp => f32::INFINITY,
                };
                (
                    reads[*place as usize],
                    Fineness {
                        period,
                        ..Fineness::UNKNOWN
                    },
                )
            }
        };
    }
    let field = |field: &str| {
        let at = SURFACE_FIELDS.iter().position(|(name, _)| *name == field)?;
        let expr = *fields.get(at)? as usize;
        Some((reads[expr], fine[expr]))
    };
    let all = fields.iter().fold(Reads::default(), |all, field| {
        all.and(reads[*field as usize])
    });
    let (domain, period) = match (all.uv, all.meters, all.other) {
        (_, _, true) | (true, true, _) => return None,
        (false, true, false) => {
            let period = fields.iter().fold(0.0, |period, field| {
                Fineness::common_period(period, fine[*field as usize].period)
            });
            if !period.is_finite() {
                return None;
            }
            // Fields which read the meters but are the same everywhere.
            (BakeDomain::Meters, if period > 0.0 { period } else { 1.0 })
        }
        (_, false, false) => (BakeDomain::SurfaceUv, 1.0),
    };
    let mut sizes = [1; 3];
    for (size, image) in sizes.iter_mut().zip(BakeImage::ALL) {
        for name in image.fields() {
            let (read, fine) = field(name)?;
            if read.uv || read.meters {
                let texels = Fineness {
                    texels: fine.texels * period,
                    ..fine
                };
                *size = (*size).max(texels.size());
            }
        }
    }
    Some(BakePlan {
        sizes,
        cost: cost(exprs, fields, &reads, &fine),
        domain,
        period,
        forced: false,
    })
}

/// What `fields` take for each pixel. What no field reads is not in the
/// shader, and what is the same for all pixels is worked out once for many
/// of them.
fn cost(exprs: &[Expr], fields: &[ExprId], reads: &[Reads], fine: &[Fineness]) -> Work {
    let mut read = vec![false; exprs.len()];
    for field in fields {
        read[*field as usize] = true;
    }
    let mut cost = Work::NONE;
    let mut args = Vec::new();
    // An expression only reads ones before it.
    for (at, expr) in exprs.iter().enumerate().rev() {
        if !read[at] {
            continue;
        }
        let here = match expr {
            Expr::Input(_) | Expr::Constant(_) | Expr::Literal(_) => Work::NONE,
            Expr::Call { args: of, cost, .. } => {
                args.clear();
                for arg in of {
                    read[*arg as usize] = true;
                    args.push(fine[*arg as usize]);
                }
                cost(&args)
            }
            Expr::Field { of, .. } => {
                read[*of as usize] = true;
                Work::NONE
            }
            Expr::Texture { uv, .. } => {
                read[*uv as usize] = true;
                Work {
                    instructions: 0,
                    image_reads: 1,
                }
            }
        };
        if reads[at].any() {
            cost = cost.and(here);
        }
    }
    cost
}

#[derive(Debug, Clone, Copy, Default)]
struct Reads {
    uv: bool,
    meters: bool,
    other: bool,
}

impl Reads {
    fn any(self) -> bool {
        self.uv || self.meters || self.other
    }

    fn and(self, other: Self) -> Self {
        Self {
            uv: self.uv || other.uv,
            meters: self.meters || other.meters,
            other: self.other || other.other,
        }
    }
}

/// The fragment entry points of the bake shader of a material, behind its
/// WGSL with the constants and images it reads around it: each draws the
/// fields of one [`BakeImage`] where the patch is at the texel, and where
/// a tile of [`BakePlan::period`] meters is, which the host gives as
/// `fn bake_period() -> f32`. With the vertex stage `vs_bake`, a triangle
/// over all of the image.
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
    input.uv_meters = vec3<f32>(uv * bake_period(), 0.0);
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

/// Where a baked material of [`BakeDomain::Meters`] reads its tile: its
/// UV in meters over the period, its only constant.
const BAKED_TILE_WGSL: &str = "
fn baked_tile(meters: vec3<f32>, period: f32) -> vec3<f32> {
    return meters / period;
}
";

/// The material every baked material of `settings` and `domain` is drawn
/// with: its three images read where on the patch the pixel is, nothing
/// else. Compiled up front like the standard material. One of
/// [`BakeDomain::Meters`] reads one constant, the period of its tile.
pub fn baked_material(settings: &MaterialSettings, domain: BakeDomain) -> Generated {
    let (mut exprs, sampler_index) = match domain {
        // Clamped, so the edge of a patch never reads the other side of it.
        BakeDomain::SurfaceUv => (
            vec![Expr::Input(ShadedInput::SurfaceUv)],
            sampler(TextureWrap::Clamp, TextureFilter::Linear),
        ),
        BakeDomain::Meters => (
            vec![
                Expr::Input(ShadedInput::UvMeters),
                Expr::Constant(super::ConstantKind::F32),
                Expr::Call {
                    name: "baked_tile",
                    library: &[BAKED_TILE_WGSL],
                    args: [0, 1].into(),
                    fineness: Fineness::unknown,
                    cost: cheap,
                },
            ],
            sampler(TextureWrap::Repeat, TextureFilter::Linear),
        ),
    };
    let uv = exprs.len() as ExprId - 1;
    let images: Vec<ExprId> = baked_textures()
        .into_iter()
        .map(|texture| {
            exprs.push(Expr::Texture {
                texture,
                sampler: sampler_index,
                uv,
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
        LazyLock::new(|| baked_material(&MaterialSettings::default(), BakeDomain::SurfaceUv));
    &BAKED
}
