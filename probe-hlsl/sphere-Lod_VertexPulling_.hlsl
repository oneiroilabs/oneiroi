struct SurfacePoint {
    float3 position;
    int _pad1_0;
    float3 normal;
    int _end_pad_0;
};

struct LodArgs {
    row_major float4x4 view_projection;
    float4 light;
    float4 color;
    float4 eye;
    float2 viewport;
    float pixels;
    uint offset;
    uint max_level;
    uint debug;
    uint patches;
    uint capacity;
    uint extra;
    uint max_split;
    int _end_pad_0;
    int _end_pad_1;
};

struct Lod {
    float2 along;
    float2 across;
    float2 inside;
};

struct Sphere {
    float4 rotation;
    float3 origin;
    int _pad2_0;
    float3 radii;
    int _end_pad_0;
};

struct Sub {
    Sphere piece;
    float2 low;
    float2 high;
};

struct LodFacing {
    float away;
    float bend;
    float sweep;
    bool unsure;
    float3 normal;
    int _pad5_0;
    float3 way;
    bool after;
};

struct LodLook {
    Lod lod;
    bool hidden;
    int _pad2_0;
    float2 wanted;
    bool turned_away;
    int _end_pad_0;
};

struct VertexOutput {
    float4 position : SV_Position;
    float3 normal : LOC0;
    float detail : LOC1;
    nointerpolation uint group : LOC2;
};

static const uint LOD_RECORD_WORDS = 9u;
static const uint LOD_MAX_LEVEL = 7u;
static const uint LOD_BUCKETS = 64u;
static const uint LOD_BUCKET_SHIFT = 17u;
static const uint LOD_LOOK_ARGS = 0u;
static const uint LOD_TASK_ARGS = 4u;
static const uint LOD_DRAW_ARGS = 8u;
static const uint LOD_EXTRA = 264u;
static const uint LOD_TRIANGLES = 265u;
static const uint LOD_TOTAL = 266u;
static const uint LOD_TURNED_AWAY = 267u;
static const uint LOD_COUNTS = 268u;
static const uint LOD_CURSORS = 332u;
static const uint LOD_BASES = 396u;
static const uint LOD_TASK_GROUP = 16u;
static const uint FOLD = 32768u;
static const uint LOD_SHADED = 0u;
static const uint LOD_DETAIL = 1u;
static const uint LOD_MESHLETS = 2u;
static const uint LOD_FACING = 3u;
static const uint LOD_EMPTY = 4294967295u;
static const uint LOD_NO_BUCKET = 4294967295u;

ByteAddressBuffer page : register(t0);
cbuffer args : register(b1) { LodArgs args; }
ByteAddressBuffer lod_records : register(t7);
ByteAddressBuffer lod_order : register(t8);
ByteAddressBuffer lod_state : register(t9);

struct FragmentInput_fs_main {
    float3 normal_2 : LOC0;
    float detail : LOC1;
    nointerpolation uint group : LOC2;
    float4 position_4 : SV_Position;
};

struct VertexOutput_vs_main {
    float3 normal_3 : LOC0;
    float detail_1 : LOC1;
    nointerpolation uint group_1 : LOC2;
    float4 position_5 : SV_Position;
};

uint lod_beyond(float3 position)
{
    uint sides = 0u;

    float4x4 _e3 = args.view_projection;
    float4 clip_ = mul(float4(position, 1.0), _e3);
    float reach = (clip_.w * 1.5);
    uint _e12 = sides;
    sides = (_e12 | uint((clip_.x < -(reach))));
    uint _e18 = sides;
    sides = (_e18 | (uint((clip_.x > reach)) << 1u));
    uint _e25 = sides;
    sides = (_e25 | (uint((clip_.y < -(reach))) << 2u));
    uint _e33 = sides;
    sides = (_e33 | (uint((clip_.y > reach)) << 3u));
    uint _e40 = sides;
    sides = (_e40 | (uint((clip_.w < 0.0)) << 4u));
    uint _e48 = sides;
    return _e48;
}

float3 lod_looking(float3 position_1)
{
    float _e4 = args.eye.w;
    float4 _e8 = args.eye;
    return ((position_1 * _e4) - _e8.xyz);
}

float lod_facing(float3 position_2, float3 normal)
{
    bool local = (bool)0;

    const float3 _e2 = lod_looking(position_2);
    if (!((dot(normal, normal) < 1e-12))) {
        local = (dot(_e2, _e2) < 1e-12);
    } else {
        local = true;
    }
    bool _e13 = local;
    if (_e13) {
        return 0.0;
    }
    return -(dot(normalize(normal), normalize(_e2)));
}

