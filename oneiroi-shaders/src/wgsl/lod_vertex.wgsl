// Every bucket is a draw of its own, all of a view in one multi draw: as
// many instances as it has patches, each a grid of the detail levels of the
// bucket. Which bucket, and which corner of its cells, comes from the vertex
// buffer, which the draw of a bucket starts at where its corners are. What is one
// corner for several triangles is worked out once for all of them.
//
// Behind those are the draws of the grids small references are drawn with: all patches
// of one with the same steps, and which patch it is follows from the instance. The
// smallest references may be a quad each instead.
@vertex
fn vs_main(@location(0) corner: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let bucket = corner >> (2u * LOD_CORNER_BITS);
    const MASK = (1u << LOD_CORNER_BITS) - 1u;
    var index = vec2<u32>(corner >> LOD_CORNER_BITS, corner) & vec2<u32>(MASK);
    let whole = DRAWS_REFERENCES && bucket >= LOD_BUCKETS;
    var detail_levels = vec2<u32>(0u);
    var steps = vec2<u32>(1u);
    var record = 0u;
    // Only where a reference is a quad, which `cs_quads` worked out before.
    var quads = false;
    var quad = vec4<u32>(0u);
    var on_quad = vec2<u32>(0u);
    if (whole) {
        let grid = bucket - LOD_BUCKETS;
        let on_grid = index;
        let index = lod_state[LOD_GRID_FIRST + grid] + instance;
        var present = false;
        if (grid_is_quads(grid)) {
            quads = true;
            quad = quad_at(index);
            on_quad = on_grid;
            present = quad_there(quad);
            record = (index * grid_slots() + quad_patch(quad)) | LOD_SINGLE;
        } else {
            steps = grid_steps(grid);
            present = grid_patch_present(index);
            record = index | LOD_SINGLE;
        }
        if (!present) {
            // All corners of its triangles in the same place.
            var none: VertexOutput;
            none.position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
            return none;
        }
    } else {
        detail_levels = lod_bucket_detail_levels(bucket);
        steps = vec2<u32>(1u) << detail_levels;
        record = lod_order[lod_state[LOD_BASES + bucket] + instance];
    }
    let sub = lod_record_sub(record);
    // What faces the camera goes around the same way for all: a mirrored
    // piece counts its corners across from the other side.
    var mirrored = false;
    if (whole) {
        mirrored = (grid_is_mirrored() != element_mirrored(sub.shape)) != (args.mirrored != 0u);
    } else {
        mirrored = lod_record_mirrored(record);
    }
    if (mirrored) {
        index.y = steps.y - index.y;
    }

    var lod: Lod;
    var uv: vec2<f32>;
    if (whole) {
        let fine = vec2<f32>(steps);
        lod = Lod(fine.xx, fine.yy, fine);
        uv = vec2<f32>(index) / fine;
    } else {
        lod = lod_record_lod(record);
        uv = lod_uv(lod, detail_levels, index);
    }
    var point: SurfacePoint;
    var position: vec3<f32>;
    if (quads) {
        uv = quad_uv(quad);
        point = quad_point(quad, sub.shape);
        position = quad_corner(quad, sub.shape, on_quad);
    } else {
        point = sub_point(sub, uv);
        position = point.position;
    }
    var out: VertexOutput;
    out.position = args.view_projection * vec4<f32>(position, 1.0);
    out.normal = point.normal;
    out.detail = lod_vertex_detail(lod, point);
    // Without mesh shaders there are no meshlets: a piece is drawn on its
    // own, and is what is coloured.
    out.meshlet = record;
    material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
    material_place(&out, position);
    return out;
}
