//! Which references a view draws with one grid of steps for all of their patches.

use oneiroi_shaders::{GridChoice, Grids, GridsFor, Groups};

use super::{cull::THIN_REFERENCES, lod::MOST_LOOKED_AT, references::Referenced};

/// The grids for `referenced`, unless its patches are better looked at one by one.
pub(super) fn grids_of(
    referenced: &Referenced<'_>,
    error: f32,
    max_detail_level: u32,
    one_sided: bool,
) -> Option<Grids> {
    let detail = referenced.detail.as_ref()?;
    // A patch is a number of 30 bits, among those of all references in both
    // buffers.
    let numbered = u64::from(referenced.room) * 2 * u64::from(referenced.slots) < 1 << 30;
    let groups = Groups {
        count: referenced.group_count,
        elements: referenced.in_groups,
        slots: referenced.slots,
    };
    let wanted = GridsFor {
        error,
        most_steps: 1 << max_detail_level,
        most_cells: u32::MAX,
        one_sided,
        choice: GridChoice::Doubled,
    };
    let grids = numbered
        .then(|| Grids::new(detail, groups, wanted))
        .flatten()?;
    Some(match (referenced.quad, referenced.spheres) {
        // Quads take the place of a grid, so a few larger references would get more triangles
        // than they save.
        (Some(_), [sphere]) if sphere[3] > 0.0 && referenced.together() >= THIN_REFERENCES => {
            grids.with_quads(sphere[3])
        }
        _ => grids,
    })
}

/// For how many of `referenced` a view has room to look at their patches: the others
/// are drawn with the last of `grids`, if there are any.
pub(super) fn most_looked_at(referenced: &Referenced<'_>, grids: Option<&Grids>) -> u32 {
    match grids {
        Some(_) => referenced
            .room
            .min(MOST_LOOKED_AT / referenced.slots.max(1)),
        None => referenced.room,
    }
}
