//! The content-addressed storage every backend reads from and writes to.
//!
//! All data lives in pages of 32-bit words. A [`Location`] addresses a range of
//! words inside one page and means the same thing on the CPU (an index into
//! a `Vec<u32>`) and on the GPU (an index into a bound array of buffers).
//!
//! Entries are looked up by [`ContentKey`]. Everything in here can be
//! recomputed from parameters, so the store is free to evict.

mod eviction;
mod pages;
#[cfg(test)]
mod tests;

pub use crate::key::{ContentKey, KeyMap, KeySet};
pub use pages::{MOST_BOUND_WORDS, PAGE_WORDS};

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    hash::Hasher,
};

use bytemuck::{Pod, Zeroable};

use crate::{
    key::KeyHasher,
    store::{eviction::Held, pages::Page},
    types::{Bounds, DataType, TypeInfo},
};

/// Where an entry lives: `len` words starting at `offset` in page `page`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Pod, Zeroable)]
pub struct Location {
    pub page: u32,
    pub offset: u32,
    pub len: u32,
}

struct Entry {
    location: Location,
    last_used: u64,
    /// Whether the words in the page are the value. If not, only the
    /// backend which computed it has them so far.
    resident: bool,
    /// Whether it is an alias into another entry, see [`Store::parents`]. It
    /// owns no memory of its own.
    alias: bool,
    /// Whether it ever had aliases, see [`Store::aliases`].
    has_aliases: bool,
    /// Whether it is known which box it is in, see [`Store::bounds`].
    has_bounds: bool,
    /// How many holders and held aliases need the value to stay, like an
    /// instance whose parameter it is: it is never evicted before it is 0.
    holds: u32,
    /// Whether it was held when its turn to be evicted came. It is not in
    /// [`Store::used`] then until its last holder lets go of it.
    protected: bool,
}

impl Entry {
    fn new(location: Location, frame: u64) -> Self {
        Self {
            location,
            last_used: frame,
            // Nothing is as good on one side as on the other.
            resident: location.len == 0,
            alias: false,
            has_aliases: false,
            has_bounds: false,
            holds: 0,
            protected: false,
        }
    }
}

pub struct Store {
    pages: Vec<Page>,
    /// Every free range of every page as `(len, page, offset)`: the smallest
    /// which fits is found at once.
    free_ranges: BTreeSet<(u32, u32, u32)>,
    entries: KeyMap<Entry>,
    /// When each entry was used, the oldest first: who is evicted next is
    /// found at the front. An entry is in here once for each frame it was
    /// used in, only the last of which counts.
    used: VecDeque<(u64, ContentKey)>,
    page_words: u32,
    used_words: u64,
    frame: u64,
    /// What each alias points into. Next to the entries and not in them:
    /// few are aliases, and every look at a value reads its entry.
    parents: KeyMap<ContentKey>,
    /// The aliases of an entry, which go with it. Some may be gone already,
    /// or be there twice.
    aliases: KeyMap<Vec<ContentKey>>,
    /// The box a value is in, where that is known. Next to the entries like the
    /// parents, and gone with them.
    bounds: KeyMap<Bounds>,
    /// What every holder keeps, by its address.
    held: HashMap<usize, Held>,
    /// How many holders there have to be to look for dead ones again.
    next_sweep: usize,
}

impl Default for Store {
    fn default() -> Self {
        Self::with_page_words(PAGE_WORDS)
    }
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    /// An entry larger than `page_words` gets a page of its own size.
    pub fn with_page_words(page_words: u32) -> Self {
        Self {
            pages: Vec::new(),
            free_ranges: BTreeSet::new(),
            entries: KeyMap::default(),
            used: VecDeque::new(),
            page_words,
            used_words: 0,
            frame: 0,
            parents: KeyMap::default(),
            aliases: KeyMap::default(),
            bounds: KeyMap::default(),
            held: HashMap::new(),
            next_sweep: 0,
        }
    }

    pub fn contains(&self, key: ContentKey) -> bool {
        self.entries.contains_key(&key)
    }

    pub fn get(&self, key: ContentKey) -> Option<Location> {
        self.entries.get(&key).map(|entry| entry.location)
    }

