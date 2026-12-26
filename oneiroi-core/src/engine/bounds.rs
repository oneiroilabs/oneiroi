//! Which box every value is in, found while it is made.

use crate::{
    engine::{Engine, Executor, Work},
    node::Known,
    store::{ContentKey, Store},
    types::Bounds,
};

/// Keeps the box of what every piece of `work` made, as far as its node can
/// say. In their order, as work reads what was made before it in the same batch.
pub(super) fn of_work(store: &mut Store, work: &[Work]) {
    for item in work {
        let Some(rule) = item.node.bounds else {
            continue;
        };
        let output = item.outputs[0];
        // Nothing is nowhere, whatever its numbers say.
        let bounds = match store.get(output) {
            Some(location) if location.len == 0 => Some(Bounds::EMPTY),
            _ => rule(&Known {
                ports: item.node.inputs,
                store,
                keys: &item.inputs,
            }),
        };
        if let Some(bounds) = bounds {
            store.set_bounds(output, bounds);
        }
    }
}

/// Keeps the box of `whole`, which was put together from `parts`: the one around
/// all of theirs, if each of them which has any elements has one.
pub(super) fn of_parts(store: &mut Store, parts: &[ContentKey], whole: ContentKey) {
    let mut all = Bounds::EMPTY;
    for part in parts {
        match store.bounds(*part) {
            Some(bounds) => all = all.union(bounds),
            None if store.get(*part).is_none_or(|location| location.len == 0) => {}
            None => return,
        }
    }
    store.set_bounds(whole, all);
}

impl<E: Executor> Engine<E> {
    /// A box the value of `key` is in, known without looking at the value or
    /// waiting for the backend. `None` if the value was not made yet, is gone, or
    /// its node can not say.
    pub fn bounds(&self, key: ContentKey) -> Option<Bounds> {
        self.store.bounds(key)
    }
}
