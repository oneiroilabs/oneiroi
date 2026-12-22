//! What stays in the store and what goes: the line of eviction, and the
//! values which are held out of it.

use std::sync::{Arc, Weak};

use crate::{key::ContentKey, store::Store};

/// What one holder keeps, see [`Store::hold`].
pub(super) struct Held {
    holder: Weak<()>,
    /// Each key once.
    keys: Vec<ContentKey>,
}

/// The holders a store has at least before it looks for dead ones.
const FEW_HOLDERS: usize = 64;

impl Store {
    /// Keeps the value of `key` from being evicted for as long as `holder`
    /// lives, or until it is [released](Store::release). Holding it twice
    /// is the same as once. A key not in the store is left out.
    pub fn hold(&mut self, key: ContentKey, holder: &Arc<()>) {
        if !self.entries.contains_key(&key) {
            return;
        }
        let held = self.held_by(holder);
        if !held.contains(&key) {
            held.push(key);
            self.add_hold(key);
        }
    }

    /// [`Store::hold`] for many values at once, which are only let go of
    /// together, when `holder` is gone.
    pub fn hold_all(&mut self, keys: impl IntoIterator<Item = ContentKey>, holder: &Arc<()>) {
        let mut keys: Vec<ContentKey> = keys
            .into_iter()
            .filter(|key| self.entries.contains_key(key))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let held = self.held_by(holder);
        keys.retain(|key| !held.contains(key));
        held.extend_from_slice(&keys);
        for key in keys {
            self.add_hold(key);
        }
    }

    /// Lets the value of `key` be evicted again, as far as `holder` is
    /// concerned.
    pub fn release(&mut self, key: ContentKey, holder: &Arc<()>) {
        let Some(held) = self.held.get_mut(&address(holder)) else {
            return;
        };
        if let Some(index) = held.keys.iter().position(|held| *held == key) {
            held.keys.swap_remove(index);
            self.remove_hold(key);
        }
    }

    /// The keys `holder` holds, to add to.
    fn held_by(&mut self, holder: &Arc<()>) -> &mut Vec<ContentKey> {
        // Looking for dead holders then costs as much as they grew.
        if self.held.len() >= self.next_sweep {
            self.release_dead();
            self.next_sweep = (2 * self.held.len()).max(FEW_HOLDERS);
        }
        let held = self.held.entry(address(holder)).or_insert_with(|| Held {
            holder: Arc::downgrade(holder),
            keys: Vec::new(),
        });
        &mut held.keys
    }

    /// Lets go of what holders held which are gone.
    fn release_dead(&mut self) {
        let mut released = Vec::new();
        self.held.retain(|_, held| {
            let lives = held.holder.strong_count() > 0;
            if !lives {
                released.append(&mut held.keys);
            }
            lives
        });
        for key in released {
            self.remove_hold(key);
        }
    }

    /// A part has no words of its own, so holding it holds what it is a
    /// part of.
    fn add_hold(&mut self, key: ContentKey) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.holds += 1;
            if entry.holds == 1
                && let Some(parent) = entry.alias_of
            {
                self.add_hold(parent);
            }
        }
    }

    /// Undoes [`Store::add_hold`]. What nobody holds anymore is back in
    /// line, at its front unless it was used in this frame.
    pub(super) fn remove_hold(&mut self, key: ContentKey) {
        let Some(entry) = self.entries.get_mut(&key).filter(|entry| entry.holds > 0) else {
            return;
        };
        entry.holds -= 1;
        if entry.holds > 0 {
            return;
        }
        if std::mem::take(&mut entry.out_of_line) {
            match entry.last_used == self.frame {
                true => self.used.push_back((entry.last_used, key)),
                false => self.used.push_front((entry.last_used, key)),
            }
        }
        if let Some(parent) = entry.alias_of {
            self.remove_hold(parent);
        }
    }

    /// Puts `key` last in line, as used in this frame.
    pub(super) fn mark_used(&mut self, key: ContentKey) {
        self.used.push_back((self.frame, key));
        // Most of what is in line is outdated once it is far longer than
        // there are entries. Clearing it out then costs as much as it grew.
        if self.used.len() > 2 * self.entries.len() + 64 {
            let entries = &self.entries;
            self.used.retain(|(frame, key)| {
                entries
                    .get(key)
                    .is_some_and(|entry| entry.last_used == *frame)
            });
        }
    }

    /// Frees the least recently used entries until at most `budget_words`
    /// are in use. Entries touched in the current frame are never freed.
    /// Returns how many entries were evicted.
    pub fn evict(&mut self, budget_words: u64) -> usize {
        if self.used_words <= budget_words {
            return 0;
        }
        self.release_dead();
        let mut evicted = 0;
        while self.used_words > budget_words {
            let Some(&(frame, key)) = self.used.front() else {
                break;
            };
            // Everything from here on was used in this frame.
            if frame >= self.frame {
                break;
            }
            self.used.pop_front();
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            // It was used again since.
            if entry.last_used != frame {
                continue;
            }
            if entry.holds > 0 {
                entry.out_of_line = true;
                continue;
            }
            evicted += self.remove_entry(key);
        }
        evicted
    }

    pub fn end_frame(&mut self) {
        self.frame += 1;
    }
}

/// Tells holders apart. A [`Weak`] keeps the address from being used again.
fn address(holder: &Arc<()>) -> usize {
    Arc::as_ptr(holder) as usize
}
