//! Where what a node makes is, found from its inputs instead of from what it
//! made.

use crate::{
    node::{PortDecl, hidden_input},
    store::{ContentKey, Store},
    types::{Bounds, DataType},
};

/// Says which box the first output of a node is in, from the boxes its inputs
/// are in and the numbers the CPU has.
///
/// It is asked for every call of the node, so it takes nanoseconds and never
/// looks at anything only the GPU has. `None` where it can not say: whoever
/// wants to know then has to look at the value, or do without.
///
/// All of the output has to be in the box, but it may be larger.
pub type BoundsRule = fn(&Known<'_>) -> Option<Bounds>;

/// What a [`BoundsRule`] may look at.
pub struct Known<'a> {
    pub(crate) ports: &'static [PortDecl],
    pub(crate) store: &'a Store,
    pub(crate) keys: &'a [ContentKey],
}

impl<'a> Known<'a> {
    /// The box input `index` is in. Of copies, all that is copied is in it.
    pub fn bounds(&self, index: usize) -> Option<Bounds> {
        self.store.bounds(self.keys[index])
    }

    /// The values of an input, `None` if only the GPU has them.
    pub fn get<T: DataType>(&self, index: usize) -> Option<&'a [T]> {
        debug_assert!(
            self.ports[index].ty.stored_as(&T::INFO),
            "{}",
            self.ports[index].name
        );
        self.store.read(self.keys[index])
    }

    /// Where the groups of a grouped input start and the last one ends, nothing for a
    /// single group of everything. `None` if only the GPU knows.
    pub fn offsets(&self, index: usize) -> Option<&'a [u32]> {
        match hidden_input(self.ports, index) {
            Some(hidden) => self.store.read(self.keys[hidden]),
            None => Some(&[]),
        }
    }

    /// The first value of an input, or `default` if it has none.
    pub fn value<T: DataType>(&self, index: usize, default: T) -> Option<T> {
        Some(self.get(index)?.first().copied().unwrap_or(default))
    }

    /// Which of the choices of an input is picked, like
    /// [`Inputs::choice`](super::Inputs::choice).
    pub fn choice(&self, index: usize) -> Option<usize> {
        let last = self.ports[index].choices.len().saturating_sub(1);
        Some((self.value::<u32>(index, 0)? as usize).min(last))
    }

    /// Whether an input has no elements, which is known wherever they are.
    pub fn is_empty(&self, index: usize) -> bool {
        self.store
            .get(self.keys[index])
            .is_none_or(|location| location.len == 0)
    }

    pub fn ty(&self, index: usize) -> crate::types::TypeInfo {
        self.ports[index].ty
    }
}
