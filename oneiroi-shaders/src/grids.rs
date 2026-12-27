//! The steps small references are drawn with, every patch of a reference the same.
//!
//! Finding the detail of each patch takes a graphics card about 7 ns, far more
//! than drawing the few triangles of a small one. So the culling picks a grid
//! of steps for a whole reference, out of a few which are known to be fine enough up
//! to some size, and only references which are larger have their patches looked at.

use oneiroi_core::node::PatchDetail;

use super::{LOD_GRID_CELLS, LOD_GRIDS, MOST_GRIDS, PIECE_GRIDS, REFERENCE_STRIPS};

const GRIDS: usize = LOD_GRIDS as usize;

/// [`Grids::scales`] where there are none.
pub const NO_GRIDS: [f32; MOST_GRIDS] = [-1.0; MOST_GRIDS];

/// A shape with more patches than that is looked at patch by patch however
/// small it is: there are few references to it, and some of it may be out of view.
const MOST_SLOTS: u32 = 1 << 14;

/// The next grid is not worth a list if it does not hold for references this much
/// larger than the one before.
const LEAST_GAIN: f32 = 2.0;

/// What looking at a patch costs, in cells which could be drawn instead.
const LOOK_CELLS: f32 = 25.0;

/// References up to so many pixels across are drawn as a single quad each, if there is one
/// for their shape. From 12 to 24 pixels on hardly any reference is left which costs much,
/// and quads begin to show: see the design of drawing in the book.
pub const QUAD_PIXELS: f32 = 12.0;

/// A grid of steps, and how large a reference it is fine enough for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    /// Steps along and across every patch.
    pub steps: [u32; 2],
    /// How many pixels a unit of the shape may have on screen.
    pub scale: f32,
}

/// What a view draws small references with, from few steps to many.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grids {
    /// Where there are fewer, the last one is there again.
    pub grids: [Grid; MOST_GRIDS],
    /// Whether the triangles go around the other way than the grid does. Of no
    /// meaning where both sides are drawn.
    pub mirrored: bool,
    /// Whether the first grid is a single quad for each reference instead, see
    /// [`ShapeQuad`](oneiroi_core::node::ShapeQuad).
    pub quads: bool,
}

/// How large a reference may be for `steps` to be no more than `error` pixels off:
/// for as many as `lod_look` of the shaders would ask for at most.
fn finest_scale(detail: &PatchDetail, steps: [u32; 2], error: f32) -> f32 {
    let steps = steps.map(|steps| steps as f32);
    // `lod_most_steps`: more than that a line of this length never gets.
    let limit = |way: usize| steps[way] * (128.0 * error).sqrt() / detail.longest_line[way];
    let bend = |way: usize| limit(way).max(steps[way] * steps[way] * error / detail.bend[way]);
    let twist = (limit(0).min(limit(1))).max(steps[0] * steps[1] * error / detail.twist);
    bend(0).min(bend(1)).min(twist)
}

/// How many elements the groups of a shape have.
#[derive(Debug, Clone, Copy)]
pub struct Groups {
    pub count: u32,
    /// All of them together.
    pub elements: u32,
    /// The longest one.
    pub slots: u32,
}

/// Which grids a view has.
#[derive(Debug, Clone, Copy)]
pub enum GridChoice {
    /// Up to [`LOD_GRIDS`], each with twice the steps of the one before or more. All steps
    /// are powers of two.
    Doubled,
    /// Up to [`PIECE_GRIDS`] with any of the steps of [`REFERENCE_STRIPS`]: those which take
    /// the fewest cells for references spread evenly over the ground around the camera. The
    /// farthest ones have `smallest` pixels for a unit of the shape, and the closest which
    /// are drawn as a whole `largest`.
    Spread { smallest: f32, largest: f32 },
}

/// What the grids of a view have to be like.
#[derive(Debug, Clone, Copy)]
pub struct GridsFor {
    /// How many pixels a surface may be off.
    pub error: f32,
    /// How many steps a patch can have each way.
    pub most_steps: u32,
    /// How many cells all patches of a reference can have together.
    pub most_cells: u32,
    /// Whether only the front is drawn.
    pub one_sided: bool,
    pub choice: GridChoice,
}

impl Grid {
    fn cells(&self) -> f32 {
        (self.steps[0] * self.steps[1]) as f32
    }
}

