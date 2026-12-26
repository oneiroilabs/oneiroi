//! Values of one type put one after the other, as one value.

use std::ops::Range;

use crate::{
    engine::{Engine, Executor, GatherRange, bounds},
    store::ContentKey,
    types::{DataType, TypeInfo},
};

/// A join to run, see [`OpKind::Join`](crate::program::OpKind::Join).
#[derive(Debug)]
pub(super) struct Join {
    pub(super) ty: TypeInfo,
    pub(super) inputs: Box<[ContentKey]>,
    /// The offsets of every input if the join is grouped, else nothing.
    pub(super) groups: Box<[ContentKey]>,
    pub(super) output: ContentKey,
    pub(super) offsets: Option<ContentKey>,
    /// Where the element every input starts at goes, if anywhere.
    pub(super) starts: Option<ContentKey>,
}

/// A slice of a value to cut out, see [`OpKind::Slice`](crate::program::OpKind::Slice).
#[derive(Debug)]
pub(super) struct Slice {
    /// The words of an element.
    pub(super) words: u32,
    pub(super) value: ContentKey,
    pub(super) starts: ContentKey,
    pub(super) inputs: Range<u32>,
    pub(super) output: ContentKey,
}

impl<E: Executor> Engine<E> {
    /// Makes the slice an alias into its value. A join counted its starts on
    /// the CPU. If they are not there anyway, the slice is empty: nothing is
    /// read back for it.
    pub(super) fn cut_slice(&mut self, slice: Slice) {
        let Slice {
            words,
            value,
            starts,
            inputs,
            output,
        } = slice;
        let range = match self.store.is_resident(starts) {
            true => {
                let location = self.store.get(starts).unwrap();
                let starts = self.store.words(location);
                let at = |input: u32| starts.get(input as usize).copied();
                at(inputs.start).zip(at(inputs.end))
            }
            false => None,
        };
        debug_assert!(
            range.is_some(),
            "the starts of slices are counted on the CPU"
        );
        let (from, to) = range.unwrap_or_default();
        if self
            .store
            .alias(output, value, from * words, to.saturating_sub(from) * words)
            .is_none()
        {
            self.store.insert(output, &[]);
        }
    }

    /// Puts the inputs together where they are, without bringing anything
    /// over from the backend: their locations say how long each is, and so
    /// where its groups go.
    pub(super) fn join(&mut self, join: Join) {
        let Join {
            ty,
            inputs,
            groups,
            output,
            offsets,
            starts,
        } = join;
        self.executor.gather(&mut self.store, &inputs, output);
        bounds::of_parts(&mut self.store, &inputs, output);
        if let Some(starts) = starts {
            let mut at = 0;
            let mut firsts: Vec<u32> = inputs
                .iter()
                .map(|input| {
                    let first = at;
                    at += self
                        .store
                        .get(*input)
                        .map_or(0, |location| location.len / ty.words);
                    first
                })
                .collect();
            firsts.push(at);
            self.store.insert(starts, &firsts);
        }
        let Some(offsets) = offsets else {
            return;
        };

        let mut ranges = Vec::with_capacity(inputs.len());
        let mut known = Vec::new();
        let mut base = 0;
        for (input, groups) in inputs.iter().zip(&groups) {
            let len = self
                .store
                .get(*input)
                .map_or(0, |location| location.len / ty.words);
            let words = self.store.get(*groups).map_or(0, |location| location.len);
            match words {
                // No offsets are a single group of everything.
                0 => {
                    ranges.push(GatherRange::whole(ContentKey::UNSET, 1));
                    known.push(base);
                }
                // Where each group starts, the end of the last one is where
                // the next input starts.
                _ => ranges.push(GatherRange {
                    key: *groups,
                    start: 0,
                    len: words - 1,
                    add: base,
                    clamp: len,
                }),
            }
            base += len;
        }
        ranges.push(GatherRange::whole(ContentKey::UNSET, 1));
        known.push(base);

        // What the CPU knows goes in as a value of its own, which the pieces
        // which are no offsets of an input are taken of.
        let known_key = ContentKey::of_data(&u32::INFO, &known);
        self.store.insert(known_key, &known);
        let mut at = 0;
        for range in &mut ranges {
            if range.key == ContentKey::UNSET {
                range.key = known_key;
                range.start = at;
                at += 1;
            }
        }

        // Offsets the CPU has are put together there, so that reading them later does
        // not need the backend.
        let resident = groups.iter().all(|groups| {
            self.store
                .get(*groups)
                .is_none_or(|location| location.len == 0)
                || self.store.is_resident(*groups)
        });
        match resident {
            true => {
                let words: Vec<u32> = ranges
                    .iter()
                    .flat_map(|range| {
                        let location = self.store.get(range.key).unwrap();
                        let words = &self.store.words(location)[range.start as usize..];
                        words[..range.len as usize]
                            .iter()
                            .map(|word| range.rebase(*word))
                    })
                    .collect();
                self.store.insert(offsets, &words);
            }
            false => self
                .executor
                .gather_ranges(&mut self.store, &ranges, offsets),
        }
    }
}
