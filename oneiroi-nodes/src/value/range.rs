//! Map Range: numbers of one range moved into another.

use glam::Vec3;
use oneiroi_core::{
    cost,
    material::{Fineness, Known},
    node::{DeviceCaps, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, Outputs, PortDecl},
    types::DataType,
    wgsl, wgsl_words,
};

use super::{NUMBER, NUMBER_PIXELS, per_pixel, words};

/// What [`MAP_RANGE`] does with numbers outside of the range they come
/// from, its `outside` input as a choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    /// They stop at the end of the range.
    Clamp = 0,
    /// They go on beyond it.
    Extend = 1,
}

impl Outside {
    pub const CHOICES: &[&str] = &["clamp", "extend"];

    const WGSL: &str = wgsl_words!(Outside { Clamp, Extend });

    /// The choice `index`. Like the shader, anything beyond the last is the
    /// last.
    pub fn from_choice(index: usize) -> Self {
        match index {
            0 => Self::Clamp,
            _ => Self::Extend,
        }
    }
}

/// What both variants of [`MAP_RANGE`] compute, the same as [`map`].
pub(super) const MAP_RANGE_WGSL: &str = wgsl!(
    Outside::WGSL,
    "
fn value_map_range(value: f32, from_min: f32, from_max: f32, to_min: f32, to_max: f32, outside: u32) -> f32 {
    var t = 0.0;
    if (from_max != from_min) {
        t = (value - from_min) / (from_max - from_min);
    }
    if (outside == Outside_Clamp) {
        t = clamp(t, 0.0, 1.0);
    }
    return to_min * (1.0 - t) + to_max * t;
}
"
);

fn map(value: f32, from: [f32; 2], to: [f32; 2], outside: Outside) -> f32 {
    let t = match from[1] - from[0] {
        // A range without any width is at its start.
        0.0 => 0.0,
        width => (value - from[0]) / width,
    };
    let t = match outside {
        Outside::Clamp => t.clamp(0.0, 1.0),
        Outside::Extend => t,
    };
    to[0] * (1.0 - t) + to[1] * t
}

generic_node! {
    /// Numbers of one range moved into another, so that `from_min` becomes
    /// `to_min` and `from_max` becomes `to_max`.
    ///
    /// It makes a height between 2 and 3 of the numbers of a Noise, which are
    /// between 0 and 1, or a size of a distance. With `to_min` above `to_max`
    /// it turns the range around. Of a number per pixel, a number per pixel.
    pub static MAP_RANGE = "value.map_range" {
        label: "Map Range",
        category: "Value",
        inputs {
            /// The numbers.
            port GenericPort::implementing("value", NUMBER).required();
            /// The number which becomes `to_min`.
            port GenericPort::implementing("from_min", NUMBER).with_default(&[0.0f32]).one();
            /// The number which becomes `to_max`.
            port GenericPort::implementing("from_max", NUMBER).with_default(&[1.0f32]).one();
            /// What `from_min` becomes.
            port GenericPort::implementing("to_min", NUMBER).with_default(&[0.0f32]).one();
            /// What `from_max` becomes.
            port GenericPort::implementing("to_max", NUMBER).with_default(&[1.0f32]).one();
            /// What happens to numbers outside of the first range: they stop at
            /// the end of the second one (`clamp`), or go on beyond it
            /// (`extend`).
            port GenericPort::exact::<u32>("outside").choices(Outside::CHOICES);
        }
        outputs {
            /// The numbers in the other range.
            port GenericPort::implementing("values", NUMBER);
        }
    }
}