/// All grids with the steps of [`REFERENCE_STRIPS`] which hold for larger references than any with
/// as few cells, from few to many.
fn worth_having(detail: &PatchDetail, error: f32, most_cells: u32) -> Vec<Grid> {
    let ways = REFERENCE_STRIPS.into_iter();
    let all = ways.flat_map(|along| REFERENCE_STRIPS.map(|across| [along, across]));
    let mut grids: Vec<_> = all
        .filter(|[along, across]| {
            let enough = *along >= detail.least[0] && *across >= detail.least[1];
            enough && along * across <= most_cells && (!detail.crossed || along == across)
        })
        .map(|steps| Grid {
            steps,
            scale: finest_scale(detail, steps, error),
        })
        .collect();
    grids.sort_by(|a, b| {
        a.cells()
            .total_cmp(&b.cells())
            .then(b.scale.total_cmp(&a.scale))
    });
    let mut largest = 0.0;
    grids.retain(|grid| {
        let larger = grid.scale > largest;
        largest = grid.scale.max(largest);
        larger
    });
    grids
}

impl Grids {
    /// The grids for references to a shape of `groups` with this `detail`, unless its patches
    /// are better looked at one by one.
    pub fn new(detail: &PatchDetail, groups: Groups, wanted: GridsFor) -> Option<Self> {
        // Which way round is only known for all of them at once.
        let one_way = !wanted.one_sided || detail.mirrored.is_some();
        // Every reference is drawn as if its group was the longest one: that is only
        // cheap where they are about as long.
        let places = u64::from(groups.slots) * u64::from(groups.count.max(1));
        let full = u64::from(groups.elements) * 2 >= places;
        let most_cells = (wanted.most_cells / groups.slots.max(1)).min(LOD_GRID_CELLS);
        if !one_way || !full || groups.slots > MOST_SLOTS {
            return None;
        }
        match wanted.choice {
            GridChoice::Doubled => Self::of(detail, wanted.error, wanted.most_steps, most_cells),
            GridChoice::Spread { smallest, largest } => {
                Self::spread(detail, wanted.error, most_cells, [smallest, largest])
            }
        }
    }

    /// `grids` from few steps to many, of which there is at least one.
    fn made_of(grids: &[Grid], detail: &PatchDetail) -> Option<Self> {
        let last = grids.last()?;
        Some(Self {
            grids: std::array::from_fn(|at| *grids.get(at).unwrap_or(last)),
            mirrored: detail.mirrored.unwrap_or(false),
            quads: false,
        })
    }

    /// See [`GridChoice::Spread`].
    fn spread(
        detail: &PatchDetail,
        error: f32,
        most_cells: u32,
        [smallest, largest]: [f32; 2],
    ) -> Option<Self> {
        let grids = worth_having(detail, error, most_cells);
        // `least[at]`: what references cost which are too large for the grid before `at`, with
        // as many more grids as there were rounds, and which of them is the next. Without
        // any more, their patches are looked at and drawn with about as many cells as the
        // last grid has.
        let before = |at: usize| match at {
            0 => smallest,
            at => grids[at - 1].scale.max(smallest),
        };
        // Farther references are smaller and more, so of those which are at least `scale` there
        // are about as many as this.
        let references = |scale: f32| match scale < largest {
            true => scale.powi(-2),
            false => 0.0,
        };
        let looked = |at: usize| match at {
            0 => f32::INFINITY,
            at => (LOOK_CELLS + grids[at - 1].cells()) * references(before(at)),
        };
        let none = |at: usize| (looked(at), usize::MAX);
        let mut rounds = vec![(0..=grids.len()).map(none).collect::<Vec<_>>()];
        for round in 0..PIECE_GRIDS as usize {
            let least = |at: usize| {
                let with = |next: usize| {
                    let drawn = references(before(at)) - references(before(next + 1));
                    (
                        grids[next].cells() * drawn + rounds[round][next + 1].0,
                        next,
                    )
                };
                let costs = (at..grids.len()).map(with);
                costs.fold(none(at), |a, b| if b.0 < a.0 { b } else { a })
            };
            rounds.push((0..=grids.len()).map(least).collect());
        }
        let mut picked = Vec::new();
        let mut at = 0;
        for round in rounds.iter().skip(1).rev() {
            let Some(&grid) = grids.get(round[at].1) else {
                break;
            };
            picked.push(grid);
            at = round[at].1 + 1;
        }
        Self::made_of(&picked, detail)
    }

