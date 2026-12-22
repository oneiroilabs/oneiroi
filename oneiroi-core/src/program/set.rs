//! Every program of an application, which can only call those added before it.

use crate::program::{OpKind, Program, ProgramId};

/// Every program of an application. A program can only call programs which
/// were added before it, so calls can never form a cycle.
///
/// An id is never handed out twice, also not after its program was removed:
/// only its place is, so all of it stays as small as the programs there are.
#[derive(Debug, Default)]
pub struct ProgramSet {
    places: Vec<Place>,
    /// The places without a program.
    free: Vec<u32>,
}

#[derive(Debug, Default)]
struct Place {
    generation: u32,
    program: Option<Program>,
}

impl ProgramSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, program: Program) -> ProgramId {
        let index = self.free.pop().unwrap_or_else(|| {
            self.places.push(Place::default());
            self.places.len() as u32 - 1
        });
        let place = &mut self.places[index as usize];
        place.program = Some(program);
        ProgramId {
            index,
            generation: place.generation,
        }
    }

    /// The program with this [`Program::hash`], if there is one.
    pub fn find(&self, hash: u64) -> Option<ProgramId> {
        self.iter()
            .find(|(_, program)| program.hash == hash)
            .map(|(id, _)| id)
    }

    /// Panics when the program was removed.
    pub fn get(&self, id: ProgramId) -> &Program {
        self.try_get(id).expect("the program was removed")
    }

    pub fn try_get(&self, id: ProgramId) -> Option<&Program> {
        let place = self.places.get(id.index as usize)?;
        place
            .program
            .as_ref()
            .filter(|_| place.generation == id.generation)
    }

    pub fn contains(&self, id: ProgramId) -> bool {
        self.try_get(id).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (ProgramId, &Program)> {
        self.places.iter().enumerate().filter_map(|(index, place)| {
            let id = ProgramId {
                index: index as u32,
                generation: place.generation,
            };
            Some((id, place.program.as_ref()?))
        })
    }

    /// The programs `id` calls directly.
    fn callees(&self, id: ProgramId) -> impl Iterator<Item = ProgramId> + '_ {
        self.try_get(id)
            .into_iter()
            .flat_map(|program| program.ops.iter())
            .filter_map(|op| match op.kind {
                OpKind::Call(callee) | OpKind::ForEach { callee, .. } => Some(callee),
                OpKind::Node(_) | OpKind::Join { .. } | OpKind::Slice { .. } => None,
            })
    }

    /// Removes every program which is neither one of `roots` nor called by
    /// one of them, however indirect. Returns how many were removed.
    ///
    /// The roots are the programs something outside still holds on to:
    /// the ones with instances, and the ones graphs currently lower to.
    /// An instance of a removed program must not be evaluated again.
    pub fn retain(&mut self, roots: impl IntoIterator<Item = ProgramId>) -> usize {
        let mut used = vec![false; self.places.len()];
        let mut open: Vec<_> = roots.into_iter().collect();
        while let Some(id) = open.pop() {
            if self.contains(id) && !std::mem::replace(&mut used[id.index as usize], true) {
                open.extend(self.callees(id));
            }
        }

        let before = self.free.len();
        for (index, (place, used)) in self.places.iter_mut().zip(used).enumerate() {
            if !used && place.program.take().is_some() {
                place.generation += 1;
                self.free.push(index as u32);
            }
        }
        self.free.len() - before
    }

    /// How many programs there are right now.
    pub fn len(&self) -> usize {
        self.places.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
