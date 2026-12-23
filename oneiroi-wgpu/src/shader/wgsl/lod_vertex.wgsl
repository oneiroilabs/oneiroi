// Every bucket is a draw of its own, all of a view in one multi draw: as
// many instances as it has patches, each a grid of the levels of the
// bucket. Which bucket, and which of its vertices, comes from the vertex
// buffer, which the draw of a bucket starts at where its vertices are.
//
// Behind those are the draws of the grids small copies are drawn with: all patches
// of one with the same steps, and which patch it is follows from the instance.
@vertex
fn vs_main(@location(0) bucket_and_vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let bucket = bucket_and_vertex >> LOD_BUCKET_SHIFT;
    let vertex = bucket_and_vertex & ((1u << LOD_BUCKET_SHIFT) - 1u);
    let whole = DRAWS_COPIES && bucket >= LOD_BUCKETS;
    var levels = vec2<u32>(0u);
    var steps = vec2<u32>(1u);
    var record = 0u;
    if (whole) {
        let grid = bucket - LOD_BUCKETS;
        steps = grid_steps(grid);
        let index = lod_state[LOD_GRID_FIRST + grid] + instance;
        record = index | LOD_SINGLE;
        if (!grid_patch_present(index)) {
            // All corners of its triangles in the same place.
            var none: VertexOutput;
            none.position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
            return none;
        }
    } else {
        levels = lod_bucket_levels(bucket);
        steps = vec2<u32>(1u) << levels;
        record = lod_order[lod_state[LOD_BASES + bucket] + instance];
    }
    let sub = lod_record_sub(record);
    // Six vertices per cell, the cells across the patch one after the
    // other.
    let cell = vertex / 6u;
    var corners = array<vec2<u32>, 6>(
        vec2<u32>(0u, 0u), vec2<u32>(0u, 1u), vec2<u32>(1u, 0u),
        vec2<u32>(0u, 1u), vec2<u32>(1u, 1u), vec2<u32>(1u, 0u),
    );
    // What faces the camera goes around the same way for all: a mirrored
    // piece takes the corners of each triangle the other way round.
    var mirrored = false;
    if (whole) {
        mirrored = (grid_is_mirrored() != element_mirrored(sub.shape)) != (args.mirrored != 0u);
    } else {
        mirrored = lod_record_mirrored(record);
    }
    var corner = vertex % 6u;
    if (mirrored) {
        corner = corner - corner % 3u + (3u - corner % 3u) % 3u;
    }
    let index = vec2<u32>(cell / steps.y, cell % steps.y) + corners[corner];

    var lod: Lod;
    var uv: vec2<f32>;
    if (whole) {
        let fine = vec2<f32>(steps);
        lod = Lod(fine.xx, fine.yy, fine);
        uv = vec2<f32>(index) / fine;
    } else {
        lod = lod_record_lod(record);
        uv = lod_uv(lod, levels, index);
    }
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
