// What the cluster of a workgroup says of each copy in it before its row is read.
struct ClusterSeen {
    // Whether any can be seen.
    any: bool,
    // How many pixels across each is at most.
    pixels: f32,
}

const NOT_IN_A_CLUSTER: ClusterSeen = ClusterSeen(true, 3e38);

fn cluster_seen(index: u32) -> ClusterSeen {
    if (index * CLUSTER_COPIES >= args.rows) {
        return NOT_IN_A_CLUSTER;
    }
    let cluster = clusters[index];
    let at = sight_of(cluster.center);
    if (cluster.radius < 0.0 || outside(at, cluster.radius)) {
        return ClusterSeen(false, 0.0);
    }
    // As large as the largest one would be where the nearest one could be.
    let nearest = at.z - args.sight.lengths.z * cluster.radius;
    if (nearest <= cluster.largest) {
        return NOT_IN_A_CLUSTER;
    }
    let pixels = cluster.largest * args.sight.lengths.y / nearest * args.viewport.y;
    return ClusterSeen(true, pixels);
}
