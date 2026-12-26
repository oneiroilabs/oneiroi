// Where one of many values which are drawn at once is.
struct Place {
    world: PlaceRows,
    // How much longer that makes anything at most.
    growth: f32,
    // Which value it is.
    value: u32,
}

// One of those values. `place_word` reads the table all of this is in.
struct PlacedValue {
    // The word the rows of its references start at, or `NO_ROWS` for a value which
    // is no references to anything: it is a single one, where its place is.
    rows: u32,
    count: u32,
    // The number of its first group.
    groups: u32,
}

const NO_ROWS: u32 = 0xffffffffu;

fn place_float(at: u32) -> f32 {
    return bitcast<f32>(place_word(at));
}

fn place_at(offset: u32, index: u32) -> Place {
    let at = offset + index * PLACE_WORDS;
    return Place(
        place_rows(
            vec4<f32>(place_float(at), place_float(at + 1u), place_float(at + 2u), place_float(at + 3u)),
            vec4<f32>(place_float(at + 4u), place_float(at + 5u), place_float(at + 6u), place_float(at + 7u)),
            vec4<f32>(place_float(at + 8u), place_float(at + 9u), place_float(at + 10u), place_float(at + 11u)),
        ),
        place_float(at + 12u),
        place_word(at + 13u),
    );
}

fn placed_value(offset: u32, index: u32) -> PlacedValue {
    let at = offset + index * PLACED_VALUE_WORDS;
    return PlacedValue(place_word(at), place_word(at + 1u), place_word(at + 2u));
}