    /// The grids for a shape of `detail` which may be `error` pixels off, with at
    /// most `most_steps` each way and `most_cells` for a patch. `None` if there is no
    /// grid for it.
    fn of(detail: &PatchDetail, error: f32, most_steps: u32, most_cells: u32) -> Option<Self> {
        let both = detail.least[0].max(detail.least[1]);
        let mut steps = match detail.crossed {
            true => [both, both],
            false => detail.least,
        };
        let fits = |steps: [u32; 2]| {
            steps[0] * steps[1] <= most_cells && steps[0].max(steps[1]) <= most_steps
        };
        debug_assert!(steps.iter().all(|steps| steps.is_power_of_two()));
        let mut grids: Vec<Grid> = Vec::with_capacity(GRIDS);
        while grids.len() < GRIDS && fits(steps) {
            let scale = finest_scale(detail, steps, error);
            let worth = |last: &Grid| scale >= last.scale * LEAST_GAIN;
            if grids.last().is_none_or(worth) {
                grids.push(Grid { steps, scale });
            }
            if scale == f32::INFINITY {
                break;
            }
            // Twice as many the way which gains most by it.
            let twice = [[steps[0] * 2, steps[1]], [steps[0], steps[1] * 2]];
            let [along, across] = twice.map(|steps| finest_scale(detail, steps, error));
            steps = match (detail.crossed, along == across) {
                (true, _) | (false, true) => steps.map(|steps| steps * 2),
                (false, false) if along > across => twice[0],
                (false, false) => twice[1],
            };
        }
        Self::made_of(&grids, detail)
    }

    /// The same, but references to a shape of `radius` up to [`QUAD_PIXELS`] across are
    /// quads. They take the list of the first grid, so nothing else has to know: what
    /// is larger gets the coarsest grid which is fine enough beyond them, and the
    /// last one.
    pub fn with_quads(self, radius: f32) -> Self {
        let scale = QUAD_PIXELS / (2.0 * radius);
        let last = self.grids[MOST_GRIDS - 1];
        let next = self.grids.into_iter().find(|grid| grid.scale > scale);
        let next = next.unwrap_or(last);
        let beyond = |grid: Grid| Grid {
            scale: grid.scale.max(scale),
            ..grid
        };
        let quad = Grid {
            steps: [1, 1],
            scale,
        };
        Self {
            grids: std::array::from_fn(|at| match at {
                0 => quad,
                1 => beyond(next),
                _ => beyond(last),
            }),
            quads: true,
            ..self
        }
    }

    /// How many different ones there are, from the first on.
    pub fn count(&self) -> u32 {
        let next = self.grids.windows(2);
        1 + next.take_while(|grids| grids[0] != grids[1]).count() as u32
    }

    /// [`CullArgs::grid_scales`](super::CullArgs::grid_scales).
    pub fn scales(&self) -> [f32; MOST_GRIDS] {
        self.grids.map(|grid| grid.scale)
    }

