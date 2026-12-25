//! The steps small copies are drawn with, every patch of a copy the same.
//!
//! Finding the detail of each patch takes a graphics card about 7 ns, far more
//! than drawing the few triangles of a small one. So the culling picks a grid
//! of steps for a whole copy, out of three which are known to be fine enough up
//! to some size, and only copies which are larger have their patches looked at.

use oneiroi_core::node::PatchDetail;

use oneiroi_shaders::{LOD_GRID_CELLS, LOD_GRIDS};

use super::{copies::Copied, cull::THIN_COPIES, lod::MOST_LOOKED_AT};

pub(super) const GRIDS: usize = LOD_GRIDS as usize;

/// [`Grids::scales`] where there are none.
pub(super) const NO_GRIDS: [f32; GRIDS] = [-1.0; GRIDS];

/// A shape with more patches than that is looked at patch by patch however
/// small it is: there are few copies of it, and some of it may be out of view.
const MOST_SLOTS: u32 = 1 << 14;

/// The next grid is not worth a list if it does not hold for copies this much
/// larger than the one before.
const LEAST_GAIN: f32 = 2.0;

/// Copies up to so many pixels across are drawn as a single quad each, if there is one
/// for their shape. From 12 to 24 pixels on hardly any copy is left which costs much,
/// and quads begin to show: see the design of drawing in the book. Only from
/// [`THIN_COPIES`] on: quads take the place of a grid, so a few larger copies would get
/// more triangles than the quads save.
const QUAD_PIXELS: f32 = 12.0;

/// A grid of steps, and how large a copy it is fine enough for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Grid {
    /// Steps along and across every patch, powers of two.
    pub(super) steps: [u32; 2],
    /// How many pixels a unit of the shape may have on screen.
    pub(super) scale: f32,
}

/// What a view draws small copies with, from few steps to many.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Grids {
    /// Where there are fewer, the last one is there again.
    pub(super) grids: [Grid; GRIDS],
    /// Whether the triangles go around the other way than the grid does. Of no
    /// meaning where both sides are drawn.
    pub(super) mirrored: bool,
    /// Whether the first grid is a single quad for each copy instead, see
    /// [`ShapeQuad`](oneiroi_core::node::ShapeQuad).
    pub(super) quads: bool,
}

/// How large a copy may be for `steps` to be no more than `error` pixels off:
/// for as many as `lod_look` of the shaders would ask for at most.
fn finest_scale(detail: &PatchDetail, steps: [u32; 2], error: f32) -> f32 {
    let steps = steps.map(|steps| steps as f32);
    // `lod_most_steps`: more than that a line of this length never gets.
    let limit = |way: usize| steps[way] * (128.0 * error).sqrt() / detail.longest_line[way];
    let bend = |way: usize| limit(way).max(steps[way] * steps[way] * error / detail.bend[way]);
    let twist = (limit(0).min(limit(1))).max(steps[0] * steps[1] * error / detail.twist);
    bend(0).min(bend(1)).min(twist)
}

