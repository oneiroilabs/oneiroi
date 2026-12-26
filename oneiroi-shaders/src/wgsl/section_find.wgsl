// Puts a cluster around all clusters of each section of a block, behind those.
@compute @workgroup_size(64)
fn cs_sections(@builtin(global_invocation_id) id: vec3<u32>) {
    let section = id.x;
    if (section >= args.sections.count) {
        return;
    }
    let each = args.sections.rows / CLUSTER_REFERENCES;
    let first = section * each;
    let end = min(first + each, args.clusters);
    var low = vec3<f32>(3e38);
    var high = vec3<f32>(-3e38);
    var largest = -1.0;
    for (var i = first; i < end; i++) {
        let cluster = clusters[i];
        if (cluster.radius >= 0.0) {
            low = min(low, cluster.center - cluster.radius);
            high = max(high, cluster.center + cluster.radius);
            largest = max(largest, cluster.largest);
        }
    }
    if (largest < 0.0) {
        clusters[args.clusters + section] = Cluster(vec3<f32>(0.0), -1.0, 0.0);
        return;
    }
    let center = low * 0.5 + high * 0.5;
    var radius = 0.0;
    for (var i = first; i < end; i++) {
        let cluster = clusters[i];
        if (cluster.radius >= 0.0) {
            radius = max(radius, distance(center, cluster.center) + cluster.radius);
        }
    }
    clusters[args.clusters + section] = Cluster(center, radius * 1.001, largest);
}
