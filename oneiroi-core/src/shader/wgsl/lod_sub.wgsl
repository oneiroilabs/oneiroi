// A piece of a patch: the part of it from `low` to `high` in `u` and `v`.
// A patch which is not cut is a single piece from 0 to 1.
struct Sub {
    piece: PIECE,
    low: vec2<f32>,
    high: vec2<f32>,
}

// What a record of the prepass holds, in words: the patch (or
// `LOD_EMPTY`), which piece of it, how fine it is drawn, and its bucket.
const LOD_EMPTY: u32 = 0xffffffffu;
const LOD_NO_BUCKET: u32 = 0xffffffffu;

// Piece `sub` of `piece`: its place `i` along and `j` across out of `2^a`
// along and `2^b` across, `i | j << 8 | a << 16 | b << 20`. The cuts are
// powers of two, so where pieces meet both have exactly the same `u` or
// `v`.
fn sub_of(piece: PIECE, sub: u32) -> Sub {
    let place = vec2<u32>(sub & 0xffu, (sub >> 8u) & 0xffu);
    let cuts = vec2<f32>(vec2<u32>(1u) << vec2<u32>((sub >> 16u) & 0xfu, (sub >> 20u) & 0xfu));
    return Sub(piece, vec2<f32>(place) / cuts, vec2<f32>(place + vec2<u32>(1u)) / cuts);
}

// Where `uv` of a piece is on its patch: exactly `low` at 0 and `high` at 1.
fn sub_uv(sub: Sub, uv: vec2<f32>) -> vec2<f32> {
    return sub.low * (vec2<f32>(1.0) - uv) + sub.high * uv;
}

fn sub_row(sub: Sub, u: f32) -> SurfaceRow {
    return surface_row(sub.piece, sub_uv(sub, vec2<f32>(u, 0.0)).x);
}

fn sub_at(sub: Sub, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint {
    return surface_at(sub.piece, row, sub_uv(sub, uv));
}

fn sub_point(sub: Sub, uv: vec2<f32>) -> SurfacePoint {
    return surface_point(sub.piece, sub_uv(sub, uv));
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
    way: vec3<f32>,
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
    let way = normalize(looking);
    (*facing).away = min((*facing).away, dot(normal, way));
    if (!first && (*facing).after) {
        (*facing).bend = min((*facing).bend, dot(normal, (*facing).normal));
        (*facing).sweep = min((*facing).sweep, dot(way, (*facing).way));
    }
    (*facing).normal = normal;
    (*facing).way = way;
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

// How many steps the edge from `a` to `b` gets, and how many it would like
// to get: its length on screen in steps of the size which was asked for.
// `beyond` keeps the sides of what the camera sees which all points looked
// at so far are beyond, `facing` which way they face, see `lod_look`.
fn lod_edge(sub: Sub, a: vec2<f32>, b: vec2<f32>, beyond: ptr<function, u32>, facing: ptr<function, LodFacing>) -> vec2<f32> {
    let start = sub_point(sub, a);
    let first = start.position;
    *beyond &= lod_beyond(first);
    lod_face(facing, start, true);
    var last = first;
    var length = 0.0;
    var on_screen = 0.0;
    for (var step = 1u; step <= 4u; step++) {
        let point = sub_point(sub, mix(a, b, f32(step) / 4.0));
        let next = point.position;
        *beyond &= lod_beyond(next);
        lod_face(facing, point, false);
        length += distance(last, next);
        on_screen += distance(lod_pixels(last), lod_pixels(next));
        last = next;
    }

    // An edge which ends where it starts goes around something. With
    // fewer than four steps there would be nothing left of that.
    var least = 1.0;
    if (distance(first, last) < 1e-3 * length) {
        least = 4.0;
    }
    let most = f32(1u << args.max_level);
    let wanted = max(on_screen / max(args.pixels, 1.0), least);
    return vec2<f32>(min(wanted, most), wanted);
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

// Looks at the four edges of a piece and at the lines through its middle
// both ways. The edges say how many steps each of them gets, so that a
// piece next to it agrees. The middle lines tell how large the inside is
// where that is more than the edges: a sphere of a single patch has its
// poles for edges, which are points, and its equator in the middle.
//
// The piece is hidden when all of those points are beyond the same side
// of what the camera sees, with room to spare for what bulges out
// between them. It is turned away when all of them face away from the
// camera, with room to spare for how far it bends between them: surfaces
// have one side, the one their normals point to.
fn lod_look(sub: Sub) -> LodLook {
    var beyond = 31u;
    var facing = lod_facing_start();
    let along_from = lod_edge(sub, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), &beyond, &facing);
    let along_to = lod_edge(sub, vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0), &beyond, &facing);
    let across_from = lod_edge(sub, vec2<f32>(0.0, 0.0), vec2<f32>(0.0, 1.0), &beyond, &facing);
    let across_to = lod_edge(sub, vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), &beyond, &facing);
    let middle_along = lod_edge(sub, vec2<f32>(0.0, 0.5), vec2<f32>(1.0, 0.5), &beyond, &facing);
    let middle_across = lod_edge(sub, vec2<f32>(0.5, 0.0), vec2<f32>(0.5, 1.0), &beyond, &facing);
    let along = vec2<f32>(along_from.x, along_to.x);
    let across = vec2<f32>(across_from.x, across_to.x);
    let inside = max(
        vec2<f32>(max(along.x, along.y), max(across.x, across.y)),
        vec2<f32>(middle_along.x, middle_across.x),
    );
    let wanted = max(
        vec2<f32>(max(along_from.y, along_to.y), max(across_from.y, across_to.y)),
        vec2<f32>(middle_along.y, middle_across.y),
    );
    return LodLook(Lod(along, across, inside), beyond != 0u, wanted, lod_turned_away(facing));
}

// Record `record` of the prepass: the piece it is, and how fine it is
// drawn.
fn lod_record_sub(record: u32) -> Sub {
    let base = record * LOD_RECORD_WORDS;
    return sub_of(element(lod_records[base]), lod_records[base + 1u]);
}

fn lod_record_lod(record: u32) -> Lod {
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

// The levels of the grid of a bucket, along and across.
fn lod_bucket_levels(bucket: u32) -> vec2<u32> {
    return vec2<u32>(bucket / (LOD_MAX_LEVEL + 1u), bucket % (LOD_MAX_LEVEL + 1u));
}
