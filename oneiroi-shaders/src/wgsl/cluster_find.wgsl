// The sphere of each reference to a cluster, with a radius less than 0 for one with
// nothing in it.
var<workgroup> members: array<vec4<f32>, CLUSTER_REFERENCES>;

@compute @workgroup_size(CLUSTER_REFERENCES)
fn cs_clusters(
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let cluster = workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW;
    let first = cluster * CLUSTER_REFERENCES;
    if (first >= args.rows) {
        return;
    }
    var member = vec4<f32>(0.0, 0.0, 0.0, -1.0);
    if (first + lane < args.rows) {
        let at = first + lane;
        let row = row_at(args.rows_offset + at * ROW_WORDS);
        let sphere = spheres[row.group];
        if (sphere.w >= 0.0) {
            member = reference_sphere(row.transform, sphere);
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
    for (var i = 0u; i < CLUSTER_REFERENCES; i++) {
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
    for (var i = 0u; i < CLUSTER_REFERENCES; i++) {
        let sphere = members[i];
        if (sphere.w >= 0.0) {
            radius = max(radius, distance(center, sphere.xyz) + sphere.w);
        }
    }
    // Some room for rounding.
    clusters[cluster] = Cluster(center, radius * 1.001, largest * 1.001);
}
