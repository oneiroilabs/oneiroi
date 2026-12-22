//! Hardware counters: what RGP shows under the wavefront occupancy when a
//! capture was taken with "Collect counters" (`--rgp-counter-collection`).
//!
//! The driver streams raw counters (one `SpmCounterData` chunk per block
//! instance and event) sampled every 4096 clocks or so, with one GPU
//! timestamp per sample in the `SpmSession` chunk. The Radeon Developer
//! Panel then adds RGP's own counters made from them, `DerivedSpmCtr`
//! chunks in `DerivedSpmGroup`s: cache hits, memory bytes, LDS bank
//! conflicts. Those are read here, so the numbers are RGP's.
//!
//! `SpmSession` is laid out in PAL (`gpuPerfExperimentTraceSource.h`): a
//! header of pciId, flags, sampling interval, timestamp count and counter
//! count, then one u64 timestamp per sample. The derived chunks were read
//! off Radeon Developer Panel 2026-10-02 captures:
//! - `DerivedSpmCtr`: header u32 [0, index, component count, unit, name
//!   length, description length]; data: one f64 per sample, the indices
//!   of the counters it is made of, the name, the description.
//! - `DerivedSpmGroup`: header u32 [0, index, counter count, name length,
//!   0]; data: the counters' indices, the name.
//!
//! A percentage is made of two counters, or three (requests, hits,
//! misses): in every sample it is 100 × the second / the first.

use serde::{Deserialize, Serialize};

use crate::rdf::{self, Chunk};

/// What a counter counts, as the file numbers it.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unit {
    Percent = 1,
    Cycles = 2,
    Bytes = 4,
    Items = 5,
}

impl Unit {
    /// `None` for a unit this reader doesn't know.
    fn from_word(word: u32) -> Option<Self> {
        [Unit::Percent, Unit::Cycles, Unit::Bytes, Unit::Items]
            .into_iter()
            .find(|unit| *unit as u32 == word)
    }
}