impl Grids {
    /// The grids for a shape of `detail` which may be `error` pixels off, with at
    /// most `most_steps` each way. `None` if there is no grid for it.
    fn new(detail: &PatchDetail, error: f32, most_steps: u32) -> Option<Self> {
        let both = detail.least[0].max(detail.least[1]);
        let mut steps = match detail.crossed {
            true => [both, both],
            false => detail.least,
        };
        let fits = |steps: [u32; 2]| {
            steps[0] * steps[1] <= LOD_GRID_CELLS && steps[0].max(steps[1]) <= most_steps
        };
        debug_assert!(steps.iter().all(|steps| steps.is_power_of_two()));
        let mut grids = [None; GRIDS];
        let mut found = 0;
        while found < GRIDS && fits(steps) {
            let scale = finest_scale(detail, steps, error);
            let gain = match found {
                0 => 0.0,
                _ => scale / grids[found - 1].map_or(0.0, |grid: Grid| grid.scale),
            };
            if gain == 0.0 || gain >= LEAST_GAIN {
                grids[found] = Some(Grid { steps, scale });
                found += 1;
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
        let last = grids[found.checked_sub(1)?]?;
        Some(Self {
            grids: grids.map(|grid| grid.unwrap_or(last)),
            mirrored: detail.mirrored.unwrap_or(false),
            quads: false,
        })
    }

    /// The same, but copies of a shape of `radius` up to [`QUAD_PIXELS`] across are
    /// quads. They take the list of the first grid, so nothing else has to know: what
    /// is larger gets the coarsest grid which is fine enough beyond them, and the
    /// last one.
    fn with_quads(self, radius: f32) -> Self {
        let scale = QUAD_PIXELS / (2.0 * radius);
        let last = self.grids[GRIDS - 1];
        let next = self.grids.into_iter().find(|grid| grid.scale > scale);
        let beyond = |grid: Grid| Grid {
            scale: grid.scale.max(scale),
            ..grid
        };
        let quad = Grid {
            steps: [1, 1],
            scale,
        };
        Self {
            grids: [quad, beyond(next.unwrap_or(last)), beyond(last)],
            quads: true,
            ..self
        }
    }

    /// The grids for `copied`, unless its patches are better looked at one by one.
    pub(super) fn of(
        copied: &Copied<'_>,
        error: f32,
        max_level: u32,
        one_sided: bool,
    ) -> Option<Self> {
        let detail = copied.detail.as_ref()?;
        // Which way round is only known for all of them at once.
        let one_way = !one_sided || detail.mirrored.is_some();
        // Every copy is drawn as if its group was the longest one: that is only
        // cheap where they are about as long.
        let places = u64::from(copied.slots) * u64::from(copied.group_count.max(1));
        let full = u64::from(copied.in_groups) * 2 >= places;
        // A patch is a number of 30 bits, among those of all copies in both
        // buffers.
        let numbered = u64::from(copied.room) * 2 * u64::from(copied.slots) < 1 << 30;
        (one_way && full && numbered && copied.slots <= MOST_SLOTS)
            .then(|| Self::new(detail, error, 1 << max_level))
            .flatten()
            .map(|grids| match (copied.quad, copied.spheres) {
                (Some(_), [sphere])
                    if sphere[3] > 0.0
                        && copied.together() >= THIN_COPIES
                        && std::env::var_os("NO_QUADS").is_none() =>
                {
                    grids.with_quads(sphere[3])
                }
                _ => grids,
            })
    }

    /// [`CullArgs::grid_scales`](oneiroi_shaders::CullArgs::grid_scales).
    pub(super) fn scales(&self) -> [f32; GRIDS] {
        self.grids.map(|grid| grid.scale)
    }

    /// [`CopyArgs::grids`](oneiroi_shaders::CopyArgs::grids).
    pub(super) fn steps(&self) -> [u32; GRIDS] {
        self.grids.map(|grid| grid.steps[0] | grid.steps[1] << 16)
    }
}

/// For how many of `copied` a view has room to look at their patches: the others
/// are drawn with the last of `grids`, if there are any.
pub(super) fn most_looked_at(copied: &Copied<'_>, grids: Option<&Grids>) -> u32 {
    match grids {
        Some(_) => copied.room.min(MOST_LOOKED_AT / copied.slots.max(1)),
        None => copied.room,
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
                let grids = Grids::new(&detail, error, 64).unwrap().grids;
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
    fn copies_too_large_for_quads_get_the_coarsest_grid_which_is_fine_enough() {
        let grids = Grids::new(&LEAF, 0.5, 64).unwrap();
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
        let grids = Grids::new(&flat, 0.5, 64).unwrap();
        let all = Grid {
            steps: [1, 1],
            scale: f32::INFINITY,
        };
        assert_eq!(grids.grids, [all; GRIDS]);
    }

    #[test]
    fn edges_which_meet_crosswise_get_the_same_steps() {
        let crossed = PatchDetail {
            crossed: true,
            ..LEAF
        };
        let grids = Grids::new(&crossed, 0.5, 64).unwrap();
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
        let grids = Grids::new(&torus, 0.5, 64).unwrap();
        for grid in grids.grids {
            assert!(grid.steps[0] * grid.steps[1] <= LOD_GRID_CELLS);
        }
        assert_eq!(Grids::new(&torus, 0.5, 2), None);
    }
}
