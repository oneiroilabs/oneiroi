//! Values as nodes, so a list typed in once can be linked to many places.

mod noise;
mod random;
mod range;
mod vector;

use glam::Vec3;
use oneiroi_core::{
    cost::{self, PixelWork},
    material::{CostOf, Fineness, FinenessOf, Known, Shaded, ShaderOp, cheap},
    node::{
        DeviceCaps, GenericNode, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, NodeRegistry,
        Outputs, PortDecl,
    },
    types::{DataType, TypeInfo},
    wgsl, wgsl_words,
};

#[cfg(feature = "meta")]
pub use noise::NOISE_META;
pub use noise::{NOISE, NOISE_PIXELS, NOISE_VALUES, noise};
pub use random::RANDOM;
#[cfg(feature = "meta")]
pub use random::RANDOM_META;
pub use range::MAP_RANGE;
#[cfg(feature = "meta")]
pub use range::MAP_RANGE_META;
pub use vector::{DISTANCE, VECTOR_MATH, VectorOperation};
#[cfg(feature = "meta")]
pub use vector::{DISTANCE_META, VECTOR_MATH_META};

fn pass<T: DataType>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    outputs.set(0, inputs.get::<T>(0));
}

node! {
    /// A list of numbers, typed in once and linked to as many places as need it.
    pub static F32 = "value.f32" {
        label: "Numbers",
        category: "Value",
        version: 1,
        inputs {
            /// The numbers.
            port PortDecl::new::<f32>("values").with_default(&[0.0f32]);
        }
        outputs {
            /// The same numbers.
            port PortDecl::new::<f32>("values").follows(&[0]);
        }
        cpu: pass::<f32>,
        gpu: &[],
    }
}

node! {
    /// A list of points or directions, typed in once and linked to as many
    /// places as need them.
    pub static VEC3 = "value.vec3" {
        label: "Vectors",
        category: "Value",
        version: 1,
        inputs {
            /// The vectors.
            port PortDecl::new::<Vec3>("values").with_default(&[Vec3::ZERO]);
        }
        outputs {
            /// The same vectors.
            port PortDecl::new::<Vec3>("values").follows(&[0]);
        }
        cpu: pass::<Vec3>,
        gpu: &[],
    }
}

/// How many elements a node makes of lists which are paired up by their
/// index, the shorter repeating their last element: none if one is empty.
fn paired(lens: &[usize]) -> usize {
    match lens.contains(&0) {
        true => 0,
        false => lens.iter().copied().max().unwrap_or(0),
    }
}

/// Element `index` of `values`, or its last one past its end.
fn at<T: Copy>(values: &[T], index: usize) -> T {
    values[index.min(values.len() - 1)]
}

/// What [`MATH`] does with each pair, its `operation` input as a choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathOperation {
    Add = 0,
    Subtract = 1,
    Multiply = 2,
    Divide = 3,
    Minimum = 4,
    Maximum = 5,
    /// Of what is below `0`, as of `0`: only whole powers of it exist.
    Power = 6,
    /// What is left of `a` after taking away `b` as often as it fits. It
    /// counts up from `0` below `0` too, so patterns go on through it.
    Modulo = 7,
    /// `a` rounded down to a multiple of `b`.
    Snap = 8,
    /// `a` without its sign.
    Absolute = 9,
    /// The sine of `a` degrees, times `b`.
    Sine = 10,
    /// The cosine of `a` degrees, times `b`.
    Cosine = 11,
}

impl MathOperation {
    pub const CHOICES: &[&str] = &[
        "add", "subtract", "multiply", "divide", "minimum", "maximum", "power", "modulo", "snap",
        "absolute", "sine", "cosine",
    ];

    const WGSL: &str = wgsl_words!(MathOperation {
        Add,
        Subtract,
        Multiply,
        Divide,
        Minimum,
        Maximum,
        Power,
        Modulo,
        Snap,
        Absolute,
        Sine,
        Cosine,
    });

    /// The operation of choice `index`. Like the shader, anything beyond
    /// the last is the last.
    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Add,
            1 => Self::Subtract,
            2 => Self::Multiply,
            3 => Self::Divide,
            4 => Self::Minimum,
            5 => Self::Maximum,
            6 => Self::Power,
            7 => Self::Modulo,
            8 => Self::Snap,
            9 => Self::Absolute,
            10 => Self::Sine,
            _ => Self::Cosine,
        }
    }

    pub fn of(self, a: f32, b: f32) -> f32 {
        match self {
            Self::Add => a + b,
            Self::Subtract => a - b,
            Self::Multiply => a * b,
            Self::Divide => a / b,
            Self::Minimum => a.min(b),
            Self::Maximum => a.max(b),
            Self::Power if b == 0.0 => 1.0,
            Self::Power => a.max(0.0).powf(b),
            Self::Modulo if b == 0.0 => 0.0,
            Self::Modulo => a - b * (a / b).floor(),
            Self::Snap if b == 0.0 => a,
            Self::Snap => b * (a / b).floor(),
            Self::Absolute => a.abs(),
            Self::Sine => a.to_radians().sin() * b,
            Self::Cosine => a.to_radians().cos() * b,
        }
    }
}

