// Every bucket is a draw of its own, all of a view in one multi draw: as
// many instances as it has patches, each a grid of the levels of the
// bucket. Which bucket, and which of its vertices, comes from the vertex
// buffer, which the draw of a bucket starts at where its vertices are.
@vertex
fn vs_main(@location(0) bucket_and_vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let bucket = bucket_and_vertex >> LOD_BUCKET_SHIFT;
    let vertex = bucket_and_vertex & ((1u << LOD_BUCKET_SHIFT) - 1u);
    let levels = lod_bucket_levels(bucket);
    // Six vertices per cell, the cells across the patch one after the
    // other.
    let across = 1u << levels.y;
    let cell = vertex / 6u;
    var corners = array<vec2<u32>, 6>(
        vec2<u32>(0u, 0u), vec2<u32>(0u, 1u), vec2<u32>(1u, 0u),
        vec2<u32>(0u, 1u), vec2<u32>(1u, 1u), vec2<u32>(1u, 0u),
    );
    let record = lod_order[lod_state[LOD_BASES + bucket] + instance];
    // What faces the camera goes around the same way for all: a mirrored
    // piece takes the corners of each triangle the other way round.
    var corner = vertex % 6u;
    if (lod_record_mirrored(record)) {
        corner = corner - corner % 3u + (3u - corner % 3u) % 3u;
    }
    let index = vec2<u32>(cell / across, cell % across) + corners[corner];

    let lod = lod_record_lod(record);
    let sub = lod_record_sub(record);
    let uv = lod_uv(lod, levels, index);
    let point = sub_point(sub, uv);
    var out: VertexOutput;
    out.position = args.view_projection * vec4<f32>(point.position, 1.0);
    out.normal = point.normal;
    out.detail = lod_vertex_detail(lod, point);
    // Without mesh shaders there are no meshlets: a piece is drawn on its
    // own, and is what is coloured.
    out.meshlet = record;
    material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
    return out;
}