float2 lod_inside(Lod lod)
{
    return lod.inside;
}

float lod_detail(Lod lod_1)
{
    const float2 _e1 = lod_inside(lod_1);
    uint _e8 = args.max_level;
    return (log2(max(_e1.x, _e1.y)) / float(max(_e8, 1u)));
}

float lod_vertex_detail(Lod lod_2, SurfacePoint point_)
{
    uint _e4 = args.debug;
    if ((_e4 == LOD_FACING)) {
        const float _e9 = lod_facing(point_.position, point_.normal);
        return _e9;
    }
    const float _e10 = lod_detail(lod_2);
    return _e10;
}

float2 lod_pixels(float3 position_3)
{
    float4x4 _e3 = args.view_projection;
    float4 clip_1 = mul(float4(position_3, 1.0), _e3);
    float2 _e20 = args.viewport;
    return ((((clip_1.xy / (max(clip_1.w, 0.0001)).xx) * 0.5) + (0.5).xx) * _e20);
}

uint naga_f2u32(float value) {
    return uint(clamp(value, 0.0, 4294967000.0));
}

uint lod_level(float factor)
{
    return naga_f2u32(ceil(log2(max(factor, 1.0))));
}

float lod_morph(uint index, uint grid_level, float factor_1)
{
    float place = (float)0;
    bool local_1 = (bool)0;

    const uint _e3 = lod_level(factor_1);
    uint level = min(_e3, grid_level);
    uint shift = (grid_level - level);
    uint k = ((index + ((1u << shift) >> 1u)) >> shift);
    float steps = float((1u << level));
    place = (float(k) / steps);
    if ((level > 0u)) {
        local_1 = ((k & 1u) == 1u);
    } else {
        local_1 = false;
    }
    bool _e27 = local_1;
    if (_e27) {
        float coarser = float((1u << (level - 1u)));
        float slid = clamp(((factor_1 - coarser) / coarser), 0.0, 1.0);
        float _e42 = place;
        place = lerp((float((k - 1u)) / steps), _e42, slid);
    }
    float _e44 = place;
    return _e44;
}

float2 lod_uv(Lod lod_3, uint2 levels, uint2 index_1)
{
    float2 factor_2 = (float2)0;

    const float2 _e3 = lod_inside(lod_3);
    const uint _e5 = lod_level(_e3.x);
    const uint _e7 = lod_level(_e3.y);
    uint2 needed = min(uint2(_e5, _e7), levels);
    uint2 shift_1 = (levels - needed);
    uint2 k_1 = ((index_1 + (((1u).xx << shift_1) >> (1u).xx)) >> shift_1);
    uint2 last_1 = ((1u).xx << needed);
    factor_2 = _e3;
    if ((k_1.y == 0u)) {
        factor_2.x = lod_3.along.x;
    } else {
        if ((k_1.y == last_1.y)) {
            factor_2.x = lod_3.along.y;
        }
    }
    if ((k_1.x == 0u)) {
        factor_2.y = lod_3.across.x;
    } else {
        if ((k_1.x == last_1.x)) {
            factor_2.y = lod_3.across.y;
        }
    }
    float _e50 = factor_2.x;
    const float _e51 = lod_morph(k_1.x, needed.x, _e50);
    float _e55 = factor_2.y;
    const float _e56 = lod_morph(k_1.y, needed.y, _e55);
    return float2(_e51, _e56);
}

Sphere ConstructSphere(float4 arg0, float3 arg1, float3 arg2) {
    Sphere ret = (Sphere)0;
    ret.rotation = arg0;
    ret.origin = arg1;
    ret.radii = arg2;
    return ret;
}

Sphere element(uint index_2)
{
    uint _e3 = args.offset;
    uint base = (_e3 + (index_2 * 10u));
    uint _e11 = asuint(page.Load((base + 0u)*4));
    uint _e17 = asuint(page.Load((base + 1u)*4));
    uint _e23 = asuint(page.Load((base + 2u)*4));
    uint _e29 = asuint(page.Load((base + 3u)*4));
    uint _e36 = asuint(page.Load((base + 4u)*4));
    uint _e42 = asuint(page.Load((base + 5u)*4));
    uint _e48 = asuint(page.Load((base + 6u)*4));
    uint _e55 = asuint(page.Load((base + 7u)*4));
    uint _e61 = asuint(page.Load((base + 8u)*4));
    uint _e67 = asuint(page.Load((base + 9u)*4));
    const Sphere sphere = ConstructSphere(float4(asfloat(_e11), asfloat(_e17), asfloat(_e23), asfloat(_e29)), float3(asfloat(_e36), asfloat(_e42), asfloat(_e48)), float3(asfloat(_e55), asfloat(_e61), asfloat(_e67)));
    return sphere;
}

