// `place_rows.wgsl` for a language which has no matrices but square ones.
alias PlaceRows = mat4x4<f32>;

fn place_rows(x: vec4<f32>, y: vec4<f32>, z: vec4<f32>) -> PlaceRows {
    return PlaceRows(x, y, z, vec4<f32>(0.0, 0.0, 0.0, 1.0));
}

fn place_point(world: PlaceRows, position: vec3<f32>) -> vec3<f32> {
    return (vec4<f32>(position, 1.0) * world).xyz;
}
