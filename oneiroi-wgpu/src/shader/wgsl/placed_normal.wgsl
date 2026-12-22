// The direction of `normal` in the world, of no length in particular: turned
// by the inverse transpose of `args.world`, times how much that grows
// volumes, which keeps it upright on what is stretched and outside of what is
// mirrored.
fn placed_normal(normal: vec3<f32>) -> vec3<f32> {
    let x = args.world[0].xyz;
    let y = args.world[1].xyz;
    let z = args.world[2].xyz;
    let across = cross(y, z);
    let turned = vec3<f32>(dot(across, normal), dot(cross(z, x), normal), dot(cross(x, y), normal));
    return select(turned, -turned, dot(x, across) < 0.0);
}
