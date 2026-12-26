// Fewer but larger references far away: leaves and blossoms of a few pixels each
// say no more than half as many which cover as much. Which ones stay
// follows from a number of each reference, so coming closer only adds some, and
// none ever jumps.

// The least part of the references which stay if there is room for them: the others are drawn four times
// as large then, and get smaller again from there on.
const THIN_LEAST: f32 = 0.0625;

// How much of the references grows in at a time, against those which are there.
const THIN_GROWING: f32 = 0.25;

// How many times its size the reference at `place` is drawn at, which is `pixels` across: 0
// if it is left out. On average all references cover as much as they would
// without it. Places are from 0 for the first reference to stay to 1 for the last.
fn thinned_size(place: f32, pixels: f32) -> f32 {
    if (pixels >= thin_pixels()) {
        return 1.0;
    }
    let part = thin_part(pixels);
    let grown = clamp((part / place - 1.0) / THIN_GROWING, 0.0, 1.0);
    // The area of all of them together, with 1 for each at its own size: those
    // before `full` are grown, the others partly.
    let full = part / (1.0 + THIN_GROWING);
    let last = min(part, 1.0);
    let partly = (thin_area(last / part) - thin_area(full / part)) * part / (THIN_GROWING * THIN_GROWING);
    return grown / sqrt(full + partly);
}

// Whether the reference at `place` is left out if it is `pixels` across, and so is it if it is
// smaller.
fn thinned_out(place: f32, pixels: f32) -> bool {
    return pixels < thin_pixels() && thin_part(pixels) <= place;
}

// The part of the references `pixels` across which stay: those are about
// `thin_pixels` across. A bit more than all where it starts, so that the last
// ones are grown in by then.
fn thin_part(pixels: f32) -> f32 {
    return thin_part_of(pixels, thin_pixels(), thin_least(pixels));
}

fn thin_part_of(pixels: f32, from_pixels: f32, least: f32) -> f32 {
    let side = pixels / from_pixels;
    return max((1.0 + THIN_GROWING) * side * side, least);
}

// The place of reference `index` of those which have no order of their own. Not `pcg(index)`: a
// material colours references by that number, and only those of some colours would stay.
fn thin_place(index: u32) -> f32 {
    return (f32(pcg(~index) >> 8u) + 0.5) / 16777216.0;
}

// What `(1 / x - 1)^2` adds up to, up to `x`.
fn thin_area(x: f32) -> f32 {
    return x - 1.0 / x - 2.0 * log(x);
}
