// The direction of `normal` once `world`, rows, has put what it is on somewhere,
// of no length in particular: turned by the inverse transpose, times how much
// that grows volumes, which keeps it upright on what is stretched and outside
// of what is mirrored.
fn world_normal(world: mat3x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    let x = world[0].xyz;
    let y = world[1].xyz;
    let z = world[2].xyz;
    let across = cross(y, z);
    let turned = vec3<f32>(dot(across, normal), dot(cross(z, x), normal), dot(cross(x, y), normal));
    return select(turned, -turned, dot(x, across) < 0.0);
}
