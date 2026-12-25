//! Which copies a view draws with one grid of steps for all of their patches.

use oneiroi_shaders::{GridChoice, Grids, GridsFor, Groups};

use super::{copies::Copied, cull::THIN_COPIES, lod::MOST_LOOKED_AT};

/// The grids for `copied`, unless its patches are better looked at one by one.
pub(super) fn grids_of(
    copied: &Copied<'_>,
    error: f32,
    max_level: u32,
    one_sided: bool,
) -> Option<Grids> {
    let detail = copied.detail.as_ref()?;
    // A patch is a number of 30 bits, among those of all copies in both
    // buffers.
    let numbered = u64::from(copied.room) * 2 * u64::from(copied.slots) < 1 << 30;
    let groups = Groups {
        count: copied.group_count,
        elements: copied.in_groups,
        slots: copied.slots,
    };
    let wanted = GridsFor {
        error,
        most_steps: 1 << max_level,
        most_cells: u32::MAX,
        one_sided,
        choice: GridChoice::Doubled,
    };
    let grids = numbered
        .then(|| Grids::new(detail, groups, wanted))
        .flatten()?;
    Some(match (copied.quad, copied.spheres) {
        // Quads take the place of a grid, so a few larger copies would get more triangles
        // than they save.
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

/// For how many of `copied` a view has room to look at their patches: the others
/// are drawn with the last of `grids`, if there are any.
pub(super) fn most_looked_at(copied: &Copied<'_>, grids: Option<&Grids>) -> u32 {
    match grids {
        Some(_) => copied.room.min(MOST_LOOKED_AT / copied.slots.max(1)),
        None => copied.room,
    }
}
