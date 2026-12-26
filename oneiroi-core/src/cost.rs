//! Picks the cheapest of several ways to do the same work.
//!
//! Nodes say how much [`Work`] they do, or [`PixelWork`] where a material does
//! it for every pixel. [`Prices`] say how long work takes on a machine, and
//! what is left is to compare two times. Nothing here keeps a state or knows a
//! backend, so a choice only depends on what is handed in: the same graph runs
//! the same way every time.
//!
//! The numbers are estimates. One which is a few times off makes something
//! slower and never wrong, so a node picks the closest of a few classes,
//! see [`ElementCost`].

use crate::node::Inputs;

/// About how long the CPU kernel of a node takes for an element, in
/// nanoseconds on one thread of a desktop CPU. `cargo run -p oneiroi-bench
/// --bin costs` compares them with real times.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementCost {
    /// Writing out an element after a few multiplications, like the row
    /// of a reference.
    Write = 5,
    /// Moving an element with many numbers, like a patch.
    Place = 30,
    /// Finding a pose along a curve or a point on a patch.
    Evaluate = 150,
    /// Turning a control point into a segment, measuring its length on the
    /// way.
    Measure = 350,
}

impl ElementCost {
    pub const ALL: [Self; 4] = [Self::Write, Self::Place, Self::Evaluate, Self::Measure];

    pub const fn nanos(self) -> u64 {
        self as u32 as u64
    }

    /// The work of `elements` which do not depend on each other.
    pub const fn of(self, elements: usize) -> Work {
        Work {
            nanos: self.nanos().saturating_mul(elements as u64),
            steps: 0,
        }
    }
}

/// What a call of a kernel has to do, whoever does it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Work {
    /// How long the CPU takes for all of it, in nanoseconds on one thread.
    pub nanos: u64,
    /// How many steps follow from each other, at most, like the segments
    /// before the last one of a curve. More threads do not make them
    /// faster, and one thread of a GPU is slow.
    pub steps: u64,
}

/// The work of a call which makes `elements` of its longest output, see
/// [`GpuKernel::work`](crate::node::GpuKernel::work). It is only asked when
/// the CPU has all inputs, so it may read any of them.
pub type WorkOf = fn(inputs: &Inputs<'_>, elements: usize) -> Work;

/// [`ElementCost::Write`] for each element.
pub fn write(_: &Inputs<'_>, elements: usize) -> Work {
    ElementCost::Write.of(elements)
}

/// [`ElementCost::Place`] for each element.
pub fn place(_: &Inputs<'_>, elements: usize) -> Work {
    ElementCost::Place.of(elements)
}

/// [`ElementCost::Evaluate`] for each element.
pub fn evaluate(_: &Inputs<'_>, elements: usize) -> Work {
    ElementCost::Evaluate.of(elements)
}

/// [`ElementCost::Measure`] for each element.
pub fn measure(_: &Inputs<'_>, elements: usize) -> Work {
    ElementCost::Measure.of(elements)
}

/// All calls of a node which can run together, whose inputs the CPU has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Batch {
    /// What the CPU has to do for all calls.
    pub nanos: u64,
    pub calls: u32,
    /// The most [`Work::steps`] of any call: calls run side by side.
    pub steps: u64,
    /// The words of all inputs, and of all outputs.
    pub words_in: u64,
    pub words_out: u64,
    /// How many dispatches the device needs.
    pub dispatches: u32,
    /// Whether work is handed over to the device anyway.
    pub submitted: bool,
}

impl Batch {
    pub fn add(&mut self, work: Work) {
        self.calls += 1;
        self.nanos = self.nanos.saturating_add(work.nanos);
        self.steps = self.steps.max(work.steps);
    }
}

/// What a shader does for each pixel, about, whatever the graphics card.
/// Image reads are on their own, as what they take next to instructions
/// differs most from card to card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PixelWork {
    /// Arithmetic instructions. One which runs on a slower unit counts as
    /// many as it takes the time of.
    pub instructions: u32,
    /// Images read, filtered between their mips.
    pub image_reads: u32,
}