bool piece_present(uint index_3)
{
    return true;
}

uint piece_count()
{
    uint _e2 = args.patches;
    return _e2;
}

float3 primitive_rotate(float4 q, float3 v)
{
    float3 t = (2.0 * cross(q.xyz, v));
    return ((v + (q.w * t)) + cross(q.xyz, t));
}

float2 primitive_turn(float turns)
{
    float angle = (frac(turns) * 6.2831855);
    return float2(sin(angle), cos(angle));
}

float2 surface_row(Sphere piece, float u)
{
    float angle_1 = (3.1415927 * (u - 0.5));
    return float2(max(cos(angle_1), 0.0), sin(angle_1));
}

SurfacePoint ConstructSurfacePoint(float3 arg0, float3 arg1) {
    SurfacePoint ret = (SurfacePoint)0;
    ret.position = arg0;
    ret.normal = arg1;
    return ret;
}

SurfacePoint surface_at(Sphere piece_1, float2 row, float2 uv)
{
    float3 normal_1 = (0.0).xxx;

    const float2 _e4 = primitive_turn(uv.y);
    float3 direction = float3((row.x * _e4.x), row.y, (row.x * _e4.y));
    float3 r = abs(piece_1.radii);
    float3 gradient = (direction * float3((r.y * r.z), (r.x * r.z), (r.x * r.y)));
    if ((dot(gradient, gradient) > 0.0)) {
        normal_1 = normalize(gradient);
    }
    const float3 _e36 = primitive_rotate(piece_1.rotation, (piece_1.radii * direction));
    float3 _e40 = normal_1;
    const float3 _e41 = primitive_rotate(piece_1.rotation, _e40);
    const SurfacePoint surfacepoint = ConstructSurfacePoint((_e36 + piece_1.origin), _e41);
    return surfacepoint;
}

Sphere surface_split_from(Sphere piece_2)
{
    const Sphere sphere_1 = piece_2;
    return sphere_1;
}

SurfacePoint surface_point(Sphere piece_3, float2 uv_1)
{
    const float2 _e3 = surface_row(piece_3, uv_1.x);
    const SurfacePoint _e4 = surface_at(piece_3, _e3, uv_1);
    const SurfacePoint surfacepoint_1 = _e4;
    return surfacepoint_1;
}

Sub ConstructSub(Sphere arg0, float2 arg1, float2 arg2) {
    Sub ret = (Sub)0;
    ret.piece = arg0;
    ret.low = arg1;
    ret.high = arg2;
    return ret;
}

Sub sub_of(Sphere piece_4, uint sub)
{
    uint2 place_1 = uint2((sub & 255u), ((sub >> 8u) & 255u));
    float2 cuts = float2(((1u).xx << uint2(((sub >> 16u) & 15u), ((sub >> 20u) & 15u))));
    const Sub sub_7 = ConstructSub(piece_4, (float2(place_1) / cuts), (float2((place_1 + (1u).xx)) / cuts));
    return sub_7;
}

float2 sub_uv(Sub sub_1, float2 uv_2)
{
    return ((sub_1.low * ((1.0).xx - uv_2)) + (sub_1.high * uv_2));
}

float2 sub_row(Sub sub_2, float u_1)
{
    const float2 _e5 = sub_uv(sub_2, float2(u_1, 0.0));
    const float2 _e7 = surface_row(sub_2.piece, _e5.x);
    return _e7;
}

SurfacePoint sub_at(Sub sub_3, float2 row_1, float2 uv_3)
{
    const float2 _e4 = sub_uv(sub_3, uv_3);
    const SurfacePoint _e5 = surface_at(sub_3.piece, row_1, _e4);
    const SurfacePoint surfacepoint_2 = _e5;
    return surfacepoint_2;
}

SurfacePoint sub_point(Sub sub_4, float2 uv_4)
{
    const float2 _e3 = sub_uv(sub_4, uv_4);
    const SurfacePoint _e4 = surface_point(sub_4.piece, _e3);
    const SurfacePoint surfacepoint_3 = _e4;
    return surfacepoint_3;
}

