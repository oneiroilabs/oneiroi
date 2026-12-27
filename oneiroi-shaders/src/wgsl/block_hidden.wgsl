// What the culling of blocks does besides where it leaves out what is hidden, see
// `occlusion.wgsl`.

// Counts what of `units` which are hidden would be drawn, were they not.
fn count_hidden_units(lane: u32, units: u32, pixels: f32) {
    if (lane % 8u != 0u) {
        return;
    }
    let part = thin_part_of(pixels, args.thin_pixels, least_for(pixels, THIN_LEAST));
    let drawn = select(part, 1.0, pixels >= args.thin_pixels);
    count_hidden(u32(min(drawn, 1.0) * f32(args.sections.rows * units) * 8.0));
}

fn count_hidden_references(lane: u32) {
    if (lane == 0u) {
        count_hidden(64u);
    }
}

// Whether there is nothing to do.
fn nothing_hidden() -> bool {
    return all_drawn_before();
}

// Finds whether the first culling left out all of a unit. No packet of it says so.
fn remember_hidden(unit: Unit) {
    if (occlusion_frame.test == TEST_NOW) {
        let section = clusters[args.clusters + unit.section];
        left_out_cluster(cluster_at(section, unit.place));
    }
}