/// What both variants of [`MATH`] compute of a pair, the same as
/// [`MathOperation::of`].
const MATH_WGSL: &str = wgsl!(
    MathOperation::WGSL,
    "
fn value_math(a: f32, b: f32, operation: u32) -> f32 {
    switch (operation) {
        case MathOperation_Add: { return a + b; }
        case MathOperation_Subtract: { return a - b; }
        case MathOperation_Multiply: { return a * b; }
        case MathOperation_Divide: { return a / b; }
        case MathOperation_Minimum: { return min(a, b); }
        case MathOperation_Maximum: { return max(a, b); }
        case MathOperation_Power: {
            if (b == 0.0) {
                return 1.0;
            }
            return pow(max(a, 0.0), b);
        }
        case MathOperation_Modulo: {
            if (b == 0.0) {
                return 0.0;
            }
            return a - b * floor(a / b);
        }
        case MathOperation_Snap: {
            if (b == 0.0) {
                return a;
            }
            return b * floor(a / b);
        }
        case MathOperation_Absolute: { return abs(a); }
        case MathOperation_Sine: { return sin(radians(a)) * b; }
        default: { return cos(radians(a)) * b; }
    }
}
"
);

/// What both variants of [`MIX`] compute, the way WGSL's `mix` does.
macro_rules! mix_wgsl {
    () => {
        "
fn value_mix(factor: f32, a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    return a * (1.0 - factor) + b * factor;
}
"
    };
}
const MIX_WGSL: &str = mix_wgsl!();

describe_trait! {
    /// A number, or a number for every pixel of a surface, which a material
    /// works out where it is drawn.
    pub const NUMBER = "number" { kinds: [Number] }
}

describe_trait! {
    /// A vector, or a vector for every pixel of a surface, which a material
    /// works out where it is drawn.
    pub const VECTOR = "vector" { kinds: [Vector] }
}

/// The CPU kernel of a node which works per pixel: lowering puts such a
/// node into the shader of a material, so it never runs.
pub(crate) fn per_pixel(_: &Inputs<'_>, _: &mut Outputs) {
    unreachable!("a node which works per pixel is part of a shader and never runs")
}

const NUMBER_PIXELS: TypeInfo = Shaded::F32_INFO;
const VECTOR_PIXELS: TypeInfo = Shaded::VEC3_INFO;

generic_node! {
    /// Numbers worked out of two lists of them, element by element: `a` plus,
    /// minus, times or divided by `b`, the smaller or the larger of both, and
    /// more. The shorter list repeats its last number.
    ///
    /// Power is `a` times itself `b` times, Modulo what is left of `a` after
    /// taking away `b` as often as it fits, Snap the multiple of `b` below `a`,
    /// and Absolute `a` without its sign. Sine and Cosine are waves which are
    /// `b` high and repeat after 360, so `a` is in degrees.
    ///
    /// Given a number per pixel, like a Noise of the position of a surface,
    /// it works out a number for every pixel, in the material it ends up in.
    pub static MATH = "value.math" {
        label: "Math",
        category: "Value",
        inputs {
            /// The numbers on the left.
            port GenericPort::implementing("a", NUMBER).with_default(&[0.0f32]);
            /// The numbers on the right.
            port GenericPort::implementing("b", NUMBER).with_default(&[0.0f32]);
            /// What is done with each pair.
            port GenericPort::exact::<u32>("operation").choices(MathOperation::CHOICES);
        }
        outputs {
            /// What came out, as many as the longer list has: a single number of
            /// two single ones.
            port GenericPort::implementing("values", NUMBER);
        }
    }
}