impl PixelWork {
    pub const NONE: Self = Self::instructions(0);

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

/// Where a node runs.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Processor {
    Cpu,
    Gpu,
}

/// How long work takes on a machine, in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    /// Handing work over to the device, however much it is.
    pub submit: f32,
    /// Running a call on the CPU, however little it does.
    pub call_on_cpu: f32,
    /// Finding the sizes of a call for the device and writing them down,
    /// which the CPU does.
    pub call_on_gpu: f32,
    /// Recording a dispatch, on the CPU.
    pub record: f32,
    /// What the device waits between two dispatches.
    pub barrier: f32,
    /// Starting a workgroup which has nothing to do.
    pub empty_workgroup: f32,
    /// Reading or writing a word on the device. Kernels take about as long
    /// as their words do, unless their steps follow from each other.
    pub word: f32,
    /// One of the steps which follow from each other, on the device.
    pub step: f32,
    /// Bringing a word the CPU made to the device.
    pub upload: f32,
    /// An instruction of a shader for one of many pixels.
    pub instruction: f32,
    /// Reading an image for one of many pixels.
    pub image_read: f32,
    /// How much images have to save for each pixel to be worth the memory they
    /// take, see [`Prices::is_worth_images`].
    pub least_saved: f32,
}

impl Prices {
    /// Measured on an RX 7800 XT with Vulkan and a Ryzen 7 7700, from
    /// `benchmarks/results`. What pixels take is from `benchmarks/baking.md`,
    /// with the clock held at 1295 MHz. Games run at almost twice that.
    ///
    /// The least to save is 0.9 ms for a picture of 2560 by 1440 full of it, or
    /// about 0.5 ms with the clock of a game: five octaves of noise.
    pub const DESKTOP: Self = Self {
        submit: 30_000.0,
        call_on_cpu: 500.0,
        call_on_gpu: 350.0,
        record: 5_000.0,
        barrier: 6_500.0,
        empty_workgroup: 0.4,
        word: 0.02,
        step: 580.0,
        upload: 0.26,
        instruction: 0.0002,
        image_read: 0.005,
        least_saved: 0.25,
    };

    /// Where `batch` is done sooner, the time of the CPU and of the device
    /// added up. What the CPU makes has to be brought to the device, where it
    /// is drawn.
    pub fn processor(&self, batch: &Batch) -> Processor {
        match self.on_cpu(batch) <= self.on_gpu(batch) {
            true => Processor::Cpu,
            false => Processor::Gpu,
        }
    }

    fn on_cpu(&self, batch: &Batch) -> f32 {
        batch.nanos as f32
            + batch.calls as f32 * self.call_on_cpu
            + batch.words_out as f32 * self.upload
    }

    fn on_gpu(&self, batch: &Batch) -> f32 {
        let submit = match batch.submitted {
            true => 0.0,
            false => self.submit,
        };
        submit
            + batch.calls as f32 * self.call_on_gpu
            + batch.dispatches as f32 * (self.record + self.barrier)
            + (batch.words_in + batch.words_out) as f32 * self.word
            + batch.steps as f32 * self.step
    }

    fn per_pixel(&self, work: PixelWork) -> f32 {
        work.instructions as f32 * self.instruction + work.image_reads as f32 * self.image_read
    }

    /// How long is saved for each pixel by doing the work of `stored`, which reads
    /// what was made before, instead of `live`. Less than none if it takes longer.
    pub fn saved_per_pixel(&self, live: PixelWork, stored: PixelWork) -> f32 {
        self.per_pixel(live) - self.per_pixel(stored)
    }

    /// Whether what takes `live` for each pixel is worth being made once into
    /// images which take `stored` to read.
    pub fn is_worth_images(&self, live: PixelWork, stored: PixelWork) -> bool {
        self.saved_per_pixel(live, stored) >= self.least_saved
    }

    /// How many workgroups with nothing to do take as long as the barrier
    /// of another dispatch.
    pub fn workgroups_per_dispatch(&self) -> u64 {
        (self.barrier / self.empty_workgroup) as u64
    }
}

