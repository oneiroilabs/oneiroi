// Where a reference to a shape goes, the same as `Placement` on the CPU.
struct Placement {
    // Its columns are where x, y and z of the shape go.
    rotation: mat3x3<f32>,
    scale: f32,
    offset: vec3<f32>,
}