/// [`MATH`] of lists of numbers.
pub static MATH_VALUES: NodeDef = NodeDef {
    id: "value.math<f32>",
    version: 2,
    inputs: &MATH.inputs_of::<3>(&[f32::INFO, f32::INFO]),
    outputs: &[PortDecl::new::<f32>("values").follows(&[0, 1])],
    cpu: math,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: wgsl!(
            MATH_WGSL,
            "
fn math(index: u32) -> f32 {
    let a = in_a(min(index, in_a_len() - 1u));
    let b = in_b(min(index, in_b_len() - 1u));
    return value_math(a, b, in_operation(0u));
}
"
        ),
        outputs: &[GpuOutput {
            entry: "math",
            len: |inputs| paired(&[inputs.len(0), inputs.len(1)]),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || vec![words(&[1.0f32, 2.0, 3.0]), words(&[0.5f32]), vec![0]],
            || vec![words(&[1.0f32, -2.0]), words(&[4.0f32, 8.0, 16.0]), vec![1]],
            || vec![words(&[1.5f32]), words(&[2.0f32, -3.0]), vec![2]],
            || vec![words(&[3.0f32, 9.0]), words(&[2.0f32, 4.0]), vec![3]],
            || vec![words(&[3.0f32, -9.0]), words(&[2.0f32]), vec![4]],
            || vec![words(&[3.0f32, -9.0]), words(&[2.0f32]), vec![5]],
            || vec![Vec::new(), words(&[2.0f32]), vec![0]],
            || {
                vec![
                    words(&[2.0f32, 0.0, -3.0]),
                    words(&[1.5f32, 0.0, 2.0]),
                    vec![6],
                ]
            },
            || {
                vec![
                    words(&[5.5f32, -5.5, 5.5]),
                    words(&[2.0f32, 2.0, 0.0]),
                    vec![7],
                ]
            },
            || {
                vec![
                    words(&[5.5f32, -5.5, 5.5]),
                    words(&[2.0f32, 2.0, 0.0]),
                    vec![8],
                ]
            },
            || vec![words(&[3.0f32, -9.0]), words(&[0.0f32]), vec![9]],
            || vec![words(&[30.0f32, -90.0, 200.0]), words(&[2.0f32]), vec![10]],
            || vec![words(&[30.0f32, -90.0, 200.0]), words(&[2.0f32]), vec![11]],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`MATH`] of numbers per pixel.
pub static MATH_PIXELS: NodeDef = NodeDef {
    id: "value.math<shaded<f32>>",
    version: 2,
    inputs: &MATH.inputs_of::<3>(&[NUMBER_PIXELS, NUMBER_PIXELS]),
    outputs: &[PortDecl::of("values", NUMBER_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

fn math(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (a, b) = (inputs.get::<f32>(0), inputs.get::<f32>(1));
    let operation = MathOperation::from_choice(inputs.choice(2));
    let values: Vec<f32> = (0..paired(&[a.len(), b.len()]))
        .map(|index| operation.of(at(a, index), at(b, index)))
        .collect();
    outputs.set(0, &values);
}

generic_node! {
    /// Vectors made of their `x`, `y` and `z`, element by element. A shorter list
    /// repeats its last number. Of numbers per pixel, a vector per pixel.
    pub static COMBINE_XYZ = "value.combine_xyz" {
        label: "Combine XYZ",
        category: "Value",
        inputs {
            /// How far along `x`.
            port GenericPort::implementing("x", NUMBER).with_default(&[0.0f32]);
            /// How far along `y`, which is up.
            port GenericPort::implementing("y", NUMBER).with_default(&[0.0f32]);
            /// How far along `z`.
            port GenericPort::implementing("z", NUMBER).with_default(&[0.0f32]);
        }
        outputs {
            /// The vectors, as many as the longest list has: a single vector of
            /// single numbers.
            port GenericPort::implementing("vectors", VECTOR);
        }
    }
}

/// [`COMBINE_XYZ`] of lists of numbers.
pub static COMBINE_XYZ_VALUES: NodeDef = NodeDef {
    id: "value.combine_xyz<f32>",
    version: 1,
    inputs: &COMBINE_XYZ.inputs_of::<3>(&[f32::INFO, f32::INFO, f32::INFO]),
    outputs: &[PortDecl::new::<Vec3>("vectors").follows(&[0, 1, 2])],
    cpu: combine_xyz,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: "
fn combine(index: u32) -> vec3<f32> {
    return vec3<f32>(
        in_x(min(index, in_x_len() - 1u)),
        in_y(min(index, in_y_len() - 1u)),
        in_z(min(index, in_z_len() - 1u)),
    );
}
",
        outputs: &[GpuOutput {
            entry: "combine",
            len: |inputs| paired(&[inputs.len(0), inputs.len(1), inputs.len(2)]),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || {
                vec![
                    words(&[1.0f32, 2.0, 3.0]),
                    words(&[0.5f32]),
                    words(&[-1.0f32, -2.0]),
                ]
            },
            || vec![words(&[1.0f32]), Vec::new(), words(&[2.0f32])],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`COMBINE_XYZ`] of numbers per pixel.
pub static COMBINE_XYZ_PIXELS: NodeDef = NodeDef {
    id: "value.combine_xyz<shaded<f32>>",
    version: 1,
    inputs: &COMBINE_XYZ.inputs_of::<3>(&[NUMBER_PIXELS, NUMBER_PIXELS, NUMBER_PIXELS]),
    outputs: &[PortDecl::of("vectors", VECTOR_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

const COMBINE_XYZ_WGSL: &str = "
fn value_combine_xyz(x: f32, y: f32, z: f32) -> vec3<f32> {
    return vec3<f32>(x, y, z);
}
";

fn combine_xyz(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (x, y, z) = (
        inputs.get::<f32>(0),
        inputs.get::<f32>(1),
        inputs.get::<f32>(2),
    );
    let vectors: Vec<Vec3> = (0..paired(&[x.len(), y.len(), z.len()]))
        .map(|index| Vec3::new(at(x, index), at(y, index), at(z, index)))
        .collect();
    outputs.set(0, &vectors);
}

generic_node! {
    /// The `x`, `y` and `z` of vectors, each as numbers. Of a vector per pixel,
    /// like the position of a surface, a number per pixel each: its height is
    /// `y`.
    pub static SEPARATE_XYZ = "value.separate_xyz" {
        label: "Separate XYZ",
        category: "Value",
        inputs {
            /// The vectors.
            port GenericPort::implementing("vectors", VECTOR).required();
        }
        outputs {
            /// How far along `x` each is.
            port GenericPort::implementing("x", NUMBER);
            /// How far along `y`, which is up.
            port GenericPort::implementing("y", NUMBER);
            /// How far along `z`.
            port GenericPort::implementing("z", NUMBER);
        }
    }
}

/// [`SEPARATE_XYZ`] of lists of vectors.
pub static SEPARATE_XYZ_VALUES: NodeDef = NodeDef {
    id: "value.separate_xyz<vec3>",
    version: 1,
    inputs: &SEPARATE_XYZ.inputs_of::<1>(&[Vec3::INFO]),
    outputs: &[
        PortDecl::new::<f32>("x").follows(&[0]),
        PortDecl::new::<f32>("y").follows(&[0]),
        PortDecl::new::<f32>("z").follows(&[0]),
    ],
    cpu: separate_xyz,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: "
fn separate_x(index: u32) -> f32 { return in_vectors(index).x; }
fn separate_y(index: u32) -> f32 { return in_vectors(index).y; }
fn separate_z(index: u32) -> f32 { return in_vectors(index).z; }
",
        outputs: &[
            GpuOutput {
                entry: "separate_x",
                len: |inputs| inputs.len(0),
                words: None,
            },
            GpuOutput {
                entry: "separate_y",
                len: |inputs| inputs.len(0),
                words: None,
            },
            GpuOutput {
                entry: "separate_z",
                len: |inputs| inputs.len(0),
                words: None,
            },
        ],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[|| {
            vec![words(&[
                Vec3::new(1.0, 2.0, 3.0),
                Vec3::new(-4.0, 5.5, 0.0),
            ])]
        }],
        work: cost::write,
        stages: &[],
    }],
};

/// [`SEPARATE_XYZ`] of vectors per pixel: a vector, whose fields are the
/// outputs.
pub static SEPARATE_XYZ_PIXELS: NodeDef = NodeDef {
    id: "value.separate_xyz<shaded<vec3>>",
    version: 1,
    inputs: &SEPARATE_XYZ.inputs_of::<1>(&[VECTOR_PIXELS]),
    outputs: &[
        PortDecl::of("x", NUMBER_PIXELS),
        PortDecl::of("y", NUMBER_PIXELS),
        PortDecl::of("z", NUMBER_PIXELS),
    ],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

const SEPARATE_XYZ_WGSL: &str = "
fn value_separate_xyz(vectors: vec3<f32>) -> vec3<f32> {
    return vectors;
}
";

fn separate_xyz(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let vectors = inputs.get::<Vec3>(0);
    for (output, axis) in [0, 1, 2].into_iter().enumerate() {
        let values: Vec<f32> = vectors.iter().map(|vector| vector[axis]).collect();
        outputs.set(output, &values);
    }
}

generic_node! {
    /// Vectors between `a` and `b`, element by element: `a` where the factor is
    /// `0`, `b` where it is `1`. A shorter list repeats its last element. With a
    /// factor per pixel, like a Noise, it blends two colors over a surface.
    pub static MIX = "value.mix" {
        label: "Mix",
        category: "Value",
        inputs {
            /// How far from `a` towards `b`.
            port GenericPort::implementing("factor", NUMBER).with_default(&[0.5f32]) => Fraction;
            /// What a factor of `0` gives.
            port GenericPort::implementing("a", VECTOR).with_default(&[Vec3::ZERO]);
            /// What a factor of `1` gives.
            port GenericPort::implementing("b", VECTOR).with_default(&[Vec3::ONE]);
        }
        outputs {
            /// The vectors in between, as many as the longest list has.
            port GenericPort::implementing("vectors", VECTOR);
        }
    }
}

/// [`MIX`] of lists.
pub static MIX_VALUES: NodeDef = NodeDef {
    id: "value.mix<f32>",
    version: 1,
    inputs: &MIX.inputs_of::<3>(&[f32::INFO, Vec3::INFO, Vec3::INFO]),
    outputs: &[PortDecl::new::<Vec3>("vectors").follows(&[0, 1, 2])],
    cpu: mix,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: concat!(
            mix_wgsl!(),
            "
fn mix_vectors(index: u32) -> vec3<f32> {
    return value_mix(
        in_factor(min(index, in_factor_len() - 1u)),
        in_a(min(index, in_a_len() - 1u)),
        in_b(min(index, in_b_len() - 1u)),
    );
}
"
        ),
        outputs: &[GpuOutput {
            entry: "mix_vectors",
            len: |inputs| paired(&[inputs.len(0), inputs.len(1), inputs.len(2)]),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || {
                vec![
                    words(&[0.0f32, 0.25, 1.0, 2.0]),
                    words(&[Vec3::new(1.0, 2.0, 3.0)]),
                    words(&[Vec3::new(-1.0, 0.0, 7.0), Vec3::ONE]),
                ]
            },
            || vec![Vec::new(), words(&[Vec3::ONE]), words(&[Vec3::ZERO])],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`MIX`] with anything per pixel.
pub static MIX_PIXELS: NodeDef = NodeDef {
    id: "value.mix<shaded<f32>>",
    version: 1,
    inputs: &MIX.inputs_of::<3>(&[NUMBER_PIXELS, VECTOR_PIXELS, VECTOR_PIXELS]),
    outputs: &[PortDecl::of("vectors", VECTOR_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

fn mix(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (factor, a, b) = (
        inputs.get::<f32>(0),
        inputs.get::<Vec3>(1),
        inputs.get::<Vec3>(2),
    );
    let vectors: Vec<Vec3> = (0..paired(&[factor.len(), a.len(), b.len()]))
        .map(|index| {
            let t = at(factor, index);
            at(a, index) * (1.0 - t) + at(b, index) * t
        })
        .collect();
    outputs.set(0, &vectors);
}

generic_node! {
    /// The nearest whole number, and `0` for anything below.
    ///
    /// A number linked to a port which takes a whole number, like a count or
    /// a seed, goes through this on its own.
    pub static TO_WHOLE = "value.to_whole" {
        label: "To Whole Number",
        category: "Value",
        inputs {
            /// The numbers.
            port GenericPort::exact::<f32>("values").required();
        }
        outputs {
            /// Each of them rounded.
            port GenericPort::exact::<u32>("whole");
        }
    }
}

/// The only variant of [`TO_WHOLE`]. It only runs on the CPU, which is
/// what reads counts and seeds.
static TO_WHOLE_F32: NodeDef = NodeDef {
    id: "value.to_whole<f32>",
    version: 1,
    inputs: &[PortDecl::new::<f32>("values").required()],
    outputs: &[PortDecl::new::<u32>("whole").follows(&[0])],
    cpu: |inputs, outputs| {
        let values = inputs.get::<f32>(0);
        // A cast stops at 0 and at the largest there is.
        let whole: Vec<u32> = values.iter().map(|value| value.round() as u32).collect();
        outputs.set(0, &whole);
    },
    bounds: None,
    gpu: &[],
};

generic_node! {
    /// Whole numbers where any number is taken.
    ///
    /// A whole number linked to a port which takes a number goes through this
    /// on its own.
    pub static TO_NUMBER = "value.to_number" {
        label: "To Number",
        category: "Value",
        inputs {
            /// The whole numbers.
            port GenericPort::exact::<u32>("whole").required();
        }
        outputs {
            /// The same numbers.
            port GenericPort::exact::<f32>("values");
        }
    }
}

/// The only variant of [`TO_NUMBER`].
static TO_NUMBER_U32: NodeDef = NodeDef {
    id: "value.to_number<u32>",
    version: 1,
    inputs: &[PortDecl::new::<u32>("whole").required()],
    outputs: &[PortDecl::new::<f32>("values").follows(&[0])],
    cpu: |inputs, outputs| {
        let values: Vec<f32> = inputs
            .get::<u32>(0)
            .iter()
            .map(|whole| *whole as f32)
            .collect();
        outputs.set(0, &values);
    },
    bounds: None,
    gpu: &[],
};

fn words<T: bytemuck::Pod>(values: &[T]) -> Vec<u32> {
    bytemuck::cast_slice(values).to_vec()
}

describe_type! {
    /// A number with a fraction, like `0.5` or `-3`.
    f32 { label: "Number", kind: Number }
}

describe_type! {
    /// A whole number, never below `0`, like a count or an index.
    u32 { label: "Whole number", kind: Number, note: "whole" }
}

describe_type! {
    /// Two numbers `x` and `y`: a place on a surface or in a plane.
    glam::Vec2 { label: "2D vector", kind: Vector, note: "2D" }
}

describe_type! {
    /// Three numbers `x`, `y` and `z`: a point or a direction in space.
    Vec3 { label: "Vector", kind: Vector }
}

/// A function of a library, which the variant per pixel calls.
const fn call(
    name: &'static str,
    library: &'static [&'static str],
    fineness: FinenessOf,
    cost: CostOf,
) -> ShaderOp {
    ShaderOp::Function {
        name,
        library,
        inputs: &[],
        fineness,
        cost,
    }
}

/// `rate` scaled by `by`: `0` where either is, whatever the other is,
/// and unknown where `by` is.
fn times(rate: f32, by: Option<f32>) -> f32 {
    match by {
        _ if rate == 0.0 => 0.0,
        Some(0.0) => 0.0,
        Some(by) => rate * by.abs(),
        None => f32::INFINITY,
    }
}

/// How fine what Math gives is: sums are as fast as both, products as
/// fast as one times the size of the other, and a quotient is only known
/// by a known number. What both of its numbers repeat after, it repeats
/// after too; sums and products by known numbers keep a step of the
/// coordinate.
fn math_fineness(args: &[Fineness]) -> Fineness {
    let [a, b, operation] = args else {
        return Fineness::UNKNOWN;
    };
    let Known::Choice(operation) = operation.known else {
        return Fineness::UNKNOWN;
    };
    let (x, y) = (a.value().map(|v| v.x), b.value().map(|v| v.x));
    let fold = |f: fn(f32, f32) -> f32| match (x, y) {
        (Some(x), Some(y)) => Known::Value(Vec3::new(f(x, y), 0.0, 0.0)),
        _ => Known::No,
    };
    let texels = a.texels.max(b.texels);
    let period = Fineness::common_period(a.period, b.period);
    let sum = |known| Fineness {
        rate: a.rate + b.rate,
        texels,
        known,
        period,
        step: Fineness::common_step(a.step, b.step),
    };
    let bent = |known| Fineness {
        rate: a.rate.max(b.rate),
        texels,
        known,
        period,
        step: if a.step == 0.0 && b.step == 0.0 {
            0.0
        } else {
            f32::INFINITY
        },
    };
    let operation = MathOperation::from_choice(operation as usize);
    match operation {
        MathOperation::Add => sum(fold(|x, y| x + y)),
        MathOperation::Subtract => sum(fold(|x, y| x - y)),
        MathOperation::Multiply => Fineness {
            rate: times(a.rate, y) + times(b.rate, x),
            // Where both change, their patterns beat against each other.
            texels: if x.is_some() || y.is_some() {
                texels
            } else {
                a.texels + b.texels
            },
            known: fold(|x, y| x * y),
            period,
            step: Fineness::common_step(times(a.step, y), times(b.step, x)),
        },
        MathOperation::Divide => match y {
            Some(y) if y != 0.0 => Fineness {
                rate: a.rate / y.abs(),
                texels: a.texels,
                known: fold(|x, y| x / y),
                period: a.period,
                step: a.step / y.abs(),
            },
            _ => Fineness::UNKNOWN,
        },
        MathOperation::Minimum => bent(fold(f32::min)),
        MathOperation::Maximum => bent(fold(f32::max)),
        MathOperation::Absolute => bent(match x {
            Some(x) => Known::Value(Vec3::new(x.abs(), 0.0, 0.0)),
            None => Known::No,
        }),
        // These bend or jump, how finely depends on what they are given.
        MathOperation::Power
        | MathOperation::Modulo
        | MathOperation::Snap
        | MathOperation::Sine
        | MathOperation::Cosine => match (x, y) {
            (Some(x), Some(y)) => {
                Fineness::single(Known::Value(Vec3::new(operation.of(x, y), 0.0, 0.0)))
            }
            _ => Fineness::UNKNOWN,
        },
    }
}

/// What Math takes for each pixel.
fn math_cost(args: &[Fineness]) -> PixelWork {
    let Some(Known::Choice(operation)) = args.get(2).map(|operation| operation.known) else {
        return cheap(args);
    };
    PixelWork::instructions(match MathOperation::from_choice(operation as usize) {
        MathOperation::Add
        | MathOperation::Subtract
        | MathOperation::Multiply
        | MathOperation::Minimum
        | MathOperation::Maximum
        | MathOperation::Absolute => 1,
        MathOperation::Divide | MathOperation::Modulo | MathOperation::Snap => 6,
        // These run on a unit which is four times slower.
        MathOperation::Power | MathOperation::Sine | MathOperation::Cosine => 12,
    })
}

/// What a function takes which only puts numbers in other places.
fn free(_: &[Fineness]) -> PixelWork {
    PixelWork::NONE
}

/// How fine what Combine XYZ gives is: as fast as its three numbers
/// together.
fn combine_xyz_fineness(args: &[Fineness]) -> Fineness {
    let [x, y, z] = args else {
        return Fineness::UNKNOWN;
    };
    let known = match (x.value(), y.value(), z.value()) {
        (Some(x), Some(y), Some(z)) => Known::Value(Vec3::new(x.x, y.x, z.x)),
        _ => Known::No,
    };
    Fineness {
        rate: Vec3::new(x.rate, y.rate, z.rate).length(),
        texels: x.texels.max(y.texels).max(z.texels),
        known,
        period: Fineness::common_period(Fineness::common_period(x.period, y.period), z.period),
        step: Fineness::common_step(Fineness::common_step(x.step, y.step), z.step),
    }
}

/// How fine what Separate XYZ gives is: no number of a vector changes
/// faster than the vector, or repeats after anything else.
fn separate_xyz_fineness(args: &[Fineness]) -> Fineness {
    let [vectors] = args else {
        return Fineness::UNKNOWN;
    };
    *vectors
}

/// How fine what Mix gives is: `a + (b - a) * factor`.
fn mix_fineness(args: &[Fineness]) -> Fineness {
    let [factor, a, b] = args else {
        return Fineness::UNKNOWN;
    };
    let f = factor.value().map(|v| v.x);
    let apart = a.value().zip(b.value()).map(|(a, b)| (b - a).length());
    let rate = match f {
        Some(f) => times(a.rate, Some(1.0 - f)) + times(b.rate, Some(f)),
        None => a.rate + b.rate + times(factor.rate, apart),
    };
    let texels = if f.is_some() || apart.is_some() {
        factor.texels.max(a.texels).max(b.texels)
    } else {
        factor.texels + a.texels.max(b.texels)
    };
    let known = match (f, a.value(), b.value()) {
        (Some(f), Some(a), Some(b)) => Known::Value(a * (1.0 - f) + b * f),
        _ => Known::No,
    };
    let step = match f {
        Some(f) => Fineness::common_step(times(a.step, Some(1.0 - f)), times(b.step, Some(f))),
        None if factor.step == 0.0 => 0.0,
        None => f32::INFINITY,
    };
    Fineness {
        rate,
        texels,
        known,
        period: Fineness::common_period(Fineness::common_period(factor.period, a.period), b.period),
        step,
    }
}

pub fn register(registry: &mut NodeRegistry) {
    registry.register(&F32);
    registry.register_variant(&TO_WHOLE, &TO_WHOLE_F32);
    registry.add_conversion(&TO_WHOLE);
    registry.hide(TO_WHOLE.id);
    registry.register_variant(&TO_NUMBER, &TO_NUMBER_U32);
    registry.add_conversion(&TO_NUMBER);
    registry.hide(TO_NUMBER.id);
    registry.register(&VEC3);
    let variants: [(
        &'static GenericNode,
        &'static NodeDef,
        &'static NodeDef,
        ShaderOp,
    ); 8] = [
        (
            &MATH,
            &MATH_VALUES,
            &MATH_PIXELS,
            call("value_math", &[MATH_WGSL], math_fineness, math_cost),
        ),
        (
            &COMBINE_XYZ,
            &COMBINE_XYZ_VALUES,
            &COMBINE_XYZ_PIXELS,
            call(
                "value_combine_xyz",
                &[COMBINE_XYZ_WGSL],
                combine_xyz_fineness,
                free,
            ),
        ),
        (
            &SEPARATE_XYZ,
            &SEPARATE_XYZ_VALUES,
            &SEPARATE_XYZ_PIXELS,
            call(
                "value_separate_xyz",
                &[SEPARATE_XYZ_WGSL],
                separate_xyz_fineness,
                free,
            ),
        ),
        (
            &MIX,
            &MIX_VALUES,
            &MIX_PIXELS,
            call("value_mix", &[MIX_WGSL], mix_fineness, cheap),
        ),
        (
            &noise::NOISE,
            &noise::NOISE_VALUES,
            &noise::NOISE_PIXELS,
            call(
                "noise_pixels",
                &[noise::NOISE_WGSL, noise::NOISE_PIXELS_WGSL],
                noise::noise_fineness,
                noise::noise_cost,
            ),
        ),
        (
            &range::MAP_RANGE,
            &range::MAP_RANGE_VALUES,
            &range::MAP_RANGE_PIXELS,
            call(
                "value_map_range",
                &[range::MAP_RANGE_WGSL],
                range::map_range_fineness,
                cheap,
            ),
        ),
        (
            &vector::VECTOR_MATH,
            &vector::VECTOR_MATH_VALUES,
            &vector::VECTOR_MATH_PIXELS,
            call(
                "value_vector_math",
                &[vector::VECTOR_MATH_WGSL],
                vector::vector_math_fineness,
                cheap,
            ),
        ),
        (
            &vector::DISTANCE,
            &vector::DISTANCE_VALUES,
            &vector::DISTANCE_PIXELS,
            call(
                "value_distance",
                &[vector::DISTANCE_WGSL],
                vector::distance_fineness,
                cheap,
            ),
        ),
    ];
    registry.register(&random::RANDOM);
    for (generic, values, pixels, op) in variants {
        registry.register_variant(generic, values);
        registry.register_variant(generic, pixels);
        registry.register_shader(pixels, op);
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_core::{engine::Engine, program::ProgramBuilder};

    use super::*;

    fn number(x: f32) -> Fineness {
        Fineness::single(Known::Value(Vec3::new(x, 0.0, 0.0)))
    }

    #[test]
    fn an_operation_is_the_choice_of_its_number() {
        use MathOperation::*;
        let named = [
            (Add, "add", 8.0),
            (Subtract, "subtract", 4.0),
            (Multiply, "multiply", 12.0),
            (Divide, "divide", 3.0),
            (Minimum, "minimum", 2.0),
            (Maximum, "maximum", 6.0),
            (Power, "power", 36.0),
            (Modulo, "modulo", 0.0),
            (Snap, "snap", 6.0),
            (Absolute, "absolute", 6.0),
            (Sine, "sine", 2.0 * 6.0f32.to_radians().sin()),
            (Cosine, "cosine", 2.0 * 6.0f32.to_radians().cos()),
        ];
        assert_eq!(MathOperation::CHOICES.len(), named.len());
        for (operation, name, result) in named {
            assert_eq!(MathOperation::CHOICES[operation as usize], name);
            assert_eq!(MathOperation::from_choice(operation as usize), operation);
            assert_eq!(operation.of(6.0, 2.0), result, "{name}");
        }
    }

    /// Where a formula has no answer the result is still a number, so one
    /// `0` in a list does not take a reference away. Patterns made by Modulo and
    /// Snap go on below `0` without a mirror there.
    #[test]
    fn math_has_an_answer_for_zero_and_below() {
        use MathOperation::*;
        assert_eq!(Modulo.of(-0.5, 2.0), 1.5);
        assert_eq!(Snap.of(-0.5, 2.0), -2.0);
        for operation in [Power, Modulo, Snap] {
            for (a, b) in [(-2.0, 0.5), (0.0, 0.0), (3.0, 0.0), (-3.0, 0.0)] {
                assert!(operation.of(a, b).is_finite(), "{operation:?} {a} {b}");
            }
        }
    }

    /// A point scaled by Math before Noise reads it makes the noise as
    /// fine as scaling the noise would; added to itself as fine as
    /// doubling it. A quotient by a number it does not know, or by `0`,
    /// it cannot tell.
    #[test]
    fn math_on_the_point_makes_noise_as_fine_as_it_does() {
        let uv = Fineness::COORDINATE;
        let noise = |point: Fineness, scale: f32| {
            noise::noise_fineness(&[point, number(scale), number(2.0), number(0.5), number(0.0)])
                .texels
        };
        let choice = |operation: u32| Fineness::single(Known::Choice(operation));
        let u = separate_xyz_fineness(&[uv]);
        let (add, multiply, divide) = (choice(0), choice(2), choice(3));
        let scaled = math_fineness(&[u, number(3.0), multiply]);
        assert_eq!(noise(scaled, 5.0), noise(u, 15.0));
        let flipped = math_fineness(&[number(-3.0), u, multiply]);
        assert_eq!(noise(flipped, 5.0), noise(u, 15.0));
        let doubled = math_fineness(&[u, u, add]);
        assert_eq!(noise(doubled, 5.0), noise(u, 10.0));
        let halved = math_fineness(&[u, number(2.0), divide]);
        assert_eq!(noise(halved, 5.0), noise(u, 2.5));
        // Numbers it knows are worked out, so a scale made of them too.
        let ten = math_fineness(&[number(2.0), number(5.0), multiply]);
        assert_eq!(ten.value(), Some(Vec3::new(10.0, 0.0, 0.0)));
        for unknown in [
            math_fineness(&[u, Fineness::single(Known::No), divide]),
            math_fineness(&[u, number(0.0), divide]),
            math_fineness(&[u, u, multiply]),
        ] {
            assert!(noise(unknown, 5.0).is_infinite());
        }
        // A vector of three points moves as fast as all of them.
        let point = combine_xyz_fineness(&[scaled, scaled, number(1.0)]);
        assert_eq!(noise(point, 1.0), noise(u, 3.0 * std::f32::consts::SQRT_2));
        // Mixing two colours by noise is as fine as the noise.
        let red = Fineness::single(Known::Value(Vec3::X));
        let pattern =
            noise::noise_fineness(&[uv, number(5.0), number(2.0), number(0.5), number(0.0)]);
        let mixed = mix_fineness(&[pattern, red, Fineness::single(Known::Value(Vec3::Y))]);
        assert_eq!(mixed.texels, pattern.texels);
    }

    fn math_of(a: &[f32], b: &[f32], operation: u32) -> Vec<f32> {
        let mut b_ = ProgramBuilder::new("math");
        let (a, b, operation) = (b_.constant(a), b_.constant(b), b_.constant(&[operation]));
        let values = b_.node(&MATH_VALUES, &[a, b, operation]).unwrap()[0];
        b_.output("values", values);
        let mut engine = Engine::default();
        let id = engine.add_program(b_.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        engine.read::<f32>(&instance, "values").unwrap().to_vec()
    }

    #[test]
    fn math_works_element_by_element() {
        assert_eq!(math_of(&[1.0, 2.0, 3.0], &[10.0], 0), [11.0, 12.0, 13.0]);
        assert_eq!(math_of(&[1.0], &[10.0, 20.0], 1), [-9.0, -19.0]);
        assert_eq!(math_of(&[2.0, 3.0], &[4.0, 5.0], 2), [8.0, 15.0]);
        assert_eq!(math_of(&[9.0], &[3.0], 3), [3.0]);
        assert_eq!(math_of(&[1.0, 5.0], &[3.0], 4), [1.0, 3.0]);
        assert_eq!(math_of(&[1.0, 5.0], &[3.0], 5), [3.0, 5.0]);
        // Past the last operation is the last one, and nothing gives nothing.
        assert_eq!(math_of(&[0.0, 180.0], &[3.0], 99), [3.0, -3.0]);
        assert!(math_of(&[], &[3.0], 0).is_empty());
    }

    #[test]
    fn vectors_are_made_of_their_parts() {
        let mut b = ProgramBuilder::new("xyz");
        let (x, y, z) = (
            b.constant(&[1.0f32, 2.0]),
            b.constant(&[5.0f32]),
            b.constant(&[-1.0f32, -2.0, -3.0]),
        );
        let vectors = b.node(&COMBINE_XYZ_VALUES, &[x, y, z]).unwrap()[0];
        b.output("vectors", vectors);
        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        assert_eq!(
            engine.read::<Vec3>(&instance, "vectors").unwrap(),
            [
                Vec3::new(1.0, 5.0, -1.0),
                Vec3::new(2.0, 5.0, -2.0),
                Vec3::new(2.0, 5.0, -3.0)
            ]
        );
    }
}
