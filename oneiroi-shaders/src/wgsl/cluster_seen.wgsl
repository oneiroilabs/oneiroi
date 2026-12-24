// What the cluster of a workgroup says of each copy in it before its row is read.
struct ClusterSeen {
    // Whether any can be seen.
    any: bool,
    // How many pixels across each is at most.
    pixels: f32,
}

const NOT_IN_A_CLUSTER: ClusterSeen = ClusterSeen(true, 3e38);

fn cluster_seen(index: u32) -> ClusterSeen {
    if (args.clusters == 0u || index * CLUSTER_COPIES >= args.rows) {
        return NOT_IN_A_CLUSTER;
    }
    let cluster = clusters[index];
    let m = args.view_projection;
    if (cluster.radius < 0.0 || outside(m, cluster.center, cluster.radius)) {
        return ClusterSeen(false, 0.0);
    }
    // As large as the largest one would be where the nearest one could be.
    let w = matrix_row(m, 3u);
    let nearest = dot(w.xyz, cluster.center) + w.w - length(w.xyz) * cluster.radius;
    if (nearest <= cluster.largest) {
        return NOT_IN_A_CLUSTER;
    }
    let pixels = cluster.largest * length(matrix_row(m, 1u).xyz) / nearest * args.viewport.y;
    return ClusterSeen(true, pixels);
}
