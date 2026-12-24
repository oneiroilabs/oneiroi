// The sphere of each copy of a cluster, with a radius less than 0 for one with
// nothing in it.
var<workgroup> members: array<vec4<f32>, CLUSTER_COPIES>;

@compute @workgroup_size(CLUSTER_COPIES)
fn cs_clusters(
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let cluster = workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW;
    let first = cluster * CLUSTER_COPIES;
    if (first >= args.rows) {
        return;
    }
    var member = vec4<f32>(0.0, 0.0, 0.0, -1.0);
    if (first + lane < args.rows) {
        let at = first + lane;
        // This runs once for as long as the copies stay: a branch for places of a block
        // is as good as a shader for them.
        let block = args.rows_each;
        let row = row_at(args.rows_offset + select(at, at % max(block, 1u), block != 0u) * ROW_WORDS);
        let sphere = spheres[row.group];
        if (sphere.w >= 0.0 && block == 0u) {
            member = copy_sphere(row.transform, sphere);
        } else if (sphere.w >= 0.0) {
            let place = row_at(args.places_offset + at / block * ROW_WORDS);
            member = copy_sphere(place.transform, sphere_within(row.transform, sphere));
        }
    }
    members[lane] = member;
    workgroupBarrier();
    if (lane != 0u) {
        return;
    }
    var low = vec3<f32>(3e38);
    var high = vec3<f32>(-3e38);
    var largest = -1.0;
    for (var i = 0u; i < CLUSTER_COPIES; i++) {
        let sphere = members[i];
        if (sphere.w >= 0.0) {
            low = min(low, sphere.xyz - sphere.w);
            high = max(high, sphere.xyz + sphere.w);
            largest = max(largest, sphere.w);
        }
    }
    if (largest < 0.0) {
        clusters[cluster] = Cluster(vec3<f32>(0.0), -1.0, 0.0);
        return;
    }
    let center = low * 0.5 + high * 0.5;
    var radius = 0.0;
    for (var i = 0u; i < CLUSTER_COPIES; i++) {
        let sphere = members[i];
        if (sphere.w >= 0.0) {
            radius = max(radius, distance(center, sphere.xyz) + sphere.w);
        }
    }
    // Some room for rounding.
    clusters[cluster] = Cluster(center, radius * 1.001, largest * 1.001);
}