    /// [`ReferenceArgs::grids`](super::ReferenceArgs::grids).
    pub fn steps(&self) -> [u32; MOST_GRIDS] {
        self.grids.map(|grid| grid.steps[0] | grid.steps[1] << 16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAF: PatchDetail = PatchDetail {
        bend: [0.04, 0.0],
        twist: 0.01,
        laid_twist: 0.01,
        longest_line: [0.2, 0.07],
        least: [2, 1],
        crossed: false,
        mirrored: Some(false),
    };

    /// `lod_look` of the shaders for something of this size, but without what
    /// it leaves out: how many steps it asks for, and how many cells.
    fn wanted(detail: &PatchDetail, scale: f32, error: f32) -> ([f32; 2], f32) {
        let steps = [0, 1].map(|way| {
            let limit = detail.longest_line[way] * scale / (128.0 * error).sqrt();
            (detail.bend[way] * scale / error).sqrt().min(limit)
        });
        (steps, detail.twist * scale / error)
    }

    #[test]
    fn every_grid_is_fine_enough_up_to_its_size_and_not_beyond() {
        let bent = PatchDetail {
            bend: [0.02, 0.05],
            least: [1, 1],
            ..LEAF
        };
        let twisted = PatchDetail {
            twist: 0.3,
            laid_twist: 0.3,
            least: [1, 1],
            ..LEAF
        };
        for detail in [LEAF, bent, twisted] {
            for error in [0.25, 0.5, 2.0] {
                let grids = Grids::of(&detail, error, 64, LOD_GRID_CELLS).unwrap().grids;
                assert_eq!(grids[0].steps, detail.least);
                assert!(grids[1].scale >= 2.0 * grids[0].scale, "{grids:?}");
                assert!(grids[2].scale >= 2.0 * grids[1].scale, "{grids:?}");
                for grid in grids {
                    let steps = grid.steps.map(|steps| steps as f32);
                    let enough = |scale: f32| {
                        let (lines, cells) = wanted(&detail, scale, error);
                        let limit = [0, 1]
                            .map(|way| detail.longest_line[way] * scale / (128.0 * error).sqrt());
                        let round = steps[0] >= limit[0] && steps[1] >= limit[1];
                        steps[0] >= lines[0]
                            && steps[1] >= lines[1]
                            && (steps[0] * steps[1] >= cells || round)
                    };
                    assert!(enough(grid.scale * 0.999), "{detail:?} {grid:?}");
                    assert!(!enough(grid.scale * 1.001), "{detail:?} {grid:?}");
                }
            }
        }
    }

    #[test]
    fn spread_grids_take_the_fewest_cells_there_are() {
        let twisted = PatchDetail {
            bend: [0.08, 0.02],
            twist: 0.03,
            least: [1, 1],
            ..LEAF
        };
        let crossed = PatchDetail {
            crossed: true,
            ..twisted
        };
        let round = PatchDetail {
            least: [2, 4],
            ..twisted
        };
        for detail in [LEAF, twisted, crossed, round] {
            for smallest in [1.0, 100.0] {
                let all = worth_having(&detail, 0.5, LOD_GRID_CELLS);
                // What all references take with these, as `Grids::spread` has it.
                let cost = |grids: &[Grid]| {
                    let references = |scale: f32| scale.max(smallest).powi(-2);
                    let mut from = smallest;
                    let mut cost = 0.0;
                    for grid in grids {
                        cost += grid.cells() * (references(from) - references(grid.scale));
                        from = grid.scale;
                    }
                    let last = grids.last().map_or(f32::INFINITY, Grid::cells);
                    cost + (LOOK_CELLS + last) * references(from)
                };
                let least = (1u32..1 << all.len())
                    .filter(|picked| picked.count_ones() <= PIECE_GRIDS)
                    .map(|picked| {
                        let grids = all.iter().enumerate();
                        let grids = grids.filter(|(at, _)| picked >> at & 1 == 1);
                        cost(&grids.map(|(_, grid)| *grid).collect::<Vec<_>>())
                    })
                    .fold(f32::INFINITY, f32::min);
                let range = [smallest, f32::INFINITY];
                let grids = Grids::spread(&detail, 0.5, LOD_GRID_CELLS, range).unwrap();
                let count = grids.count() as usize;
                let last = grids.grids[count - 1];
                assert!(grids.grids[count..].iter().all(|grid| *grid == last));
                let grids = &grids.grids[..count];
                assert!(grids.len() <= PIECE_GRIDS as usize);
                assert!(cost(grids) <= least * 1.0001, "{detail:?} {grids:?}");
                for grid in grids {
                    assert_eq!(grid.scale, finest_scale(&detail, grid.steps, 0.5));
                    assert!((0..2).all(|way| grid.steps[way] >= detail.least[way]));
                    assert!(!detail.crossed || grid.steps[0] == grid.steps[1]);
                }
            }
        }
        // Some steps no power of two has are among them.
        let grids = Grids::spread(&twisted, 0.5, LOD_GRID_CELLS, [1.0, f32::INFINITY]).unwrap();
        let odd = |grid: &Grid| grid.steps.iter().any(|steps| !steps.is_power_of_two());
        assert!(grids.grids.iter().any(odd), "{grids:?}");
    }

    #[test]
    fn spread_grids_leave_out_what_no_reference_is_large_enough_for() {
        let spread =
            |detail, largest| Grids::spread(detail, 0.5, LOD_GRID_CELLS, [1.0, largest]).unwrap();
        let all = spread(&LEAF, f32::INFINITY);
        assert_eq!(all.count(), PIECE_GRIDS);
        // References up to where the first grid is enough need no other.
        let first = worth_having(&LEAF, 0.5, LOD_GRID_CELLS)[0];
        let one = spread(&LEAF, first.scale);
        assert_eq!((one.count(), one.grids[0]), (1, first));
        // Beyond it they do, and no more than that.
        let more = spread(&LEAF, first.scale * 2.0);
        let holds = |grid: &Grid| grid.scale >= first.scale * 2.0;
        let grids = &more.grids[..more.count() as usize];
        assert!(grids.len() > 1 && holds(&grids[grids.len() - 1]));
        assert!(!grids[..grids.len() - 1].iter().any(holds));
        // Flat, but only almost, as rounding leaves it.
        let flat = PatchDetail {
            bend: [1e-6; 2],
            twist: 1e-6,
            least: [1, 1],
            ..LEAF
        };
        assert_eq!(spread(&flat, 1000.0).count(), 1);
    }

    #[test]
    fn references_too_large_for_quads_get_the_coarsest_grid_which_is_fine_enough() {
        let grids = Grids::of(&LEAF, 0.5, 64, LOD_GRID_CELLS).unwrap();
        // A small shape is still a quad where its second grid would do, a large one
        // only where the first one would.
        for radius in [0.01, 0.1, 1.0, 10.0] {
            let with = grids.with_quads(radius);
            let quad = with.grids[0];
            assert!(with.quads);
            assert_eq!(quad.scale * 2.0 * radius, QUAD_PIXELS);
            for scale in [0.5, 1.01, 2.0, 8.0, 100.0].map(|times| times * quad.scale) {
                let picked = |grids: &Grids| {
                    let mut all = grids.grids.into_iter();
                    all.find(|grid| scale <= grid.scale).map(|grid| grid.steps)
                };
                let (before, now) = (picked(&grids), picked(&with));
                match scale <= quad.scale {
                    true => assert_eq!(now, Some(quad.steps)),
                    // Never coarser than it would be without quads.
                    false => match (before, now) {
                        (Some(before), Some(now)) => {
                            assert!(now[0] >= before[0] && now[1] >= before[1]);
                        }
                        (Some(_), None) => panic!("{scale} is looked at for {radius}"),
                        (None, now) => assert_eq!(now, None),
                    },
                }
            }
        }
    }

    #[test]
    fn a_flat_shape_has_one_grid_for_every_size() {
        let flat = PatchDetail {
            bend: [0.0; 2],
            twist: 0.0,
            laid_twist: 0.0,
            least: [1, 1],
            ..LEAF
        };
        let grids = Grids::of(&flat, 0.5, 64, LOD_GRID_CELLS).unwrap();
        let all = Grid {
            steps: [1, 1],
            scale: f32::INFINITY,
        };
        assert_eq!(grids.grids, [all; MOST_GRIDS]);
    }

    #[test]
    fn edges_which_meet_crosswise_get_the_same_steps() {
        let crossed = PatchDetail {
            crossed: true,
            ..LEAF
        };
        let grids = Grids::of(&crossed, 0.5, 64, LOD_GRID_CELLS).unwrap();
        for grid in grids.grids {
            assert_eq!(grid.steps[0], grid.steps[1]);
        }
        assert_eq!(grids.grids[0].steps, [2, 2]);
    }

    #[test]
    fn no_grid_is_finer_than_allowed() {
        // Goes around something both ways, as a torus does.
        let torus = PatchDetail {
            bend: [1.0; 2],
            least: [4, 4],
            ..LEAF
        };
        let grids = Grids::of(&torus, 0.5, 64, LOD_GRID_CELLS).unwrap();
        for grid in grids.grids {
            assert!(grid.steps[0] * grid.steps[1] <= LOD_GRID_CELLS);
        }
        assert_eq!(Grids::of(&torus, 0.5, 2, LOD_GRID_CELLS), None);
    }

    #[test]
    fn a_reference_never_has_more_cells_than_can_be_drawn_at_once() {
        let groups = |slots, elements| Groups {
            count: 2,
            elements,
            slots,
        };
        let wanted = GridsFor {
            error: 0.5,
            most_steps: 64,
            most_cells: 1000,
            one_sided: true,
            choice: GridChoice::Doubled,
        };
        // 2 cells for each patch are the least of a leaf.
        for (slots, there) in [(100, true), (500, true), (501, false)] {
            let grids = Grids::new(&LEAF, groups(slots, slots * 2), wanted);
            assert_eq!(grids.is_some(), there, "{slots}");
            for grid in grids.iter().flat_map(|grids| &grids.grids) {
                assert!(grid.steps[0] * grid.steps[1] * slots <= 1000);
            }
        }
        // Most of what is drawn would be empty.
        assert_eq!(Grids::new(&LEAF, groups(100, 99), wanted), None);
        assert!(Grids::new(&LEAF, groups(100, 100), wanted).is_some());
    }

    #[test]
    fn it_has_to_be_known_which_side_of_a_patch_is_seen() {
        let unknown = PatchDetail {
            mirrored: None,
            ..LEAF
        };
        let groups = Groups {
            count: 1,
            elements: 1,
            slots: 1,
        };
        for one_sided in [false, true] {
            let wanted = GridsFor {
                error: 0.5,
                most_steps: 64,
                most_cells: u32::MAX,
                one_sided,
                choice: GridChoice::Doubled,
            };
            assert_eq!(Grids::new(&unknown, groups, wanted).is_none(), one_sided);
        }
    }
}