    /// Like [`Store::get`] but also protects the entry from eviction for
    /// the current frame.
    pub fn touch(&mut self, key: ContentKey) -> Option<Location> {
        let entry = self.entries.get_mut(&key)?;
        let (location, alias) = (entry.location, entry.alias);
        if entry.last_used != self.frame {
            entry.last_used = self.frame;
            entry.protected = false;
            self.mark_used(key);
        }
        // An alias keeps its parent.
        if alias {
            self.touch(self.parents[&key]);
        }
        Some(location)
    }

    /// Whether the value of `key` can be read from the store right now.
    /// A value a backend keeps to itself has to be downloaded first.
    pub fn is_resident(&self, key: ContentKey) -> bool {
        self.entries
            .get(&key)
            .is_some_and(|entry| self.resident(key, entry))
    }

    fn resident(&self, key: ContentKey, entry: &Entry) -> bool {
        entry.resident || entry.alias && self.is_resident(self.parents[&key])
    }

    /// Stores the words `start..start + len` of the value of `parent` under
    /// `key` as well, without copying them. This is how a single element
    /// of a value becomes a value of its own, on every backend at once.
    ///
    /// Returns `None` if `parent` is not here or too short.
    pub fn alias(
        &mut self,
        key: ContentKey,
        parent: ContentKey,
        start: u32,
        len: u32,
    ) -> Option<Location> {
        if let Some(location) = self.touch(key) {
            return Some(location);
        }
        let whole = self.touch(parent)?;
        if start.checked_add(len)? > whole.len {
            return None;
        }
        let location = Location {
            page: whole.page,
            offset: whole.offset + start,
            len,
        };
        self.add(
            key,
            Entry {
                alias: true,
                resident: false,
                ..Entry::new(location, self.frame)
            },
        );
        self.add_alias(parent, key);
        Some(location)
    }

    /// Stores `words` under `key`. An existing entry is kept as it is,
    /// since equal keys mean equal content.
    pub fn insert(&mut self, key: ContentKey, words: &[u32]) -> Location {
        if let Some(entry) = self.entries.get(&key) {
            let (location, resident) = (entry.location, entry.resident);
            // The backend reserved the place but did not write it, so the words are
            // uploaded.
            if !resident && self.fill(key, words) && !words.is_empty() {
                self.pages[location.page as usize]
                    .mark_dirty(location.offset, location.offset + location.len);
            }
            self.touch(key);
            return location;
        }

        let location = self.reserve(key, words.len() as u32);
        let page = &mut self.pages[location.page as usize];
        page.words
            .get_mut(location.offset as usize, words.len())
            .copy_from_slice(words);
        if !words.is_empty() {
            page.mark_dirty(location.offset, location.offset + location.len);
        }
        self.entries.get_mut(&key).unwrap().resident = true;
        location
    }

    /// Stores `words` as a value of type `ty` under its
    /// [`ContentKey::of_data`], which is found while the words are copied:
    /// they are read once for both. An existing entry is kept as it is.
    pub fn insert_data(&mut self, ty: &TypeInfo, words: &[u32]) -> (ContentKey, Location) {
        /// Small enough for what was just copied to be hashed from cache.
        const HASHED: usize = 1 << 12;

        let location = self.alloc(words.len() as u32);
        let mut hasher = KeyHasher::new(0);
        hasher.write(ty.name);
        // What hashing a slice writes: its length, and then its bytes.
        hasher.0.write_usize(words.len());
        let target = self.pages[location.page as usize]
            .words
            .get_mut(location.offset as usize, words.len());
        for (target, source) in target.chunks_mut(HASHED).zip(words.chunks(HASHED)) {
            target.copy_from_slice(source);
            hasher.0.write(bytemuck::cast_slice(source));
        }
        let key = hasher.finish();

        if self.entries.contains_key(&key) {
            // The words were here already, the copy is not needed.
            self.free(location);
            return (key, self.insert(key, words));
        }
        self.used_words += location.len as u64;
        if !words.is_empty() {
            self.pages[location.page as usize]
                .mark_dirty(location.offset, location.offset + location.len);
        }
        self.add(
            key,
            Entry {
                resident: true,
                ..Entry::new(location, self.frame)
            },
        );
        (key, location)
    }

