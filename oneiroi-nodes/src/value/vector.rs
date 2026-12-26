//! Math on vectors as a whole.

use glam::Vec3;
use oneiroi_core::{
    cost,
    material::{Fineness, Known},
    node::{DeviceCaps, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, Outputs, PortDecl},
    types::DataType,
    wgsl, wgsl_words,
};

use super::{NUMBER, NUMBER_PIXELS, VECTOR, VECTOR_PIXELS, at, paired, per_pixel, words};

/// What [`VECTOR_MATH`] does with each pair, its `operation` input as a
/// choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorOperation {
    Add = 0,
    Subtract = 1,
    Multiply = 2,
    Divide = 3,
    Minimum = 4,
    Maximum = 5,
    /// The direction at right angles to both.
    Cross = 6,
    /// `a` made one long, or zero where it has no direction.
    Normalize = 7,
}

impl VectorOperation {
    pub const CHOICES: &[&str] = &[
        "add",
        "subtract",
        "multiply",
        "divide",
        "minimum",
        "maximum",
        "cross",
        "normalize",
    ];

    const WGSL: &str = wgsl_words!(VectorOperation {
        Add,
        Subtract,
        Multiply,
        Divide,
        Minimum,
        Maximum,
        Cross,
        Normalize,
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
            6 => Self::Cross,
            _ => Self::Normalize,
        }
    }

    pub fn of(self, a: Vec3, b: Vec3) -> Vec3 {
        match self {
            Self::Add => a + b,
            Self::Subtract => a - b,
            Self::Multiply => a * b,
            Self::Divide => a / b,
            Self::Minimum => a.min(b),
            Self::Maximum => a.max(b),
            Self::Cross => a.cross(b),
            Self::Normalize => match a.length() {
                length if length > 0.0 => a / length,
                _ => Vec3::ZERO,
            },
        }
    }
}

/// What both variants of [`VECTOR_MATH`] compute of a pair, the same as
/// [`VectorOperation::of`].
pub(super) const VECTOR_MATH_WGSL: &str = wgsl!(
    VectorOperation::WGSL,
    "
fn value_vector_math(a: vec3<f32>, b: vec3<f32>, operation: u32) -> vec3<f32> {
    switch (operation) {
        case VectorOperation_Add: { return a + b; }
        case VectorOperation_Subtract: { return a - b; }
        case VectorOperation_Multiply: { return a * b; }
        case VectorOperation_Divide: { return a / b; }
        case VectorOperation_Minimum: { return min(a, b); }
        case VectorOperation_Maximum: { return max(a, b); }
        case VectorOperation_Cross: { return cross(a, b); }
        default: {
            let size = length(a);
            if (size > 0.0) {
                return a / size;
            }
            return vec3<f32>(0.0);
        }
    }
}
"
);

generic_node! {
    /// Vectors worked out of two lists of them, element by element. The
    /// shorter list repeats its last vector.
    ///
    /// Add moves points, Multiply stretches them along each axis, Cross gives
    /// the direction at right angles to both, and Normalize makes `a` one
    /// long. Of vectors per pixel, a vector for every pixel.
    pub static VECTOR_MATH = "value.vector_math" {
        label: "Vector Math",
        category: "Value",
        inputs {
            /// The vectors on the left.
            port GenericPort::implementing("a", VECTOR).with_default(&[Vec3::ZERO]);
            /// The vectors on the right.
            port GenericPort::implementing("b", VECTOR).with_default(&[Vec3::ZERO]);
            /// What is done with each pair.
            port GenericPort::exact::<u32>("operation").choices(VectorOperation::CHOICES);
        }
        outputs {
            /// What came out, as many as the longer list has.
            port GenericPort::implementing("vectors", VECTOR);
        }
    }
}

fn example(operation: VectorOperation) -> Vec<Vec<u32>> {
    vec![
        words(&[
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(-4.0, 0.5, 2.0),
            Vec3::ZERO,
        ]),
        words(&[Vec3::new(2.0, -1.0, 4.0), Vec3::new(1.0, 1.0, 8.0)]),
        vec![operation as u32],
    ]
}

