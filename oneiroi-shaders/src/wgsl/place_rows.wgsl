// From where a value is itself into the world, as rows.
alias PlaceRows = mat3x4<f32>;

fn place_rows(x: vec4<f32>, y: vec4<f32>, z: vec4<f32>) -> PlaceRows {
    return PlaceRows(x, y, z);
}

fn place_point(world: PlaceRows, position: vec3<f32>) -> vec3<f32> {
    return vec4<f32>(position, 1.0) * world;
}