    /// Room for the value of `key`, to be written in place: a CPU kernel
    /// writes its outputs right where they are kept. Nothing else may be
    /// stored under `key` yet. [`Store::commit`] it once it is written.
    pub fn reserve_output(&mut self, key: ContentKey, len: u32) -> Location {
        // A hold is of the key, so it carries over to the new value.
        let holds = self.entries.get(&key).map_or(0, |entry| entry.holds);
        self.remove(key);
        let location = self.alloc(len);
        self.used_words += len as u64;
        self.add(
            key,
            Entry {
                resident: false,
                holds,
                ..Entry::new(location, self.frame)
            },
        );
        location
    }

    /// The words of a value reserved with [`Store::reserve_output`], to
    /// write it.
    ///
    /// # Safety
    ///
    /// Nothing else may read or write these words while the slice lives,
    /// and nothing may be evicted or removed meanwhile. Other values may
    /// be read meanwhile, see [`Store::words_unbound`].
    pub unsafe fn output_words<'a>(&self, location: Location) -> &'a mut [u32] {
        unsafe {
            self.pages[location.page as usize]
                .words
                .range_mut(location.offset as usize, location.len as usize)
        }
    }

    /// The words of a value, not bound to a borrow of the store.
    ///
    /// # Safety
    ///
    /// The value must not be removed, evicted or written while the slice
    /// lives. Other values may be reserved and written meanwhile.
    pub unsafe fn words_unbound<'a>(&self, location: Location) -> &'a [u32] {
        let words = self.pages[location.page as usize]
            .words
            .get(location.offset as usize, location.len as usize);
        unsafe { std::slice::from_raw_parts(words.as_ptr(), words.len()) }
    }

