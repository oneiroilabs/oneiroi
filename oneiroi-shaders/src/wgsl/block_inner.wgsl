// The rows of the block where the draw of the view finds them, behind those of the units.
@compute @workgroup_size(64)
fn cs_rows(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let row = id.x * 64u + lane;
    if (row >= args.rows) {
        return;
    }
    for (var word = 0u; word < ROW_WORDS; word++) {
        opened[(args.opened + row) * ROW_WORDS + word] = page[args.rows_offset + row * ROW_WORDS + word];
    }
}

var<workgroup> units: array<Cluster, 64>;

// Puts a cluster around each 64 inner units, behind those of the sections.
@compute @workgroup_size(64)
fn cs_inner(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let cluster = id.x + id.y * WORKGROUPS_PER_ROW;
    if (cluster >= args.inner_clusters) {
        return;
    }
    let unit = cluster * 64u + lane;
    var around = Cluster(vec3<f32>(0.0), -1.0, 0.0);
    if (unit < args.inner_units) {
        let inner = unit / args.sections.count;
        let section = unit - inner * args.sections.count;
        let place = row_at(args.places_offset + inner * ROW_WORDS).transform;
        around = cluster_at(clusters[args.clusters + section], place);
    }
    units[lane] = around;
    workgroupBarrier();
    if (lane != 0u) {
        return;
    }
    let at = args.clusters + args.sections.count + cluster;
    var low = vec3<f32>(3e38);
    var high = vec3<f32>(-3e38);
    var largest = -1.0;
    for (var i = 0u; i < 64u; i++) {
        let unit = units[i];
        if (unit.radius >= 0.0) {
            low = min(low, unit.center - unit.radius);
            high = max(high, unit.center + unit.radius);
            largest = max(largest, unit.largest);
        }
    }
    if (largest < 0.0) {
        clusters[at] = Cluster(vec3<f32>(0.0), -1.0, 0.0);
        return;
    }
    let center = low * 0.5 + high * 0.5;
    var radius = 0.0;
    for (var i = 0u; i < 64u; i++) {
        let unit = units[i];
        if (unit.radius >= 0.0) {
            radius = max(radius, distance(center, unit.center) + unit.radius);
        }
    }
    clusters[at] = Cluster(center, radius * 1.001, largest * 1.001);
}