impl Default for Prices {
    fn default() -> Self {
        Self::DESKTOP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Edits of `benchmarks/results` from 2026-12-10, with what they took in
    /// microseconds on the CPU and on the device, uploads and submits
    /// included.
    #[test]
    fn it_picks_what_was_measured_to_be_faster() {
        use ElementCost::{Evaluate, Measure, Place as Move, Write};
        // Elements, steps, words in, words out and dispatches, then the times
        // of the CPU and of the device.
        let edits = [
            (
                "circle along 1 curve",
                Move,
                [127, 0, 3_004, 5_336, 2],
                [7.0, 56.0],
            ),
            (
                "circle along 256 curves",
                Move,
                [7_936, 0, 178_435, 333_569, 2],
                [464.0, 70.0],
            ),
            (
                "square along 1 curve",
                Move,
                [124, 0, 795, 8_310, 3],
                [10.0, 96.0],
            ),
            (
                "square along 16 curves",
                Move,
                [8_128, 0, 48_114, 544_593, 3],
                [607.0, 110.0],
            ),
            (
                "move 16 curves",
                Write,
                [2_000, 0, 48_020, 48_000, 1],
                [16.0, 38.0],
            ),
            (
                "move 256 curves",
                Write,
                [32_000, 0, 768_260, 768_000, 1],
                [248.0, 58.0],
            ),
            (
                "sample 1 curve",
                Evaluate,
                [64, 0, 764, 770, 1],
                [10.0, 48.0],
            ),
            (
                "sample 16 curves",
                Evaluate,
                [1_024, 0, 11_219, 12_305, 1],
                [160.0, 48.0],
            ),
            (
                "1 NURBS curve",
                Measure,
                [29, 29, 130, 698, 2],
                [31.0, 117.0],
            ),
            (
                "16 NURBS curves",
                Measure,
                [464, 29, 2_065, 11_153, 2],
                [495.0, 127.0],
            ),
        ];
        for (name, each, [elements, steps, words_in, words_out, dispatches], [cpu, gpu]) in edits {
            let mut batch = Batch {
                words_in,
                words_out,
                dispatches: dispatches as u32,
                ..Batch::default()
            };
            batch.add(Work {
                steps,
                ..each.of(elements as usize)
            });
            let faster: Processor = match cpu < gpu {
                true => Processor::Cpu,
                false => Processor::Gpu,
            };
            assert_eq!(
                Prices::DESKTOP.processor(&batch),
                faster,
                "{name}: {batch:?}"
            );
        }
    }

    /// As measured: noise as the node starts with, of 3 octaves, stays live, and
    /// twice as many are baked. What reads images already gains nothing.
    #[test]
    fn only_much_work_for_each_pixel_is_worth_images() {
        let bake = PixelWork {
            image_reads: 3,
            ..PixelWork::NONE
        };
        let octaves = |count: u32| PixelWork::instructions(325 * count);
        let prices = Prices::DESKTOP;
        assert!(!prices.is_worth_images(octaves(3), bake));
        assert!(prices.is_worth_images(octaves(6), bake));
        // A gain, but not a large one.
        assert!(prices.saved_per_pixel(octaves(3), bake) > 0.0);
        assert!(prices.saved_per_pixel(PixelWork::NONE, bake) < 0.0);
        assert_eq!(prices.saved_per_pixel(bake, bake), 0.0);
    }

    #[test]
    fn a_submit_which_happens_anyway_is_free() {
        // 20 microseconds: less than a submit, more than a dispatch.
        let alone = Batch {
            nanos: 20_000,
            dispatches: 1,
            ..Batch::default()
        };
        let with_others = Batch {
            submitted: true,
            ..alone
        };
        assert_eq!(Prices::DESKTOP.processor(&alone), Processor::Cpu);
        assert_eq!(Prices::DESKTOP.processor(&with_others), Processor::Gpu);
    }

    #[test]
    fn calls_add_up_but_their_steps_run_side_by_side() {
        let mut batch = Batch::default();
        batch.add(Work {
            nanos: 10,
            steps: 3,
        });
        batch.add(Work {
            nanos: 20,
            steps: 2,
        });
        assert_eq!((batch.nanos, batch.steps), (30, 3));
    }
}
