// How far the planes beside, above and below what the camera sees reach for each unit of
// space, and how long the rows for x, y and w of its matrix are.
struct Sight {
    sides: vec4<f32>,
    lengths: vec3<f32>,
}

// Where something is on screen: x, y and w of `view_projection * center`. All of what
// is asked about a sphere starts from it, and from how long the rows of the matrix are:
// those are the same for every reference, so they come with the arguments.
fn sight_of(center: vec3<f32>) -> vec3<f32> {
    return (args.view_projection * vec4<f32>(center, 1.0)).xyw;
}

// Whether a sphere around what is at `at` is entirely beside what the camera sees.
fn outside(at: vec3<f32>, radius: f32) -> bool {
    let sides = vec4<f32>(at.z + at.x, at.z - at.x, at.z + at.y, at.z - at.y);
    return any(sides < -radius * args.sight.sides) || at.z < -radius * args.sight.lengths.z;
}
