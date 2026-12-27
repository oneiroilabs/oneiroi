// The same as `block_hidden.wgsl` where nothing is left out for being hidden.

fn count_hidden_units(lane: u32, units: u32, pixels: f32) {}

fn count_hidden_references(lane: u32) {}

fn nothing_hidden() -> bool {
    return false;
}

fn remember_hidden(unit: Unit) {}
