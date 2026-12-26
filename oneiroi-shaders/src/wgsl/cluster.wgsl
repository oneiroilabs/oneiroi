// References whose rows are next to each other, as many as a workgroup of the culling
// goes over. What an instance is made of is made one after the other, so they are
// mostly next to each other in space as well.
struct Cluster {
    // Around all of them, less than 0 if there is nothing to draw.
    center: vec3<f32>,
    radius: f32,
    // The radius of the largest one.
    largest: f32,
}

// The sphere around what is in `sphere` where a row of a block puts it.
fn sphere_within(t: Similarity, sphere: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(quat_rotate(t.rotation, sphere.xyz) * t.scale + t.offset, sphere.w * abs(t.scale));
}

// The sphere around the reference `t` makes of what is in `sphere`, with some room for
// what bulges out between the points that was found with.
fn reference_sphere(t: Similarity, sphere: vec4<f32>) -> vec4<f32> {
    let center = quat_rotate(t.rotation, sphere.xyz) * t.scale + t.offset;
    return vec4<f32>(center, sphere.w * abs(t.scale) * 1.1 + 1e-4);
}

// Where the cluster of a block is in one of its places.
fn cluster_at(cluster: Cluster, t: Similarity) -> Cluster {
    let scale = abs(t.scale);
    return Cluster(
        quat_rotate(t.rotation, cluster.center) * t.scale + t.offset,
        select(cluster.radius * scale + 1e-4, -1.0, cluster.radius < 0.0),
        cluster.largest * scale + 1e-4,
    );
}
