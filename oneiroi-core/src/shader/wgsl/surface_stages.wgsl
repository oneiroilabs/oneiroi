@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    var out: VertexOutput;
    if (!piece_present(instance)) {
        return out;
    }
    // Six vertices per cell of the grid: two triangles which wind the
    // way the mesh of the same surface does.
    let cell = vertex / 6u;
    var corners = array<vec2<u32>, 6>(
        vec2<u32>(0u, 0u), vec2<u32>(0u, 1u), vec2<u32>(1u, 0u),
        vec2<u32>(0u, 1u), vec2<u32>(1u, 1u), vec2<u32>(1u, 0u),
    );
    let corner = corners[vertex % 6u];
    let ring = cell / args.sides + corner.x;
    let side = cell % args.sides + corner.y;
    let uv = vec2<f32>(f32(ring) / f32(args.rings), f32(side) / f32(args.sides));

    let piece = element(instance);
    let point = surface_point(piece, uv);
    out.position = args.view_projection * vec4<f32>(point.position, 1.0);
    out.normal = point.normal;
    material_vertex(&out, piece, uv, point);
    return out;
}