LodFacing ConstructLodFacing(float arg0, float arg1, float arg2, bool arg3, float3 arg4, float3 arg5, bool arg6) {
    LodFacing ret = (LodFacing)0;
    ret.away = arg0;
    ret.bend = arg1;
    ret.sweep = arg2;
    ret.unsure = arg3;
    ret.normal = arg4;
    ret.way = arg5;
    ret.after = arg6;
    return ret;
}

LodFacing lod_facing_start()
{
    const LodFacing lodfacing = ConstructLodFacing(1.0, 1.0, 1.0, false, (0.0).xxx, (0.0).xxx, false);
    return lodfacing;
}

void lod_face(inout LodFacing facing, SurfacePoint point_1, bool first)
{
    bool local_2 = (bool)0;
    bool local_3 = (bool)0;

    const float3 _e4 = lod_looking(point_1.position);
    if (!((dot(point_1.normal, point_1.normal) < 1e-12))) {
        local_2 = (dot(_e4, _e4) < 1e-12);
    } else {
        local_2 = true;
    }
    bool _e17 = local_2;
    if (_e17) {
        facing.unsure = true;
        facing.after = false;
        return;
    }
    float3 normal_4 = normalize(point_1.normal);
    float3 way = normalize(_e4);
    float _e27 = facing.away;
    facing.away = min(_e27, dot(normal_4, way));
    if (!(first)) {
        bool _e34 = facing.after;
        local_3 = _e34;
    } else {
        local_3 = false;
    }
    bool _e36 = local_3;
    if (_e36) {
        float _e39 = facing.bend;
        float3 _e41 = facing.normal;
        facing.bend = min(_e39, dot(normal_4, _e41));
        float _e46 = facing.sweep;
        float3 _e48 = facing.way;
        facing.sweep = min(_e46, dot(way, _e48));
    }
    facing.normal = normal_4;
    facing.way = way;
    facing.after = true;
    return;
}

bool lod_turned_away(LodFacing facing_1)
{
    bool local_4 = (bool)0;

    float turn = (2.0 * (acos(clamp(facing_1.bend, -1.0, 1.0)) + acos(clamp(facing_1.sweep, -1.0, 1.0))));
    if (!(facing_1.unsure)) {
        local_4 = (turn >= 1.5707964);
    } else {
        local_4 = true;
    }
    bool _e21 = local_4;
    if (_e21) {
        return false;
    }
    return (facing_1.away > (sin(turn) + 0.001));
}

