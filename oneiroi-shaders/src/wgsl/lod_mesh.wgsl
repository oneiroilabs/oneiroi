// Mesh shaders without a task shader: the prepass sorted the pieces into
// buckets by how fine they are drawn and counted the mesh shaders of every
// bucket, so each finds what it draws from where its bucket starts. All
// pieces a mesh shader draws are of the same bucket, so of the same size.

// How many invocations each mesh shader has. They share the work, as the
// hardware likes it, instead of one doing all of it.
const LANES: u32 = 32u;

// The most patches a mesh shader makes whole: those with a single cell,
// four vertices each.
const MOST_BUNDLED: u32 = 20u;

struct PrimitiveOutput {
    @builtin(triangle_indices) indices: vec3<u32>,
}

struct MeshOutput {
    @builtin(vertices) vertices: array<VertexOutput, 81>,
    @builtin(primitives) primitives: array<PrimitiveOutput, 128>,
    @builtin(vertex_count) vertex_count: u32,
    @builtin(primitive_count) primitive_count: u32,
}

var<workgroup> mesh_output: MeshOutput;

// The record and how fine each of the patches of the mesh shader is, read
// once for all of their vertices.
var<workgroup> mesh_records: array<u32, MOST_BUNDLED>;
var<workgroup> mesh_lods: array<Lod, MOST_BUNDLED>;
var<workgroup> mesh_mirrored: array<u32, MOST_BUNDLED>;

// What the points of each ring share, worked out once for all of them.
// Every ring has at least two vertices, so there are at most 40 rings in
// the 81 vertices. `mesh_row_u` is the `u` each was made for.
const RINGS: u32 = 41u;
var<workgroup> mesh_rows: array<SurfaceRow, RINGS>;
var<workgroup> mesh_row_u: array<f32, RINGS>;

// Where along the patch the vertices of ring `ring` are, inside of it.
// The rim of an edge which is coarser than the inside may put them
// elsewhere, those vertices make their own row.
fn mesh_ring_u(lod: Lod, detail_levels: vec2<u32>, ring: u32) -> f32 {
    // Whether a vertex is on a rim is all that matters across, and the
    // middle of the grid is not, unless the patch has no inside at all.
    let middle = (1u << detail_levels.y) / 2u;
    return lod_uv(lod, detail_levels, vec2<u32>(ring, middle)).x;
}

// The bucket mesh shader `id` draws: the last which starts at or
// before it. An empty bucket starts where the next one does, so it is
// never the last.
fn mesh_bucket(id: u32) -> u32 {
    var low = 0u;
    var high = LOD_BUCKETS;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (lod_state[LOD_MESH_FIRST + middle] <= id) {
            low = middle;
        } else {
            high = middle;
        }
    }
    return low;
}

// A mesh shader makes either one block of a large patch, or several small
// patches each whole.
@mesh(mesh_output) @workgroup_size(LANES)
fn ms_main(
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
    // Not `local_invocation_index`: naga declares that one for DX12 itself,
    // and then twice when the shader does as well.
    @builtin(local_invocation_id) local: vec3<u32>,
) {
    let lane = local.x;
    let id = workgroup_id.x + workgroup_id.y * WORKGROUPS_PER_ROW;
    // The workgroups are wrapped, the last row can go beyond.
    if (id >= lod_state[LOD_MESH_FIRST + LOD_BUCKETS]) {
        if (lane == 0u) {
            mesh_output.vertex_count = 0u;
            mesh_output.primitive_count = 0u;
        }
        return;
    }

    let bucket = mesh_bucket(id);
    let detail_levels = lod_bucket_detail_levels(bucket);
    let cells = vec2<u32>(1u) << detail_levels;
    let within = id - lod_state[LOD_MESH_FIRST + bucket];
    let bundle = lod_mesh_bundle(detail_levels);
    var start = lod_state[LOD_BASES + bucket];
    var count = 1u;
    var block = vec2<u32>(0u);
    var size = cells;
    if (bundle != 0u) {
        start += within * bundle;
        count = min(bundle, lod_state[LOD_COUNTS + bucket] - within * bundle);
    } else {
        let blocks = lod_mesh_blocks(detail_levels);
        let per = blocks.x * blocks.y;
        start += within / per;
        let at = within % per;
        block = vec2<u32>(at / blocks.y, at % blocks.y) * LOD_MESH_BLOCK;
        size = min(cells - block, vec2<u32>(LOD_MESH_BLOCK));
    }
    // What each of the patches takes.
    let ring_count = size.x + 1u;
    let vertex_count = ring_count * (size.y + 1u);
    let triangle_count = size.x * size.y * 2u;

    if (lane < count) {
        let record = lod_order[start + lane];
        mesh_records[lane] = record;
        mesh_lods[lane] = lod_record_lod(record);
        mesh_mirrored[lane] = u32(lod_record_mirrored(record));
    }
    workgroupBarrier();

    // First a row for every ring, every invocation every 32nd of them.
    let rings = count * ring_count;
    for (var ring = lane; ring < rings; ring += LANES) {
        let k = ring / ring_count;
        let u = mesh_ring_u(mesh_lods[k], detail_levels, block.x + ring % ring_count);
        mesh_rows[ring] = sub_row(lod_record_sub(mesh_records[k]), u);
        mesh_row_u[ring] = u;
    }
    workgroupBarrier();

    // Every invocation makes every 32nd vertex and triangle.
    let vertices = count * vertex_count;
    for (var vertex = lane; vertex < vertices; vertex += LANES) {
        let k = vertex / vertex_count;
        let local_vertex = vertex % vertex_count;
        let at = vec2<u32>(local_vertex / (size.y + 1u), local_vertex % (size.y + 1u));
        let lod = mesh_lods[k];
        let uv = lod_uv(lod, detail_levels, block + at);
        let sub = lod_record_sub(mesh_records[k]);
        let ring = k * ring_count + at.x;
        var row = mesh_rows[ring];
        if (mesh_row_u[ring] != uv.x) {
            row = sub_row(sub, uv.x);
        }
        let point = sub_at(sub, row, uv);
        var out: VertexOutput;
        out.position = args.view_projection * vec4<f32>(point.position, 1.0);
        out.normal = point.normal;
        out.detail = lod_vertex_detail(lod, point);
        // A meshlet: this mesh shader.
        out.meshlet = id;
        material_vertex(&out, sub.shape, sub_uv(sub, uv), point);
        mesh_output.vertices[vertex] = out;
    }
    let triangles = count * triangle_count;
    for (var triangle = lane; triangle < triangles; triangle += LANES) {
        let k = triangle / triangle_count;
        let local_triangle = triangle % triangle_count;
        let cell = local_triangle / 2u;
        let a = k * vertex_count + (cell / size.y) * (size.y + 1u) + cell % size.y;
        let c = a + size.y + 1u;
        var indices = vec3<u32>(a + 1u, c + 1u, c);
        if (local_triangle % 2u == 0u) {
            indices = vec3<u32>(a, a + 1u, c);
        }
        // What faces the camera goes around the same way for all.
        if (mesh_mirrored[k] != 0u) {
            indices = indices.xzy;
        }
        mesh_output.primitives[triangle] = PrimitiveOutput(indices);
    }
    if (lane == 0u) {
        mesh_output.vertex_count = vertices;
        mesh_output.primitive_count = triangles;
    }
}