    /// Says that a value written in place is complete: it can be read,
    /// and a backend which mirrors the pages takes it over.
    pub fn commit(&mut self, key: ContentKey) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.resident = true;
            let location = entry.location;
            if location.len > 0 {
                self.pages[location.page as usize]
                    .mark_dirty(location.offset, location.offset + location.len);
            }
        }
    }

    /// Takes the value of `key` out, if it is here, and every alias into it.
    fn remove(&mut self, key: ContentKey) {
        self.remove_entry(key);
    }

    /// Takes the entry of `key` out, together with every alias into it, and
    /// frees what it owns. Returns how many entries that was.
    fn remove_entry(&mut self, key: ContentKey) -> usize {
        let Some(entry) = self.entries.remove(&key) else {
            return 0;
        };
        match entry.alias {
            false => {
                self.free(entry.location);
                self.used_words -= entry.location.len as u64;
            }
            true => {
                let parent = self.parents.remove(&key);
                if entry.holds > 0 {
                    self.remove_hold(parent.expect("an alias has a parent"));
                }
            }
        }
        if entry.has_bounds {
            self.bounds.remove(&key);
        }
        let mut removed = 1;
        if entry.has_aliases {
            for alias in self.aliases.remove(&key).into_iter().flatten() {
                // Only what still points into it: a key can come back as
                // something else.
                if self.parents.get(&alias) == Some(&key) {
                    removed += self.remove_entry(alias);
                }
            }
        }
        removed
    }

    /// A new entry, used in this frame.
    fn add(&mut self, key: ContentKey, entry: Entry) {
        self.entries.insert(key, entry);
        self.mark_used(key);
    }

    /// Lets `alias` go when `parent` does.
    fn add_alias(&mut self, parent: ContentKey, alias: ContentKey) {
        let Some(entry) = self.entries.get_mut(&parent) else {
            return;
        };
        entry.has_aliases = true;
        self.parents.insert(alias, parent);
        let aliases = self.aliases.entry(parent).or_default();
        // Aliases which are gone, or there twice, are only cleared out when
        // the list would grow anyway, so it costs as much as it grew.
        if aliases.len() == aliases.capacity() && !aliases.is_empty() {
            aliases.sort_unstable();
            aliases.dedup();
            aliases.retain(|alias| self.parents.get(alias) == Some(&parent));
        }
        aliases.push(alias);
    }

    /// Makes room for a value of `len` words which a backend computes and
    /// keeps on its side. The store knows where the value belongs, but not
    /// what it is until it gets [filled in](Store::fill).
    pub fn reserve(&mut self, key: ContentKey, len: u32) -> Location {
        if let Some(location) = self.touch(key) {
            return location;
        }

        let location = self.alloc(len);
        self.used_words += len as u64;
        self.add(key, Entry::new(location, self.frame));
        location
    }

    /// [`Store::reserve`] for many values at once, which go one after the
    /// other into as few ranges as fit into a page: a range is found once for
    /// all of them instead of once for each. Every value is freed on its own
    /// later, like any other. Pushes the location of each onto `locations`, in
    /// their order.
    pub fn reserve_many(&mut self, wanted: &[(ContentKey, u32)], locations: &mut Vec<Location>) {
        let start = locations.len();
        // What is here already keeps its place, the rest is unset so far.
        let mut missing = 0u64;
        for (key, len) in wanted {
            match self.touch(*key) {
                Some(location) => locations.push(location),
                None => {
                    locations.push(Location {
                        page: u32::MAX,
                        offset: 0,
                        len: *len,
                    });
                    missing += *len as u64;
                }
            }
        }
        if missing == 0 {
            // Values of no words, or all of them here.
            for (index, (key, len)) in wanted.iter().enumerate() {
                if locations[start + index].page == u32::MAX {
                    locations[start + index] = self.reserve(*key, *len);
                }
            }
            return;
        }

        let mut index = 0;
        while index < wanted.len() {
            // As many of the missing ones from here as fit into a page; one
            // longer than a page goes on its own.
            let mut end = index;
            let mut total = 0u32;
            while end < wanted.len() {
                let location = locations[start + end];
                let len = if location.page == u32::MAX {
                    location.len
                } else {
                    0
                };
                if total > 0 && total as u64 + len as u64 > self.page_words as u64 {
                    break;
                }
                total += len;
                end += 1;
            }
            let room = self.alloc(total);
            self.used_words += total as u64;
            let mut offset = room.offset;
            for at in index..end {
                if locations[start + at].page != u32::MAX {
                    continue;
                }
                let (key, len) = wanted[at];
                let location = Location {
                    page: room.page,
                    offset,
                    len,
                };
                offset += len;
                // Wanted twice: the first one has it.
                if let Some(entry) = self.entries.get(&key) {
                    locations[start + at] = entry.location;
                    self.free(location);
                    self.used_words -= len as u64;
                    continue;
                }
                locations[start + at] = location;
                self.add(key, Entry::new(location, self.frame));
            }
            index = end;
        }
    }

    /// Writes the value of a reserved entry which was brought over from
    /// the backend. Returns whether there was such an entry.
    pub fn fill(&mut self, key: ContentKey, words: &[u32]) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        if entry.location.len as usize != words.len() {
            return false;
        }
        entry.resident = true;
        let location = entry.location;
        // The backend has these words already, so they are not dirty.
        self.pages[location.page as usize]
            .words
            .get_mut(location.offset as usize, words.len())
            .copy_from_slice(words);
        true
    }

    pub fn words(&self, location: Location) -> &[u32] {
        self.pages[location.page as usize]
            .words
            .get(location.offset as usize, location.len as usize)
    }

    pub fn slice<T: DataType>(&self, location: Location) -> &[T] {
        debug_assert_eq!(location.len % T::INFO.words, 0);
        bytemuck::cast_slice(self.words(location))
    }

    /// The value of `key`, if it is here and not only on the backend.
    pub fn read<T: DataType>(&self, key: ContentKey) -> Option<&[T]> {
        let entry = self
            .entries
            .get(&key)
            .filter(|entry| self.resident(key, entry))?;
        Some(self.slice(entry.location))
    }

    /// Says that the value of `key` is in `bounds`, for as long as it is here. A
    /// box with a side which is no number is left out.
    pub fn set_bounds(&mut self, key: ContentKey, bounds: Bounds) {
        if let Some(entry) = self.entries.get_mut(&key)
            && bounds.is_finite()
        {
            entry.has_bounds = true;
            self.bounds.insert(key, bounds);
        }
    }

    /// A box the value of `key` is in, wherever the value itself is, if it is
    /// known. A part of a value is at least in the box of the whole.
    pub fn bounds(&self, key: ContentKey) -> Option<Bounds> {
        match self.bounds.get(&key) {
            Some(bounds) => Some(*bounds),
            None => self.bounds(*self.parents.get(&key)?),
        }
    }

    pub fn used_words(&self) -> u64 {
        self.used_words
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