float2 lod_edge(Sub sub_5, float2 a, float2 b, inout uint beyond, inout LodFacing facing_2)
{
    float3 last = (float3)0;
    float length_ = 0.0;
    float on_screen = 0.0;
    uint step_ = 1u;
    float least = 1.0;

    const SurfacePoint _e5 = sub_point(sub_5, a);
    float3 first_1 = _e5.position;
    uint _e7 = beyond;
    const uint _e8 = lod_beyond(first_1);
    beyond = (_e7 & _e8);
    lod_face(facing_2, _e5, true);
    last = first_1;
    uint2 loop_bound = uint2(4294967295u, 4294967295u);
    bool loop_init = true;
    while(true) {
        if (all(loop_bound == uint2(0u, 0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e43 = step_;
            step_ = (_e43 + 1u);
        }
        loop_init = false;
        uint _e18 = step_;
        if ((_e18 <= 4u)) {
        } else {
            break;
        }
        {
            uint _e21 = step_;
            const SurfacePoint _e26 = sub_point(sub_5, lerp(a, b, (float(_e21) / 4.0)));
            float3 next = _e26.position;
            uint _e28 = beyond;
            const uint _e29 = lod_beyond(next);
            beyond = (_e28 & _e29);
            lod_face(facing_2, _e26, false);
            float _e32 = length_;
            float3 _e33 = last;
            length_ = (_e32 + distance(_e33, next));
            float _e36 = on_screen;
            float3 _e37 = last;
            const float2 _e38 = lod_pixels(_e37);
            const float2 _e39 = lod_pixels(next);
            on_screen = (_e36 + distance(_e38, _e39));
            last = next;
        }
    }
    float3 _e47 = last;
    float _e49 = length_;
    if ((distance(first_1, _e47) < (0.001 * _e49))) {
        least = 4.0;
    }
    uint _e57 = args.max_level;
    float most = float((1u << _e57));
    float _e60 = on_screen;
    float _e63 = args.pixels;
    float _e67 = least;
    float wanted = max((_e60 / max(_e63, 1.0)), _e67);
    return float2(min(wanted, most), wanted);
}

Lod ConstructLod(float2 arg0, float2 arg1, float2 arg2) {
    Lod ret = (Lod)0;
    ret.along = arg0;
    ret.across = arg1;
    ret.inside = arg2;
    return ret;
}

LodLook ConstructLodLook(Lod arg0, bool arg1, float2 arg2, bool arg3) {
    LodLook ret = (LodLook)0;
    ret.lod = arg0;
    ret.hidden = arg1;
    ret.wanted = arg2;
    ret.turned_away = arg3;
    return ret;
}

LodLook lod_look(Sub sub_6)
{
    uint beyond_1 = 31u;
    LodFacing facing_3 = (LodFacing)0;

    const LodFacing _e3 = lod_facing_start();
    facing_3 = _e3;
    const float2 _e11 = lod_edge(sub_6, float2(0.0, 0.0), float2(1.0, 0.0), beyond_1, facing_3);
    const float2 _e18 = lod_edge(sub_6, float2(0.0, 1.0), float2(1.0, 1.0), beyond_1, facing_3);
    const float2 _e25 = lod_edge(sub_6, float2(0.0, 0.0), float2(0.0, 1.0), beyond_1, facing_3);
    const float2 _e32 = lod_edge(sub_6, float2(1.0, 0.0), float2(1.0, 1.0), beyond_1, facing_3);
    const float2 _e39 = lod_edge(sub_6, float2(0.0, 0.5), float2(1.0, 0.5), beyond_1, facing_3);
    const float2 _e46 = lod_edge(sub_6, float2(0.5, 0.0), float2(0.5, 1.0), beyond_1, facing_3);
    float2 along = float2(_e11.x, _e18.x);
    float2 across = float2(_e25.x, _e32.x);
    float2 inside = max(float2(max(along.x, along.y), max(across.x, across.y)), float2(_e39.x, _e46.x));
    float2 wanted_1 = max(float2(max(_e11.y, _e18.y), max(_e25.y, _e32.y)), float2(_e39.y, _e46.y));
    uint _e76 = beyond_1;
    LodFacing _e79 = facing_3;
    const bool _e80 = lod_turned_away(_e79);
    const LodLook lodlook = ConstructLodLook(ConstructLod(along, across, inside), (_e76 != 0u), wanted_1, _e80);
    return lodlook;
}

Sub lod_record_sub(uint record)
{
    uint base_1 = (record * LOD_RECORD_WORDS);
    uint _e5 = asuint(lod_records.Load(base_1*4));
    const Sphere _e6 = element(_e5);
    uint _e11 = asuint(lod_records.Load((base_1 + 1u)*4));
    const Sub _e12 = sub_of(_e6, _e11);
    const Sub sub_8 = _e12;
    return sub_8;
}

typedef uint ret_Constructarray6_uint_[6];
ret_Constructarray6_uint_ Constructarray6_uint_(uint arg0, uint arg1, uint arg2, uint arg3, uint arg4, uint arg5) {
    uint ret[6] = { arg0, arg1, arg2, arg3, arg4, arg5 };
    return ret;
}

Lod lod_record_lod(uint record_1)
{
    uint base_2 = ((record_1 * LOD_RECORD_WORDS) + 2u);
    uint _e7 = asuint(lod_records.Load(base_2*4));
    uint _e12 = asuint(lod_records.Load((base_2 + 1u)*4));
    uint _e17 = asuint(lod_records.Load((base_2 + 2u)*4));
    uint _e22 = asuint(lod_records.Load((base_2 + 3u)*4));
    uint _e27 = asuint(lod_records.Load((base_2 + 4u)*4));
    uint _e32 = asuint(lod_records.Load((base_2 + 5u)*4));
    uint words[6] = Constructarray6_uint_(_e7, _e12, _e17, _e22, _e27, _e32);
    const Lod lod_4 = ConstructLod(asfloat(uint2(words[0], words[1])), asfloat(uint2(words[2], words[3])), asfloat(uint2(words[4], words[5])));
    return lod_4;
}

uint naga_div(uint lhs, uint rhs) {
    return lhs / (rhs == 0u ? 1u : rhs);
}

uint naga_mod(uint lhs, uint rhs) {
    return lhs % (rhs == 0u ? 1u : rhs);
}

uint2 lod_bucket_levels(uint bucket)
{
    return uint2(naga_div(bucket, 8u), naga_mod(bucket, 8u));
}

uint lod_hash(uint value)
{
    uint state = ((value * 747796405u) + 2891336453u);
    uint word = (((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u);
    return ((word >> 22u) ^ word);
}

float3 lod_hue(uint hash)
{
    float hue = (float((hash & 65535u)) / 65535.0);
    float3 rgb = clamp((abs(((frac(((hue).xxx + float3(0.0, 0.6666667, 0.33333334))) * 6.0) - (3.0).xxx)) - (1.0).xxx), (0.0).xxx, (1.0).xxx);
    return lerp(rgb, (1.0).xxx, 0.2);
}

float4 fs_main(FragmentInput_fs_main fragmentinput_fs_main) : SV_Target0
{
    VertexOutput input = { fragmentinput_fs_main.position_4, fragmentinput_fs_main.normal_2, fragmentinput_fs_main.detail, fragmentinput_fs_main.group };
    float3 color = (float3)0;

    float4 _e5 = args.light;
    float diffuse = abs(dot(normalize(input.normal), normalize(_e5.xyz)));
    float4 _e12 = args.color;
    color = _e12.xyz;
    uint _e17 = args.debug;
    if ((_e17 == LOD_DETAIL)) {
        color = lerp(float3(0.0, 0.2, 1.0), float3(1.0, 0.2, 0.0), input.detail);
    } else {
        uint _e32 = args.debug;
        if ((_e32 == LOD_MESHLETS)) {
            const uint _e36 = lod_hash(input.group);
            const float3 _e37 = lod_hue(_e36);
            color = _e37;
        } else {
            uint _e40 = args.debug;
            if ((_e40 == LOD_FACING)) {
                color = ((input.detail >= 0.0) ? float3(0.2, 0.4, 1.0) : float3(0.9, 0.1, 0.1));
            }
        }
    }
    float3 _e55 = color;
    return float4((_e55 * (0.2 + (0.8 * diffuse))), 1.0);
}

typedef uint2 ret_Constructarray6_uint2_[6];
ret_Constructarray6_uint2_ Constructarray6_uint2_(uint2 arg0, uint2 arg1, uint2 arg2, uint2 arg3, uint2 arg4, uint2 arg5) {
    uint2 ret[6] = { arg0, arg1, arg2, arg3, arg4, arg5 };
    return ret;
}

VertexOutput ConstructVertexOutput(float4 arg0, float3 arg1, float arg2, uint arg3) {
    VertexOutput ret = (VertexOutput)0;
    ret.position = arg0;
    ret.normal = arg1;
    ret.detail = arg2;
    ret.group = arg3;
    return ret;
}

VertexOutput_vs_main vs_main(uint bucket_and_vertex : LOC0, uint instance : SV_InstanceID)
{
    uint2 corners[6] = Constructarray6_uint2_(uint2(0u, 0u), uint2(0u, 1u), uint2(1u, 0u), uint2(0u, 1u), uint2(1u, 1u), uint2(1u, 0u));

    uint bucket_1 = (bucket_and_vertex >> LOD_BUCKET_SHIFT);
    uint vertex = (bucket_and_vertex & 131071u);
    const uint2 _e6 = lod_bucket_levels(bucket_1);
    uint across_1 = (1u << _e6.y);
    uint cell = naga_div(vertex, 6u);
    uint2 _e38 = corners[min(uint(naga_mod(vertex, 6u)), 5u)];
    uint2 index_4 = (uint2(naga_div(cell, across_1), naga_mod(cell, across_1)) + _e38);
    uint _e45 = asuint(lod_state.Load((LOD_BASES + bucket_1)*4));
    uint record_2 = asuint(lod_order.Load((_e45 + instance)*4));
    const Lod _e49 = lod_record_lod(record_2);
    const Sub _e50 = lod_record_sub(record_2);
    const float2 _e51 = lod_uv(_e49, _e6, index_4);
    const SurfacePoint _e52 = sub_point(_e50, _e51);
    float4x4 _e55 = args.view_projection;
    const float _e61 = lod_vertex_detail(_e49, _e52);
    const VertexOutput vertexoutput = ConstructVertexOutput(mul(float4(_e52.position, 1.0), _e55), _e52.normal, _e61, record_2);
    const VertexOutput_vs_main vertexoutput_1 = { vertexoutput.normal, vertexoutput.detail, vertexoutput.group, vertexoutput.position };
    return vertexoutput_1;
}
