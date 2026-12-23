//! Random Value: numbers which look like chance, the same whenever they
//! are worked out.

use oneiroi_core::{
    cost,
    node::{DeviceCaps, GpuKernel, GpuOutput, Inputs, Outputs, PortDecl},
    shader::PCG,
    wgsl,
};

use super::words;
use crate::distribute::{pcg, unit};

node! {
    /// Random numbers between a smallest and a largest one, to vary what is
    /// made of them: heights, angles or sizes.
    ///
    /// Every number has a place of its own: asking for more adds some and
    /// keeps the ones there were.
    pub static RANDOM = "value.random" {
        label: "Random Value",
        category: "Value",
        version: 1,
        inputs {
            /// How many numbers.
            port PortDecl::new::<u32>("count").with_default(&[1u32]).one() => Count;
            /// The smallest one can be.
            port PortDecl::new::<f32>("minimum").with_default(&[0.0f32]).one();
            /// The largest one can be.
            port PortDecl::new::<f32>("maximum").with_default(&[1.0f32]).one();
            /// Another seed gives other numbers.
            port PortDecl::new::<u32>("seed").with_default(&[0u32]).one() => Seed;
        }
        outputs {
            /// The numbers.
            port PortDecl::new::<f32>("values");
        }
        cpu: random,
        gpu: &[GpuKernel {
            wgsl: wgsl!(PCG, "
fn random_values(index: u32) -> f32 {
    let t = f32(pcg(index ^ pcg(in_seed(0u))) >> 8u) * (1.0 / 16777216.0);
    return in_minimum(0u) * (1.0 - t) + in_maximum(0u) * t;
}
"),
            outputs: &[GpuOutput {
                entry: "random_values",
                len: |inputs| inputs.value::<u32>(0) as usize,
                words: None,
            }],
            requires: DeviceCaps::NONE,
            // The count.
            reads: &[0],
            accepts: None,
            examples: &[
                || vec![vec![100], words(&[-2.0f32]), words(&[3.0f32]), vec![7]],
                || vec![vec![0], words(&[0.0f32]), words(&[1.0f32]), vec![0]],
            ],
            work: cost::write,
            stages: &[],
        }],
    }
}

fn random(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let (minimum, maximum) = (inputs.value::<f32>(1), inputs.value::<f32>(2));
    let seed = pcg(inputs.value::<u32>(3));
    let values: Vec<f32> = (0..inputs.value::<u32>(0))
        .map(|index| {
            let t = unit(pcg(index ^ seed));
            minimum * (1.0 - t) + maximum * t
        })
        .collect();
    outputs.set(0, &values);
}