#[derive(Debug, Serialize)]
pub struct Counter {
    pub name: String,
    pub description: String,
    /// `None` where the file names a unit this reader doesn't know.
    pub unit: Option<Unit>,
    /// For a percentage: the counters it is 100 × the second / the first
    /// of, indices into [`Counters::counters`].
    pub components: Vec<usize>,
    /// One value per sample.
    pub values: Vec<f64>,
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub name: String,
    pub counters: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct Counters {
    /// When each sample was taken, in µs on the capture's time line: it
    /// holds what was counted since the sample before.
    pub samples: Vec<f64>,
    pub counters: Vec<Counter>,
    pub groups: Vec<Group>,
}

/// The low bits of the GPU timestamp the thread trace carries.
const TRACE_STAMP_BITS: u32 = 36;

impl Counters {
    /// Reads the derived counters of `file`, if it has them. Sample times
    /// are put on the thread trace's clock: `stamp` is a raw (36 bit)
    /// timestamp of the trace and `stamp_us` where the trace placed it.
    pub(crate) fn read(
        file: &[u8],
        chunks: &[Chunk],
        timestamp_hz: f64,
        (stamp, stamp_us): (u64, f64),
    ) -> Option<Self> {
        let session = chunks
            .iter()
            .find(|c| c.id == "SpmSession" && c.header.len() >= 20)?;
        let count = rdf::u32_at(file, session.header.start + 12) as usize;
        let data = file.get(session.data.start..session.data.start + count * 8)?;
        let mask = (1u64 << TRACE_STAMP_BITS) - 1;
        let half = 1i64 << (TRACE_STAMP_BITS - 1);
        let samples = data
            .as_chunks::<8>()
            .0
            .iter()
            .map(|bytes| {
                // Ticks from the trace's stamp, unwrapped to the nearest.
                let low = u64::from_le_bytes(*bytes) & mask;
                let mut ticks = low.wrapping_sub(stamp & mask) as i64 & mask as i64;
                if ticks >= half {
                    ticks -= 1 << TRACE_STAMP_BITS;
                }
                stamp_us + ticks as f64 * 1e6 / timestamp_hz
            })
            .collect();

        let mut counters: Vec<(usize, Counter)> = Vec::new();
        let mut groups: Vec<(usize, Group)> = Vec::new();
        for chunk in chunks {
            let header = &file[chunk.header.clone()];
            let data = &file[chunk.data.clone()];
            let word = |at: usize| rdf::u32_at(header, at * 4) as usize;
            match chunk.id.as_str() {
                "DerivedSpmCtr" if header.len() >= 24 => {
                    let (index, parts, unit) = (word(1), word(2), word(3));
                    let (name, description) = (word(4), word(5));
                    let values_end = count * 8;
                    let parts_end = values_end + parts * 4;
                    let name_end = parts_end + name;
                    let Some(text) = data.get(parts_end..name_end + description) else {
                        continue;
                    };
                    counters.push((
                        index,
                        Counter {
                            name: String::from_utf8_lossy(&text[..name]).into_owned(),
                            description: String::from_utf8_lossy(&text[name..]).into_owned(),
                            unit: Unit::from_word(unit as u32),
                            components: data[values_end..parts_end]
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| u32::from_le_bytes(*b) as usize)
                                .collect(),
                            values: data[..values_end]
                                .as_chunks::<8>()
                                .0
                                .iter()
                                .map(|b| f64::from_le_bytes(*b))
                                .collect(),
                        },
                    ));
                }
                "DerivedSpmGroup" if header.len() >= 16 => {
                    let (index, members, name) = (word(1), word(2), word(3));
                    let Some(name) = data.get(members * 4..members * 4 + name) else {
                        continue;
                    };
                    groups.push((
                        index,
                        Group {
                            name: String::from_utf8_lossy(name).into_owned(),
                            counters: data[..members * 4]
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| u32::from_le_bytes(*b) as usize)
                                .collect(),
                        },
                    ));
                }
                _ => {}
            }
        }
        if counters.is_empty() {
            return None;
        }
        counters.sort_by_key(|(index, _)| *index);
        groups.sort_by_key(|(index, _)| *index);
        // Indices name counters by their place in the file's numbering.
        let order: Vec<usize> = counters.iter().map(|(index, _)| *index).collect();
        let place = |index: &usize| order.iter().position(|i| i == index);
        let counters: Vec<Counter> = counters
            .into_iter()
            .map(|(_, mut counter)| {
                counter.components = counter.components.iter().filter_map(place).collect();
                counter
            })
            .collect();
        let groups = groups
            .into_iter()
            .map(|(_, mut group)| {
                group.counters = group.counters.iter().filter_map(place).collect();
                group
            })
            .collect();
        Some(Self {
            samples,
            counters,
            groups,
        })
    }

    /// Moves the samples to a time line starting at `origin` µs.
    pub(crate) fn shift(&mut self, origin: f64) {
        for sample in &mut self.samples {
            *sample -= origin;
        }
    }

    /// How much of each sample falls in `span` (µs), 0 to 1: a sample
    /// holds what was counted since the one before (the first: for as
    /// long as the second).
    fn weights(&self, span: (f64, f64)) -> Vec<f64> {
        let s = &self.samples;
        (0..s.len())
            .map(|i| {
                let end = s[i];
                let start = match i {
                    0 => end - s.get(1).map_or(0.0, |next| next - end),
                    _ => s[i - 1],
                };
                let length = end - start;
                if length <= 0.0 {
                    return 0.0;
                }
                ((end.min(span.1) - start.max(span.0)) / length).clamp(0.0, 1.0)
            })
            .collect()
    }

    /// Counter `index` over `span` (µs): a sum of what was counted, or for
    /// a percentage, 100 × the sums of its parts divided.
    pub fn over(&self, index: usize, span: (f64, f64)) -> Option<f64> {
        let weights = self.weights(span);
        let sum = |counter: &Counter| -> f64 {
            counter
                .values
                .iter()
                .zip(&weights)
                .map(|(value, weight)| value * weight)
                .sum()
        };
        let counter = self.counters.get(index)?;
        match (counter.unit, counter.components.as_slice()) {
            (Some(Unit::Percent), [whole, part, ..]) => {
                let whole = sum(&self.counters[*whole]);
                (whole > 0.0).then(|| 100.0 * sum(&self.counters[*part]) / whole)
            }
            (Some(Unit::Percent), _) => None,
            _ => Some(sum(counter)),
        }
    }
}
