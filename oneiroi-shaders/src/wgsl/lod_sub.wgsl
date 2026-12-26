// A piece of a patch: the part of it from `low` to `high` in `u` and `v`.
// A patch which is not cut is a single piece from 0 to 1.
struct Sub {
    shape: ELEMENT,
    low: vec2<f32>,
    high: vec2<f32>,
}

// What a record of the prepass holds, in words: the patch (or
// `LOD_EMPTY`), which piece of it, how fine it is drawn, and its bucket.
const LOD_EMPTY: u32 = 0xffffffffu;
const LOD_NO_BUCKET: u32 = 0xffffffffu;

// Piece `sub` of `shape`: its place `i` along and `j` across out of `2^a`
// along and `2^b` across, `i | j << 8 | a << 16 | b << 20`. The cuts are
// powers of two, so where pieces meet both have exactly the same `u` or
// `v`.
fn sub_of(shape: ELEMENT, sub: u32) -> Sub {
    let place = vec2<u32>(sub & 0xffu, (sub >> 8u) & 0xffu);
    let cuts = vec2<f32>(vec2<u32>(1u) << vec2<u32>((sub >> 16u) & 0xfu, (sub >> 20u) & 0xfu));
    return Sub(shape, vec2<f32>(place) / cuts, vec2<f32>(place + vec2<u32>(1u)) / cuts);
}

// Where `uv` of a piece is on its patch: exactly `low` at 0 and `high` at 1.
fn sub_uv(sub: Sub, uv: vec2<f32>) -> vec2<f32> {
    return sub.low * (vec2<f32>(1.0) - uv) + sub.high * uv;
}

fn sub_row(sub: Sub, u: f32) -> SurfaceRow {
    return surface_row(sub.shape, sub_uv(sub, vec2<f32>(u, 0.0)).x);
}