/// [`VECTOR_MATH`] of lists of vectors.
pub static VECTOR_MATH_VALUES: NodeDef = NodeDef {
    id: "value.vector_math<vec3>",
    version: 1,
    inputs: &VECTOR_MATH.inputs_of::<3>(&[Vec3::INFO, Vec3::INFO]),
    outputs: &[PortDecl::new::<Vec3>("vectors").follows(&[0, 1])],
    cpu: vector_math,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: wgsl!(
            VECTOR_MATH_WGSL,
            "
fn vector_math(index: u32) -> vec3<f32> {
    let a = in_a(min(index, in_a_len() - 1u));
    let b = in_b(min(index, in_b_len() - 1u));
    return value_vector_math(a, b, in_operation(0u));
}
"
        ),
        outputs: &[GpuOutput {
            entry: "vector_math",
            len: |inputs| paired(&[inputs.len(0), inputs.len(1)]),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || example(VectorOperation::Add),
            || example(VectorOperation::Subtract),
            || example(VectorOperation::Multiply),
            || example(VectorOperation::Divide),
            || example(VectorOperation::Minimum),
            || example(VectorOperation::Maximum),
            || example(VectorOperation::Cross),
            || example(VectorOperation::Normalize),
            || vec![Vec::new(), words(&[Vec3::ONE]), vec![0]],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`VECTOR_MATH`] of vectors per pixel.
pub static VECTOR_MATH_PIXELS: NodeDef = NodeDef {
    id: "value.vector_math<shaded<vec3>>",
    version: 1,
    inputs: &VECTOR_MATH.inputs_of::<3>(&[VECTOR_PIXELS, VECTOR_PIXELS]),
    outputs: &[PortDecl::of("vectors", VECTOR_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

fn vector_math(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (a, b) = (inputs.get::<Vec3>(0), inputs.get::<Vec3>(1));
    let operation = VectorOperation::from_choice(inputs.choice(2));
    let vectors: Vec<Vec3> = (0..paired(&[a.len(), b.len()]))
        .map(|index| operation.of(at(a, index), at(b, index)))
        .collect();
    outputs.set(0, &vectors);
}

/// How fine what Vector Math gives is: moving keeps it, scaling by a known
/// vector makes it as much finer as its largest number. Everything else
/// bends it.
pub(super) fn vector_math_fineness(args: &[Fineness]) -> Fineness {
    let [a, b, operation] = args else {
        return Fineness::UNKNOWN;
    };
    let Known::Choice(operation) = operation.known else {
        return Fineness::UNKNOWN;
    };
    let operation = VectorOperation::from_choice(operation as usize);
    let (x, y) = (a.value(), b.value());
    if let (Some(x), Some(y)) = (x, y) {
        return Fineness::single(Known::Value(operation.of(x, y)));
    }
    let scaled = |value: &Fineness, by: Vec3| {
        let rate = super::times(value.rate, Some(by.abs().max_element()));
        Fineness {
            rate,
            texels: value.texels,
            known: Known::No,
            period: value.period,
            // Only the same scale along every axis keeps whole steps.
            step: match by.x == by.y && by.y == by.z {
                true => super::times(value.step, Some(by.x)),
                false if value.step == 0.0 => 0.0,
                false => f32::INFINITY,
            },
        }
    };
    match (operation, x, y) {
        (VectorOperation::Add | VectorOperation::Subtract, _, _) => Fineness {
            rate: a.rate + b.rate,
            texels: a.texels.max(b.texels),
            known: Known::No,
            period: Fineness::common_period(a.period, b.period),
            step: Fineness::common_step(a.step, b.step),
        },
        (VectorOperation::Multiply, _, Some(by)) => scaled(a, by),
        (VectorOperation::Multiply, Some(by), _) => scaled(b, by),
        (VectorOperation::Divide, _, Some(by)) if by.cmpne(Vec3::ZERO).all() => {
            scaled(a, by.recip())
        }
        (
            VectorOperation::Multiply
            | VectorOperation::Divide
            | VectorOperation::Minimum
            | VectorOperation::Maximum
            | VectorOperation::Cross
            | VectorOperation::Normalize,
            _,
            _,
        ) => Fineness::UNKNOWN,
    }
}

/// What both variants of [`DISTANCE`] compute.
pub(super) const DISTANCE_WGSL: &str = "
fn value_distance(a: vec3<f32>, b: vec3<f32>) -> f32 {
    return distance(a, b);
}
";

generic_node! {
    /// How far points are from others, element by element: from `b`, or from
    /// the origin where nothing is given for it. The shorter list repeats its
    /// last point.
    ///
    /// With a Map Range behind it, things change around a place: references get
    /// smaller away from it, or a color fades out.
    pub static DISTANCE = "value.distance" {
        label: "Distance",
        category: "Value",
        inputs {
            /// The points.
            port GenericPort::implementing("a", VECTOR).required();
            /// Where the distance is measured from.
            port GenericPort::implementing("b", VECTOR).with_default(&[Vec3::ZERO]);
        }
        outputs {
            /// How far apart each pair is.
            port GenericPort::implementing("values", NUMBER);
        }
    }
}

/// [`DISTANCE`] of lists of points.
pub static DISTANCE_VALUES: NodeDef = NodeDef {
    id: "value.distance<vec3>",
    version: 1,
    inputs: &DISTANCE.inputs_of::<2>(&[Vec3::INFO, Vec3::INFO]),
    outputs: &[PortDecl::new::<f32>("values").follows(&[0, 1])],
    cpu: distance,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: wgsl!(
            DISTANCE_WGSL,
            "
fn distances(index: u32) -> f32 {
    return value_distance(in_a(min(index, in_a_len() - 1u)), in_b(min(index, in_b_len() - 1u)));
}
"
        ),
        outputs: &[GpuOutput {
            entry: "distances",
            len: |inputs| paired(&[inputs.len(0), inputs.len(1)]),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || {
                vec![
                    words(&[Vec3::new(3.0, 0.0, 4.0), Vec3::ONE, Vec3::ZERO]),
                    words(&[Vec3::ZERO, Vec3::new(1.0, 3.0, 1.0)]),
                ]
            },
            || vec![Vec::new(), words(&[Vec3::ZERO])],
        ],
        work: cost::write,
        stages: &[],
    }],
};

/// [`DISTANCE`] of points per pixel.
pub static DISTANCE_PIXELS: NodeDef = NodeDef {
    id: "value.distance<shaded<vec3>>",
    version: 1,
    inputs: &DISTANCE.inputs_of::<2>(&[VECTOR_PIXELS, VECTOR_PIXELS]),
    outputs: &[PortDecl::of("values", NUMBER_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

fn distance(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (a, b) = (inputs.get::<Vec3>(0), inputs.get::<Vec3>(1));
    let values: Vec<f32> = (0..paired(&[a.len(), b.len()]))
        .map(|index| at(a, index).distance(at(b, index)))
        .collect();
    outputs.set(0, &values);
}

/// How fine a distance is: it has a tip where it is `0`, which no image
/// holds.
pub(super) fn distance_fineness(args: &[Fineness]) -> Fineness {
    let [a, b] = args else {
        return Fineness::UNKNOWN;
    };
    match (a.value(), b.value()) {
        (Some(a), Some(b)) => Fineness::single(Known::Value(Vec3::new(a.distance(b), 0.0, 0.0))),
        _ => Fineness::UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_operation_is_the_choice_of_its_number() {
        use VectorOperation::*;
        let (a, b) = (Vec3::new(0.0, 6.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
        let named = [
            (Add, "add", Vec3::new(2.0, 8.0, 2.0)),
            (Subtract, "subtract", Vec3::new(-2.0, 4.0, -2.0)),
            (Multiply, "multiply", Vec3::new(0.0, 12.0, 0.0)),
            (Divide, "divide", Vec3::new(0.0, 3.0, 0.0)),
            (Minimum, "minimum", Vec3::new(0.0, 2.0, 0.0)),
            (Maximum, "maximum", Vec3::new(2.0, 6.0, 2.0)),
            (Cross, "cross", Vec3::new(12.0, 0.0, -12.0)),
            (Normalize, "normalize", Vec3::Y),
        ];
        assert_eq!(VectorOperation::CHOICES.len(), named.len());
        for (operation, name, result) in named {
            assert_eq!(VectorOperation::CHOICES[operation as usize], name);
            assert_eq!(VectorOperation::from_choice(operation as usize), operation);
            assert_eq!(operation.of(a, b), result, "{name}");
        }
        assert_eq!(Normalize.of(Vec3::ZERO, b), Vec3::ZERO);
    }
}
