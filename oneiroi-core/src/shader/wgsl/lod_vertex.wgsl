struct LodBucket {
    bucket: u32,
}

// Which bucket this draw is of: every bucket is drawn on its own, as many
// instances as it has patches, each a grid of the levels of the bucket.
@group(1) @binding(0) var<uniform> lod_bucket: LodBucket;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let bucket = lod_bucket.bucket;
    let levels = lod_bucket_levels(bucket);
    // Six vertices per cell, the cells across the patch one after the
    // other.
    let across = 1u << levels.y;
    let cell = vertex / 6u;
    var corners = array<vec2<u32>, 6>(
        vec2<u32>(0u, 0u), vec2<u32>(0u, 1u), vec2<u32>(1u, 0u),
        vec2<u32>(0u, 1u), vec2<u32>(1u, 1u), vec2<u32>(1u, 0u),
    );
    let index = vec2<u32>(cell / across, cell % across) + corners[vertex % 6u];

    let record = lod_order[lod_state[LOD_BASES + bucket] + instance];
    let lod = lod_record_lod(record);
    let point = sub_point(lod_record_sub(record), lod_uv(lod, levels, index));
    // Without mesh shaders there are no meshlets: a piece is drawn on its
    // own, and is what is coloured.
    return VertexOutput(
        args.view_projection * vec4<f32>(point.position, 1.0),
        point.normal,
        lod_vertex_detail(lod, point),
        record,
    );
}