fn sub_at(sub: Sub, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint {
    return surface_at(sub.shape, row, sub_uv(sub, uv));
}

fn sub_point(sub: Sub, uv: vec2<f32>) -> SurfacePoint {
    return surface_point(sub.shape, sub_uv(sub, uv));
}

// Which way the points looked at so far face, see `lod_look`.
struct LodFacing {
    // The least any of them faces away: the cosine between its normal and
    // the way the camera looks at it.
    away: f32,
    // The cosines of the largest turn between neighbouring points, of the
    // normal and of the way the camera looks.
    bend: f32,
    sweep: f32,
    // A point without a normal, or where the camera is, says nothing.
    unsure: bool,
    // The normal and the way the camera looks of the point before, on the
    // same line, if it has both.
    normal: vec3<f32>,
    direction: vec3<f32>,
    after: bool,
}

fn lod_facing_start() -> LodFacing {
    return LodFacing(1.0, 1.0, 1.0, false, vec3<f32>(0.0), vec3<f32>(0.0), false);
}

// Takes in `point`, the next on a line which starts anew with `first`.
fn lod_face(facing: ptr<function, LodFacing>, point: SurfacePoint, first: bool) {
    let looking = lod_looking(point.position);
    if (dot(point.normal, point.normal) < 1e-12 || dot(looking, looking) < 1e-12) {
        (*facing).unsure = true;
        (*facing).after = false;
        return;
    }
    let normal = normalize(point.normal);
    let direction = normalize(looking);
    (*facing).away = min((*facing).away, dot(normal, direction));
    if (!first && (*facing).after) {
        (*facing).bend = min((*facing).bend, dot(normal, (*facing).normal));
        (*facing).sweep = min((*facing).sweep, dot(direction, (*facing).direction));
    }
    (*facing).normal = normal;
    (*facing).direction = direction;
    (*facing).after = true;
}

// Whether all of what `facing` took in faces away from the camera, with
// room for what lies between the points: from a point to anywhere up to
// two steps further, the normal and the way the camera looks turn by at
// most twice what they turn between neighbours.
fn lod_turned_away(facing: LodFacing) -> bool {
    let turn = 2.0 * (acos(clamp(facing.bend, -1.0, 1.0)) + acos(clamp(facing.sweep, -1.0, 1.0)));
    if (facing.unsure || turn >= 1.5707964) {
        return false;
    }
    return facing.away > sin(turn) + 1e-3;
}

// The lines `lod_look` looks along, in the order it does: the four edges
// of a piece, then the lines through its middle both ways.
const LOD_LINES: u32 = 6u;

// How many points it looks at on each of them.
const LOD_LINE_POINTS: u32 = 5u;

// Point `step` of `LOD_LINE_POINTS` along line `line`, see `LOD_LINES`.
fn lod_line_point(line: u32, step: u32) -> vec2<f32> {
    var a = vec2<f32>(0.0, 0.0);
    var b = vec2<f32>(1.0, 0.0);
    switch line {
        case 1u: { a = vec2<f32>(0.0, 1.0); b = vec2<f32>(1.0, 1.0); }
        case 2u: { b = vec2<f32>(0.0, 1.0); }
        case 3u: { a = vec2<f32>(1.0, 0.0); b = vec2<f32>(1.0, 1.0); }
        case 4u: { a = vec2<f32>(0.0, 0.5); b = vec2<f32>(1.0, 0.5); }
        case 5u: { a = vec2<f32>(0.5, 0.0); b = vec2<f32>(0.5, 1.0); }
        default: {}
    }
    if (step == 0u) {
        return a;
    }
    return mix(a, b, f32(step) / f32(LOD_LINE_POINTS - 1u));
}

// How far a line is from going on straight and evenly at `b`, between its
// neighbours `a` and `c` a quarter of the line either way: the difference
// of its two steps, in pixels. A line which is straight but uneven counts
// as well: what is drawn with it slides along, texture and shading. Each
// point comes with its `lod_scale`.
fn lod_bend(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>) -> f32 {
    return length(a.xyz - 2.0 * b.xyz + c.xyz) * max(a.w, max(b.w, c.w));
}

// The most a line bends anywhere, where `largest` is what it was before
// `after`, the bend a quarter of the line behind `before`: a line like an
// S bends most where it ends, which is as much further on as it was here.
fn lod_most_bend(largest: f32, before: f32, after: f32) -> f32 {
    return max(largest, max(2.0 * before - after, 2.0 * after - before));
}

// How many different points there are on all lines: the edges share the
// corners of the piece, and the lines through its middle cross there and
// end in the middles of the edges.
const LOD_LOOK_POINTS: u32 = 21u;

// Point `index` of `LOD_LOOK_POINTS`: 5 along each of the lines which run
// along the piece, at v = 0, 1 and 0.5, then the 2 which are left of each
// of the lines across it, at u = 0, 0.5 and 1.
fn lod_look_point(index: u32) -> vec2<f32> {
    if (index < 3u * LOD_LINE_POINTS) {
        let row = index / LOD_LINE_POINTS;
        return vec2<f32>(
            f32(index % LOD_LINE_POINTS) / f32(LOD_LINE_POINTS - 1u),
            select(f32(row), 0.5, row == 2u),
        );
    }
    let left = index - 3u * LOD_LINE_POINTS;
    return vec2<f32>(f32(left / 2u) * 0.5, 0.25 + 0.5 * f32(left % 2u));
}

// Which of those `lod_line_point(line, step)` is.
fn lod_look_point_of(line: u32, step: u32) -> u32 {
    // Lines 0, 1 and 4 run along the piece.
    if (line < 2u) {
        return line * LOD_LINE_POINTS + step;
    }
    if (line == 4u) {
        return 2u * LOD_LINE_POINTS + step;
    }
    // Lines 2, 5 and 3 run across it, from the point at `u` of the first
    // row through the one of the middle row to the one of the second.
    let across = select(select(0u, 2u, line == 3u), 1u, line == 5u);
    if ((step & 1u) == 1u) {
        return 3u * LOD_LINE_POINTS + across * 2u + step / 2u;
    }
    let row = select(select(0u, 2u, step == 2u), 1u, step == 4u);
    return row * LOD_LINE_POINTS + across * 2u;
}

// What `lod_edge_of` adds up of a line, point by point: where it starts, the
// two points before, how long it is so far, in space and in pixels, and the
// most it bends. Holding all of its points would take more registers than
// there are.
struct LodLine {
    first: vec3<f32>,
    before: vec4<f32>,
    last: vec4<f32>,
    length: f32,
    pixels: f32,
    // At `last`, and the most so far.
    bend: f32,
    max_bend: f32,
}

fn lod_line_start(point: SurfacePoint, beyond: ptr<function, u32>, facing: ptr<function, LodFacing>) -> LodLine {
    let clip = lod_clip(point.position);
    *beyond &= lod_beyond(clip);
    lod_face(facing, point, true);
    let at = vec4<f32>(point.position, lod_scale(clip));
    return LodLine(point.position, at, at, 0.0, 0.0, 0.0, 0.0);
}

fn lod_line_step(line: ptr<function, LodLine>, step: u32, point: SurfacePoint, beyond: ptr<function, u32>, facing: ptr<function, LodFacing>) {
    let clip = lod_clip(point.position);
    let next = vec4<f32>(point.position, lod_scale(clip));
    *beyond &= lod_beyond(clip);
    lod_face(facing, point, false);
    let long = distance((*line).last.xyz, next.xyz);
    (*line).length += long;
    (*line).pixels += long * max((*line).last.w, next.w);
    // The first step has no bend yet, and the second none before. Without
    // an `if`: with one in the loop of `lod_edge`, `beyond` was lost with
    // Vulkan on a Radeon RX 7800 XT.
    let bend = lod_bend((*line).before, (*line).last, next);
    let before = select(bend, (*line).bend, step > 2u);
    (*line).max_bend = select((*line).max_bend, lod_most_bend((*line).max_bend, before, bend), step > 1u);
    (*line).bend = bend;
    (*line).before = (*line).last;
    (*line).last = next;
}

// With `n` steps along it a line is off by its second derivative over
// `8 n^2` in the middle of a step. A quarter of the line apart, the
// difference of two steps is a sixteenth of that derivative, so off by
// `2 bend / n^2`. For a line which goes all the way around a circle that
// is a little less than it really is, this makes up for it.
const LOD_OFF: f32 = 2.4674011;

// An edge shorter than this many pixels is a point, however much what is drawn may be off:
// where that is a lot, a tube is still there.
const LOD_POINT: f32 = 0.05;

// How many steps the edge from `first` to `last` gets, `length` long and
// `pixels` on screen, how many it would like to get so that it is nowhere
// further off than was asked for, its length, and its `lod_most_steps`.
// `bend` is the most it bends, see `lod_bend`.
fn lod_edge_of(first: vec3<f32>, last: vec3<f32>, length: f32, pixels: f32, bend: f32) -> vec4<f32> {
    // An edge which ends where it starts goes around something. With
    // fewer than four steps there would be nothing left of that. The tip of a
    // blade does as well, if rounding leaves anything of its length, see
    // `LOD_POINT`.
    var least = 1.0;
    if (pixels > LOD_POINT && distance(first, last) < 1e-3 * length) {
        least = 4.0;
    }
    let max_steps = f32(1u << args.max_detail_level);
    let limit = lod_most_steps(pixels);
    let wanted = max(min(sqrt(LOD_OFF * bend / args.error), limit), least);
    return vec4<f32>(min(wanted, max_steps), wanted, length, limit);
}

// `lod_edge_of` line `line` of `sub`, through `LOD_LINE_POINTS` points of
// it. `beyond` keeps the sides of what the camera sees which all points
// looked at so far are beyond, `facing` which way they face, see
// `lod_look`.
fn lod_edge(sub: Sub, line: u32, beyond: ptr<function, u32>, facing: ptr<function, LodFacing>) -> vec4<f32> {
    var along = lod_line_start(sub_point(sub, lod_line_point(line, 0u)), beyond, facing);
    for (var step = 1u; step < LOD_LINE_POINTS; step++) {
        lod_line_step(&along, step, sub_point(sub, lod_line_point(line, step)), beyond, facing);
    }
    return lod_edge_of(along.first, along.last.xyz, along.length, along.pixels, along.max_bend);
}

// How far a quarter of a piece is from a parallelogram, from its corners:
// `a` and `b` at one end, `c` and `d` across from them at the other. In
// pixels. A piece can be twisted while all lines along and across it are
// straight, or narrower at one end, like the side of a cone, whose texture
// and shading would be bent at the diagonal of every cell.
fn lod_twist(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>, d: vec4<f32>) -> f32 {
    return length(a.xyz - b.xyz - c.xyz + d.xyz) * max(max(a.w, b.w), max(c.w, d.w));
}

// The steps a piece needs which needs `steps` for the lines along and
// across it, so that it is nowhere further off for `twist`, the most
// `lod_twist` finds of its quarters. The triangles of a cell are off by a
// quarter of the twist of the cell, and the whole piece is twisted four
// times as much as a quarter: so that many cells it takes. The way with
// fewer steps gets more of them first, up to `limit`, see
// `lod_most_steps`.
fn lod_twist_steps(steps: vec2<f32>, twist: f32, limit: vec2<f32>) -> vec2<f32> {
    let cells = twist / args.error;
    let even = sqrt(cells);
    return max(steps, min(min(vec2<f32>(even), cells / steps.yx), limit));
}

// Whether the triangles of a piece go around the other way than those of
// a piece whose normal is `cross(across, along)`, as of one which is
// mirrored: `along` and `across` lead through its middle, which has
// `normal`.
fn lod_mirrored(along: vec3<f32>, across: vec3<f32>, normal: vec3<f32>) -> bool {
    return dot(cross(across, along), normal) < 0.0;
}

// How fine a piece has to be, whether nothing of it can be on screen, and
// how many steps it would like inside, along and across, however many
// there can be.
struct LodLook {
    lod: Lod,
    hidden: bool,
    wanted: vec2<f32>,
    // Whether all of it faces away from the camera. It is drawn anyway
    // when the colours show which way surfaces face.
    turned_away: bool,
}

// The points at v = 0, 0.5 and 1 of a piece at `u`, with their `lod_scale`.
fn lod_look_across(sub: Sub, u: f32) -> array<vec4<f32>, 3> {
    let row = sub_row(sub, u);
    let low = sub_at(sub, row, vec2<f32>(u, 0.0)).position;
    let middle = sub_at(sub, row, vec2<f32>(u, 0.5)).position;
    let high = sub_at(sub, row, vec2<f32>(u, 1.0)).position;
    return array<vec4<f32>, 3>(
        vec4<f32>(low, lod_scale(lod_clip(low))),
        vec4<f32>(middle, lod_scale(lod_clip(middle))),
        vec4<f32>(high, lod_scale(lod_clip(high))),
    );
}

// Looks at the four edges of a piece, at the lines through its middle both
// ways, and at how twisted its quarters are. The edges say how many steps
// each of them gets, so that a piece next to it agrees. The middle lines tell
// how large the inside is where that is more than the edges: a sphere of a
// single patch has its poles for edges, which are points, and its equator in
// the middle.
//
// The piece is hidden when all of those points are beyond the same side
// of what the camera sees, with room to spare for what bulges out
// between them. It is turned away when all of them face away from the
// camera, with room to spare for how far it bends between them: surfaces
// have one side, the one their normals point to.
fn lod_look(sub: Sub) -> LodLook {
    var beyond = 31u;
    var facing = lod_facing_start();
    // Line by line in turn, each a value of its own: an array indexed in
    // a loop would end up in scratch memory.
    let along_from = lod_edge(sub, 0u, &beyond, &facing);
    let along_to = lod_edge(sub, 1u, &beyond, &facing);
    let across_from = lod_edge(sub, 2u, &beyond, &facing);
    let across_to = lod_edge(sub, 3u, &beyond, &facing);
    let middle_along = lod_edge(sub, 4u, &beyond, &facing);
    let middle_across = lod_edge(sub, 5u, &beyond, &facing);
    // Quarter by quarter, from the lines across it at both ends and in the
    // middle.
    let near = lod_look_across(sub, 0.0);
    let middle = lod_look_across(sub, 0.5);
    let far = lod_look_across(sub, 1.0);
    let twist = max(
        max(
            lod_twist(near[0], near[1], middle[0], middle[1]),
            lod_twist(near[1], near[2], middle[1], middle[2]),
        ),
        max(
            lod_twist(middle[0], middle[1], far[0], far[1]),
            lod_twist(middle[1], middle[2], far[1], far[2]),
        ),
    );
    return lod_look_of(
        array<vec4<f32>, LOD_LINES>(along_from, along_to, across_from, across_to, middle_along, middle_across),
        twist,
        beyond,
        facing,
    );
}

// Whether two opposite edges, `first` and `second` long, are both points,
// next to the line through the middle between them, `middle` long.
fn lod_pointed(first: f32, second: f32, middle: f32) -> bool {
    return max(first, second) <= 1e-3 * middle;
}

// `lod_look` from what `lod_edge_of` says of each of `LOD_LINES`, in turn,
// the most `lod_twist` does of its quarters, and what `beyond` and `facing` are after all of
// them.
fn lod_look_of(lines: array<vec4<f32>, LOD_LINES>, twist: f32, beyond: u32, facing: LodFacing) -> LodLook {
    let along_from = lines[0];
    let along_to = lines[1];
    let across_from = lines[2];
    let across_to = lines[3];
    let middle_along = lines[4];
    let middle_across = lines[5];
    // Where both edges of one way are points, the poles of a sphere, a
    // single step the other way goes from point to point and covers
    // nothing: it takes two at least, so that the middle is in between.
    // With one point, a fan as of a cap, one step is enough. The edges that
    // way are shared with the pieces next to it, which have the same
    // points, so they agree.
    let least = vec2<f32>(
        select(1.0, 2.0, lod_pointed(across_from.z, across_to.z, middle_across.z)),
        select(1.0, 2.0, lod_pointed(along_from.z, along_to.z, middle_along.z)),
    );
    var along = max(vec2<f32>(along_from.x, along_to.x), vec2<f32>(least.x));
    var across = max(vec2<f32>(across_from.x, across_to.x), vec2<f32>(least.y));
    var inside = max(
        vec2<f32>(max(along.x, along.y), max(across.x, across.y)),
        vec2<f32>(middle_along.x, middle_across.x),
    );
    var wanted = max(
        vec2<f32>(max(along_from.y, along_to.y), max(across_from.y, across_to.y)),
        vec2<f32>(middle_along.y, middle_across.y),
    );
    // The edges stay as they are: a twist does not bend them.
    let limit = vec2<f32>(
        max(middle_along.w, max(along_from.w, along_to.w)),
        max(middle_across.w, max(across_from.w, across_to.w)),
    );
    inside = min(lod_twist_steps(inside, twist, limit), vec2<f32>(f32(1u << args.max_detail_level)));
    wanted = lod_twist_steps(wanted, twist, limit);
    // An edge which is a point, like the tip of a cone, meets what is next
    // to it however many steps it has. With those of the inside, each cell
    // has the normal and texture there of where it goes around the point.
    along = select(along, inside.xx, vec2<f32>(along_from.z, along_to.z) <= vec2<f32>(1e-3 * middle_along.z));
    across = select(across, inside.yy, vec2<f32>(across_from.z, across_to.z) <= vec2<f32>(1e-3 * middle_across.z));
    return LodLook(Lod(along, across, inside), beyond != 0u, wanted, lod_turned_away(facing));
}

// Set in the word of a record which says which piece it is, where its
// triangles have to go around the other way than the grid does: where
// either the piece is mirrored, see `lod_mirrored`, or the camera is.
const LOD_MIRRORED: u32 = 1u << 24u;

// Set in an entry of the sorted list which is not a record but a patch,
// drawn whole with a single step: see `cs_split`. What reads an entry takes
// both.
const LOD_SINGLE: u32 = 1u << 31u;

// `LOD_MIRRORED` of such a patch, in its entry. There are never as many
// patches.
const LOD_SINGLE_MIRRORED: u32 = 1u << 30u;

// Only references are ever drawn without a record.
fn lod_is_single(record: u32) -> bool {
    return DRAWS_REFERENCES && (record & LOD_SINGLE) != 0u;
}

fn lod_record_mirrored(record: u32) -> bool {
    if (lod_is_single(record)) {
        return (record & LOD_SINGLE_MIRRORED) != 0u;
    }
    return (lod_records[record * LOD_RECORD_WORDS + 1u] & LOD_MIRRORED) != 0u;
}

// Record `record` of the prepass: the piece it is, and how fine it is
// drawn.
fn lod_record_sub(record: u32) -> Sub {
    // The element is read in one place for both: in two, the mesh shader
    // would hold it twice, and fewer of them would run at once.
    var index = record & ~(LOD_SINGLE | LOD_SINGLE_MIRRORED);
    var piece = 0u;
    if (!lod_is_single(record)) {
        let base = record * LOD_RECORD_WORDS;
        index = lod_records[base];
        piece = lod_records[base + 1u];
    }
    return sub_of(element(index), piece);
}

fn lod_record_lod(record: u32) -> Lod {
    if (lod_is_single(record)) {
        return Lod(vec2<f32>(1.0), vec2<f32>(1.0), vec2<f32>(1.0));
    }
    let base = record * LOD_RECORD_WORDS + 2u;
    let words = array<u32, 6>(
        lod_records[base], lod_records[base + 1u], lod_records[base + 2u],
        lod_records[base + 3u], lod_records[base + 4u], lod_records[base + 5u],
    );
    return Lod(
        bitcast<vec2<f32>>(vec2<u32>(words[0], words[1])),
        bitcast<vec2<f32>>(vec2<u32>(words[2], words[3])),
        bitcast<vec2<f32>>(vec2<u32>(words[4], words[5])),
    );
}

// The detail levels of the grid of a bucket, along and across.
fn lod_bucket_detail_levels(bucket: u32) -> vec2<u32> {
    return vec2<u32>(bucket / (LOD_MAX_DETAIL_LEVEL + 1u), bucket % (LOD_MAX_DETAIL_LEVEL + 1u));
}

// With mesh shaders a large patch is cut into blocks of this many cells
// along each side, one mesh shader each. Small ones are bundled: several
// patches of the same bucket share one.
const LOD_MESH_BLOCK: u32 = 8u;
// What one mesh shader can make at most.
const LOD_MESH_VERTICES: u32 = 81u;
const LOD_MESH_TRIANGLES: u32 = 128u;

// How many patches of a bucket of `detail_levels` one mesh shader makes whole, or
// 0 when each is cut into blocks.
fn lod_mesh_bundle(detail_levels: vec2<u32>) -> u32 {
    let cells = vec2<u32>(1u) << detail_levels;
    let vertices = (cells.x + 1u) * (cells.y + 1u);
    let triangles = cells.x * cells.y * 2u;
    return min(LOD_MESH_VERTICES / vertices, LOD_MESH_TRIANGLES / triangles);
}

// Into how many blocks along and across a patch of `detail_levels` is cut.
fn lod_mesh_blocks(detail_levels: vec2<u32>) -> vec2<u32> {
    let cells = vec2<u32>(1u) << detail_levels;
    return (cells + LOD_MESH_BLOCK - 1u) / LOD_MESH_BLOCK;
}

// How many mesh shaders `count` patches of a bucket of `detail_levels` take.
fn lod_mesh_groups(detail_levels: vec2<u32>, count: u32) -> u32 {
    let bundle = lod_mesh_bundle(detail_levels);
    if (bundle != 0u) {
        return (count + bundle - 1u) / bundle;
    }
    let blocks = lod_mesh_blocks(detail_levels);
    return count * blocks.x * blocks.y;
}