/// [`MAP_RANGE`] of lists of numbers.
pub static MAP_RANGE_VALUES: NodeDef = NodeDef {
    id: "value.map_range<f32>",
    version: 1,
    inputs: &MAP_RANGE.inputs_of::<6>(&[f32::INFO, f32::INFO, f32::INFO, f32::INFO, f32::INFO]),
    outputs: &[PortDecl::new::<f32>("values").follows(&[0])],
    cpu: map_range,
    bounds: None,
    gpu: &[GpuKernel {
        wgsl: wgsl!(
            MAP_RANGE_WGSL,
            "
fn map_range(index: u32) -> f32 {
    return value_map_range(in_value(index), in_from_min(0u), in_from_max(0u), in_to_min(0u), in_to_max(0u), in_outside(0u));
}
"
        ),
        outputs: &[GpuOutput {
            entry: "map_range",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[
            || example([1.0, 3.0], [10.0, 20.0], Outside::Clamp),
            || example([1.0, 3.0], [5.0, -5.0], Outside::Extend),
            || example([2.0, 2.0], [4.0, 8.0], Outside::Extend),
        ],
        work: cost::write,
        stages: &[],
    }],
};

fn example(from: [f32; 2], to: [f32; 2], outside: Outside) -> Vec<Vec<u32>> {
    vec![
        words(&[-1.0f32, 1.0, 1.5, 3.0, 7.0]),
        words(&[from[0]]),
        words(&[from[1]]),
        words(&[to[0]]),
        words(&[to[1]]),
        vec![outside as u32],
    ]
}

/// [`MAP_RANGE`] with anything per pixel.
pub static MAP_RANGE_PIXELS: NodeDef = NodeDef {
    id: "value.map_range<shaded<f32>>",
    version: 1,
    inputs: &MAP_RANGE.inputs_of::<6>(&[
        NUMBER_PIXELS,
        NUMBER_PIXELS,
        NUMBER_PIXELS,
        NUMBER_PIXELS,
        NUMBER_PIXELS,
    ]),
    outputs: &[PortDecl::of("values", NUMBER_PIXELS)],
    cpu: per_pixel,
    bounds: None,
    gpu: &[],
};

fn map_range(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let number = |port: usize| inputs.value::<f32>(port);
    let (from, to) = ([number(1), number(2)], [number(3), number(4)]);
    let outside = Outside::from_choice(inputs.choice(5));
    let values: Vec<f32> = inputs
        .get::<f32>(0)
        .iter()
        .map(|value| map(*value, from, to, outside))
        .collect();
    outputs.set(0, &values);
}

/// How fine what Map Range gives is: a line through the value where both
/// ranges are known, which bends at its ends where it stops there.
pub(super) fn map_range_fineness(args: &[Fineness]) -> Fineness {
    let [value, from_min, from_max, to_min, to_max, outside] = args else {
        return Fineness::UNKNOWN;
    };
    let number = |arg: &Fineness| arg.value().map(|v| v.x);
    let ranges = number(from_min)
        .zip(number(from_max))
        .zip(number(to_min).zip(number(to_max)));
    let (Some(((from_min, from_max), (to_min, to_max))), Known::Choice(outside)) =
        (ranges, outside.known)
    else {
        return Fineness::UNKNOWN;
    };
    let outside = Outside::from_choice(outside as usize);
    let known = match number(value) {
        Some(value) => Known::Value(Vec3::new(
            map(value, [from_min, from_max], [to_min, to_max], outside),
            0.0,
            0.0,
        )),
        None => Known::No,
    };
    let slope = match from_max - from_min {
        0.0 => 0.0,
        width => ((to_max - to_min) / width).abs(),
    };
    Fineness {
        rate: super::times(value.rate, Some(slope)),
        texels: value.texels,
        known,
        period: value.period,
        step: match outside {
            Outside::Extend => super::times(value.step, Some(slope)),
            Outside::Clamp if value.step == 0.0 => 0.0,
            Outside::Clamp => f32::INFINITY,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_goes_from_end_to_end_and_stops_there_if_told_to() {
        let (from, to) = ([2.0, 4.0], [10.0, 0.0]);
        for (value, clamped, extended) in [
            (2.0, 10.0, 10.0),
            (3.0, 5.0, 5.0),
            (4.0, 0.0, 0.0),
            (1.0, 10.0, 15.0),
            (6.0, 0.0, -10.0),
        ] {
            assert_eq!(map(value, from, to, Outside::Clamp), clamped, "{value}");
            assert_eq!(map(value, from, to, Outside::Extend), extended, "{value}");
        }
        assert_eq!(map(7.0, [2.0, 2.0], [1.0, 3.0], Outside::Extend), 1.0);
    }

    /// Mapping to a range four times as wide makes what reads it four times
    /// as fine, as multiplying by 4 does.
    #[test]
    fn a_mapped_coordinate_is_as_fine_as_a_scaled_one() {
        let number = |x: f32| Fineness::single(Known::Value(Vec3::new(x, 0.0, 0.0)));
        let mapped = |outside: Outside| {
            map_range_fineness(&[
                Fineness::COORDINATE,
                number(0.0),
                number(0.5),
                number(1.0),
                number(3.0),
                Fineness::single(Known::Choice(outside as u32)),
            ])
        };
        let extended = mapped(Outside::Extend);
        assert_eq!((extended.rate, extended.step), (4.0, 4.0));
        // Where it stops it is no line any more, so it repeats nowhere.
        let clamped = mapped(Outside::Clamp);
        assert_eq!((clamped.rate, clamped.step), (4.0, f32::INFINITY));
    }
}
