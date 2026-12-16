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

struct CubicNurbsSegmentCache {
    row_major float4x4 monomial_basis;
    float length_;
    float cumulative_length;
    int _pad3_0;
    int _pad3_1;
    float3 rmf_start_normal;
    int _pad4_0;
    float3 rmf_end_normal;
    int _end_pad_0;
};

struct SweptPatch {
    CubicNurbsSegmentCache spine;
    CubicNurbsSegmentCache profile;
    float2 along;
    float2 around;
    float4 miter_start;
    float4 miter_end;
    uint kind;
    int _pad7_0;
    float2 span;
    float4 scale;
};

struct CurvePoint {
    float3 position;
    int _pad1_0;
    float3 velocity;
    int _end_pad_0;
};

struct CurveFrame {
    float3 position;
    int _pad1_0;
    float3 tangent;
    int _pad2_0;
    float3 normal;
    int _pad3_0;
    float3 binormal;
    int _end_pad_0;
};

struct SweepCap {
    CurveFrame frame;
    float scale;
    int _pad2_0;
    int _pad2_1;
    int _pad2_2;
    float3 facing;
    int _end_pad_0;
};

struct SweepRow {
    CurveFrame frame;
    float speed;
    float scale;
    float growth;
    int _pad4_0;
    float3 facing;
    int _end_pad_0;
};

struct Sub {
    SweptPatch piece;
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
RWByteAddressBuffer lod_records : register(u7);
RWByteAddressBuffer lod_order : register(u8);
RWByteAddressBuffer lod_state : register(u9);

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
    bool local_4 = (bool)0;

    const float3 _e2 = lod_looking(position_2);
    if (!((dot(normal, normal) < 1e-12))) {
        local_4 = (dot(_e2, _e2) < 1e-12);
    } else {
        local_4 = true;
    }
    bool _e13 = local_4;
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
    bool local_5 = (bool)0;

    const uint _e3 = lod_level(factor_1);
    uint level = min(_e3, grid_level);
    uint shift = (grid_level - level);
    uint k_1 = ((index + ((1u << shift) >> 1u)) >> shift);
    float steps = float((1u << level));
    place = (float(k_1) / steps);
    if ((level > 0u)) {
        local_5 = ((k_1 & 1u) == 1u);
    } else {
        local_5 = false;
    }
    bool _e27 = local_5;
    if (_e27) {
        float coarser = float((1u << (level - 1u)));
        float slid = clamp(((factor_1 - coarser) / coarser), 0.0, 1.0);
        float _e42 = place;
        place = lerp((float((k_1 - 1u)) / steps), _e42, slid);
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
    uint2 k_2 = ((index_1 + (((1u).xx << shift_1) >> (1u).xx)) >> shift_1);
    uint2 last_1 = ((1u).xx << needed);
    factor_2 = _e3;
    if ((k_2.y == 0u)) {
        factor_2.x = lod_3.along.x;
    } else {
        if ((k_2.y == last_1.y)) {
            factor_2.x = lod_3.along.y;
        }
    }
    if ((k_2.x == 0u)) {
        factor_2.y = lod_3.across.x;
    } else {
        if ((k_2.x == last_1.x)) {
            factor_2.y = lod_3.across.y;
        }
    }
    float _e50 = factor_2.x;
    const float _e51 = lod_morph(k_2.x, needed.x, _e50);
    float _e55 = factor_2.y;
    const float _e56 = lod_morph(k_2.y, needed.y, _e55);
    return float2(_e51, _e56);
}

CubicNurbsSegmentCache ConstructCubicNurbsSegmentCache(float4x4 arg0, float arg1, float arg2, float3 arg3, float3 arg4) {
    CubicNurbsSegmentCache ret = (CubicNurbsSegmentCache)0;
    ret.monomial_basis = arg0;
    ret.length_ = arg1;
    ret.cumulative_length = arg2;
    ret.rmf_start_normal = arg3;
    ret.rmf_end_normal = arg4;
    return ret;
}

SweptPatch ConstructSweptPatch(CubicNurbsSegmentCache arg0, CubicNurbsSegmentCache arg1, float2 arg2, float2 arg3, float4 arg4, float4 arg5, uint arg6, float2 arg7, float4 arg8) {
    SweptPatch ret = (SweptPatch)0;
    ret.spine = arg0;
    ret.profile = arg1;
    ret.along = arg2;
    ret.around = arg3;
    ret.miter_start = arg4;
    ret.miter_end = arg5;
    ret.kind = arg6;
    ret.span = arg7;
    ret.scale = arg8;
    return ret;
}

SweptPatch element(uint index_2)
{
    uint _e3 = args.offset;
    uint base = (_e3 + (index_2 * 67u));
    uint _e11 = asuint(page.Load((base + 0u)*4));
    uint _e17 = asuint(page.Load((base + 1u)*4));
    uint _e23 = asuint(page.Load((base + 2u)*4));
    uint _e29 = asuint(page.Load((base + 3u)*4));
    uint _e36 = asuint(page.Load((base + 4u)*4));
    uint _e42 = asuint(page.Load((base + 5u)*4));
    uint _e48 = asuint(page.Load((base + 6u)*4));
    uint _e54 = asuint(page.Load((base + 7u)*4));
    uint _e61 = asuint(page.Load((base + 8u)*4));
    uint _e67 = asuint(page.Load((base + 9u)*4));
    uint _e73 = asuint(page.Load((base + 10u)*4));
    uint _e79 = asuint(page.Load((base + 11u)*4));
    uint _e86 = asuint(page.Load((base + 12u)*4));
    uint _e92 = asuint(page.Load((base + 13u)*4));
    uint _e98 = asuint(page.Load((base + 14u)*4));
    uint _e104 = asuint(page.Load((base + 15u)*4));
    uint _e112 = asuint(page.Load((base + 16u)*4));
    uint _e118 = asuint(page.Load((base + 17u)*4));
    uint _e124 = asuint(page.Load((base + 18u)*4));
    uint _e130 = asuint(page.Load((base + 19u)*4));
    uint _e136 = asuint(page.Load((base + 20u)*4));
    uint _e143 = asuint(page.Load((base + 21u)*4));
    uint _e149 = asuint(page.Load((base + 22u)*4));
    uint _e155 = asuint(page.Load((base + 23u)*4));
    uint _e163 = asuint(page.Load((base + 24u)*4));
    uint _e169 = asuint(page.Load((base + 25u)*4));
    uint _e175 = asuint(page.Load((base + 26u)*4));
    uint _e181 = asuint(page.Load((base + 27u)*4));
    uint _e188 = asuint(page.Load((base + 28u)*4));
    uint _e194 = asuint(page.Load((base + 29u)*4));
    uint _e200 = asuint(page.Load((base + 30u)*4));
    uint _e206 = asuint(page.Load((base + 31u)*4));
    uint _e213 = asuint(page.Load((base + 32u)*4));
    uint _e219 = asuint(page.Load((base + 33u)*4));
    uint _e225 = asuint(page.Load((base + 34u)*4));
    uint _e231 = asuint(page.Load((base + 35u)*4));
    uint _e238 = asuint(page.Load((base + 36u)*4));
    uint _e244 = asuint(page.Load((base + 37u)*4));
    uint _e250 = asuint(page.Load((base + 38u)*4));
    uint _e256 = asuint(page.Load((base + 39u)*4));
    uint _e264 = asuint(page.Load((base + 40u)*4));
    uint _e270 = asuint(page.Load((base + 41u)*4));
    uint _e276 = asuint(page.Load((base + 42u)*4));
    uint _e282 = asuint(page.Load((base + 43u)*4));
    uint _e288 = asuint(page.Load((base + 44u)*4));
    uint _e295 = asuint(page.Load((base + 45u)*4));
    uint _e301 = asuint(page.Load((base + 46u)*4));
    uint _e307 = asuint(page.Load((base + 47u)*4));
    uint _e315 = asuint(page.Load((base + 48u)*4));
    uint _e321 = asuint(page.Load((base + 49u)*4));
    uint _e328 = asuint(page.Load((base + 50u)*4));
    uint _e334 = asuint(page.Load((base + 51u)*4));
    uint _e341 = asuint(page.Load((base + 52u)*4));
    uint _e347 = asuint(page.Load((base + 53u)*4));
    uint _e353 = asuint(page.Load((base + 54u)*4));
    uint _e359 = asuint(page.Load((base + 55u)*4));
    uint _e366 = asuint(page.Load((base + 56u)*4));
    uint _e372 = asuint(page.Load((base + 57u)*4));
    uint _e378 = asuint(page.Load((base + 58u)*4));
    uint _e384 = asuint(page.Load((base + 59u)*4));
    uint _e391 = asuint(page.Load((base + 60u)*4));
    uint _e396 = asuint(page.Load((base + 61u)*4));
    uint _e402 = asuint(page.Load((base + 62u)*4));
    uint _e409 = asuint(page.Load((base + 63u)*4));
    uint _e415 = asuint(page.Load((base + 64u)*4));
    uint _e421 = asuint(page.Load((base + 65u)*4));
    uint _e427 = asuint(page.Load((base + 66u)*4));
    const SweptPatch sweptpatch = ConstructSweptPatch(ConstructCubicNurbsSegmentCache(float4x4(float4(asfloat(_e11), asfloat(_e17), asfloat(_e23), asfloat(_e29)), float4(asfloat(_e36), asfloat(_e42), asfloat(_e48), asfloat(_e54)), float4(asfloat(_e61), asfloat(_e67), asfloat(_e73), asfloat(_e79)), float4(asfloat(_e86), asfloat(_e92), asfloat(_e98), asfloat(_e104))), asfloat(_e112), asfloat(_e118), float3(asfloat(_e124), asfloat(_e130), asfloat(_e136)), float3(asfloat(_e143), asfloat(_e149), asfloat(_e155))), ConstructCubicNurbsSegmentCache(float4x4(float4(asfloat(_e163), asfloat(_e169), asfloat(_e175), asfloat(_e181)), float4(asfloat(_e188), asfloat(_e194), asfloat(_e200), asfloat(_e206)), float4(asfloat(_e213), asfloat(_e219), asfloat(_e225), asfloat(_e231)), float4(asfloat(_e238), asfloat(_e244), asfloat(_e250), asfloat(_e256))), asfloat(_e264), asfloat(_e270), float3(asfloat(_e276), asfloat(_e282), asfloat(_e288)), float3(asfloat(_e295), asfloat(_e301), asfloat(_e307))), float2(asfloat(_e315), asfloat(_e321)), float2(asfloat(_e328), asfloat(_e334)), float4(asfloat(_e341), asfloat(_e347), asfloat(_e353), asfloat(_e359)), float4(asfloat(_e366), asfloat(_e372), asfloat(_e378), asfloat(_e384)), _e391, float2(asfloat(_e396), asfloat(_e402)), float4(asfloat(_e409), asfloat(_e415), asfloat(_e421), asfloat(_e427)));
    return sweptpatch;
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

float3 curve_normalize_or_zero(float3 v)
{
    float len = length(v);
    if ((len > 1e-30)) {
        return (v / (len).xxx);
    }
    return (0.0).xxx;
}

CurvePoint ConstructCurvePoint(float3 arg0, float3 arg1) {
    CurvePoint ret = (CurvePoint)0;
    ret.position = arg0;
    ret.velocity = arg1;
    return ret;
}

CurvePoint curve_point(CubicNurbsSegmentCache segment, float u)
{
    float4x4 m = segment.monomial_basis;
    float4 us = (u).xxxx;
    float4 hom = mad(mad(mad(m[0], us, m[1]), us, m[2]), us, m[3]);
    float3 position_4 = (hom.xyz / (hom.w).xxx);
    float4 derivative_1 = mad(mad(m[0], ((u * 3.0)).xxxx, (m[1] * 2.0)), us, m[2]);
    float3 velocity = ((derivative_1.xyz - (derivative_1.w * position_4)) / (hom.w).xxx);
    const CurvePoint curvepoint = ConstructCurvePoint(position_4, velocity);
    return curvepoint;
}

float3 curve_tangent(CubicNurbsSegmentCache segment_1, float u_1)
{
    float nearby = (float)0;

    const CurvePoint _e2 = curve_point(segment_1, u_1);
    float3 velocity_1 = _e2.velocity;
    float len_1 = length(velocity_1);
    if ((len_1 > 1e-30)) {
        return (velocity_1 / (len_1).xxx);
    }
    nearby = (u_1 - 0.001);
    if (((u_1 + 0.001) <= 1.0)) {
        nearby = (u_1 + 0.001);
    }
    float _e18 = nearby;
    const CurvePoint _e19 = curve_point(segment_1, _e18);
    const float3 _e21 = curve_normalize_or_zero(_e19.velocity);
    return _e21;
}

float3 curve_reference_normal(float3 tangent)
{
    float3 reference = float3(0.0, 0.0, 1.0);
    bool local_6 = (bool)0;

    float3 a_1 = abs(tangent);
    if ((a_1.x < a_1.y)) {
        local_6 = (a_1.x < a_1.z);
    } else {
        local_6 = false;
    }
    bool _e16 = local_6;
    if (_e16) {
        reference = float3(1.0, 0.0, 0.0);
    } else {
        if ((a_1.y < a_1.z)) {
            reference = float3(0.0, 1.0, 0.0);
        }
    }
    float3 _e28 = reference;
    const float3 _e30 = curve_normalize_or_zero(cross(_e28, tangent));
    return _e30;
}

float3 curve_end_tangent(float4 point_1, float4 derivative)
{
    return ((derivative.xyz * point_1.w) - (point_1.xyz * derivative.w));
}

typedef float3 ret_Constructarray2_float3_[2];
ret_Constructarray2_float3_ Constructarray2_float3_(float3 arg0, float3 arg1) {
    float3 ret[2] = { arg0, arg1 };
    return ret;
}

typedef float3 ret_curve_end_tangents[2];
ret_curve_end_tangents curve_end_tangents(CubicNurbsSegmentCache segment_2)
{
    float3 start_1 = (float3)0;
    float3 end = (float3)0;

    float4x4 m_1 = segment_2.monomial_basis;
    const float3 _e4 = curve_end_tangent(m_1[3], m_1[2]);
    start_1 = _e4;
    const float3 _e22 = curve_end_tangent((((m_1[0] + m_1[1]) + m_1[2]) + m_1[3]), (((m_1[0] * 3.0) + (m_1[1] * 2.0)) + m_1[2]));
    end = _e22;
    float3 _e24 = start_1;
    if ((length(_e24) > 1e-30)) {
        float3 _e28 = start_1;
        start_1 = normalize(_e28);
    } else {
        const float3 _e31 = curve_tangent(segment_2, 0.0);
        start_1 = _e31;
    }
    float3 _e32 = end;
    if ((length(_e32) > 1e-30)) {
        float3 _e36 = end;
        end = normalize(_e36);
    } else {
        const float3 _e39 = curve_tangent(segment_2, 1.0);
        end = _e39;
    }
    float3 _e40 = start_1;
    float3 _e41 = end;
    return Constructarray2_float3_(_e40, _e41);
}

float3 curve_rotate_arc(float3 from, float3 to, float3 v_1)
{
    float4 q = (float4)0;

    float d = dot(from, to);
    if ((d > 0.99999976)) {
        return v_1;
    }
    if ((d < -(0.99999976))) {
        float s = ((from.z >= 0.0) ? 1.0 : -1.0);
        float a_2 = (-1.0 / (s + from.z));
        float b_1 = ((from.x * from.y) * a_2);
        q = float4(b_1, (s + ((from.y * from.y) * a_2)), -(from.y), 0.0);
    } else {
        q = normalize(float4(cross(from, to), (1.0 + d)));
    }
    float4 _e37 = q;
    float3 axis = _e37.xyz;
    float _e40 = q.w;
    float _e42 = q.w;
    float _e54 = q.w;
    return (((v_1 * ((_e40 * _e42) - dot(axis, axis))) + (axis * (dot(v_1, axis) * 2.0))) + (cross(axis, v_1) * (_e54 * 2.0)));
}

CurveFrame ConstructCurveFrame(float3 arg0, float3 arg1, float3 arg2, float3 arg3) {
    CurveFrame ret = (CurveFrame)0;
    ret.position = arg0;
    ret.tangent = arg1;
    ret.normal = arg2;
    ret.binormal = arg3;
    return ret;
}

CurveFrame curve_frame(CubicNurbsSegmentCache segment_3, float u_2)
{
    float3 normal_1 = (float3)0;

    const CurvePoint _e2 = curve_point(segment_3, u_2);
    float3 position_5 = _e2.position;
    const float3 _e4 = curve_tangent(segment_3, u_2);
    const float3 _e5[2] = curve_end_tangents(segment_3);
    const float3 _e8 = curve_rotate_arc(_e5[0], _e4, segment_3.rmf_start_normal);
    const float3 _e11 = curve_rotate_arc(_e5[1], _e4, segment_3.rmf_end_normal);
    float3 blended = lerp(_e8, _e11, u_2);
    normal_1 = (blended - (_e4 * dot(blended, _e4)));
    float3 _e17 = normal_1;
    float len_2 = length(_e17);
    if ((len_2 > 1e-30)) {
        float3 _e21 = normal_1;
        normal_1 = (_e21 / (len_2).xxx);
    } else {
        const float3 _e24 = curve_reference_normal(_e4);
        normal_1 = _e24;
    }
    float3 _e25 = normal_1;
    const float3 _e27 = curve_normalize_or_zero(cross(_e4, _e25));
    float3 _e28 = normal_1;
    const CurveFrame curveframe = ConstructCurveFrame(position_5, _e4, _e28, _e27);
    return curveframe;
}

float curve_speed(CubicNurbsSegmentCache segment_4, float u_3)
{
    const CurvePoint _e2 = curve_point(segment_4, u_3);
    return length(_e2.velocity);
}

float curve_length_until(CubicNurbsSegmentCache segment_5, float u_4)
{
    float integral = 0.0;

    if ((u_4 <= 0.0)) {
        return 0.0;
    }
    float half_ = (0.5 * u_4);
    float _e9 = integral;
    const float _e12 = curve_speed(segment_5, (half_ * 1.0));
    integral = (_e9 + (0.5688889 * _e12));
    float _e16 = integral;
    const float _e19 = curve_speed(segment_5, (half_ * 0.4615307));
    integral = (_e16 + (0.47862867 * _e19));
    float _e23 = integral;
    const float _e26 = curve_speed(segment_5, (half_ * 1.5384693));
    integral = (_e23 + (0.47862867 * _e26));
    float _e30 = integral;
    const float _e33 = curve_speed(segment_5, (half_ * 0.09382015));
    integral = (_e30 + (0.23692688 * _e33));
    float _e37 = integral;
    const float _e40 = curve_speed(segment_5, (half_ * 1.9061799));
    integral = (_e37 + (0.23692688 * _e40));
    float _e44 = integral;
    return ((_e44 * 0.5) * u_4);
}

float curve_u_at_distance(CubicNurbsSegmentCache segment_6, float distance_)
{
    float u_5 = (float)0;
    uint step_ = 0u;

    if ((segment_6.length_ <= 0.0)) {
        return 0.0;
    }
    u_5 = clamp((distance_ / segment_6.length_), 0.0, 1.0);
    uint2 loop_bound = uint2(4294967295u, 4294967295u);
    bool loop_init = true;
    while(true) {
        if (all(loop_bound == uint2(0u, 0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e34 = step_;
            step_ = (_e34 + 1u);
        }
        loop_init = false;
        uint _e14 = step_;
        if ((_e14 < 8u)) {
        } else {
            break;
        }
        {
            float _e17 = u_5;
            const float _e18 = curve_speed(segment_6, _e17);
            if ((_e18 < 1e-5)) {
                break;
            }
            float _e21 = u_5;
            const float _e22 = curve_length_until(segment_6, _e21);
            float delta = ((_e22 - distance_) / _e18);
            float _e25 = u_5;
            u_5 = clamp((_e25 - delta), 0.0, 1.0);
            if ((abs(delta) < 1e-5)) {
                break;
            }
        }
    }
    float _e36 = u_5;
    return _e36;
}

float sweep_cut(float3 offset, float3 tangent_1, float4 miter)
{
    float facing_4 = dot(tangent_1, miter.xyz);
    if ((abs(facing_4) < 0.001)) {
        return 0.0;
    }
    return (-(dot(offset, miter.xyz)) / facing_4);
}

SweepCap ConstructSweepCap(CurveFrame arg0, float arg1, float3 arg2) {
    SweepCap ret = (SweepCap)0;
    ret.frame = arg0;
    ret.scale = arg1;
    ret.facing = arg2;
    return ret;
}

SweepCap sweep_cap(CubicNurbsSegmentCache segment_7, uint kind, float u_6)
{
    float scale = 0.0;

    bool at_end = (kind == 2u);
    const CurveFrame _e8 = curve_frame(segment_7, (at_end ? 1.0 : 0.0));
    if ((kind == 1u)) {
        scale = u_6;
    } else {
        if ((kind == 2u)) {
            scale = (1.0 - u_6);
        }
    }
    float _e17 = scale;
    const SweepCap sweepcap = ConstructSweepCap(_e8, _e17, (at_end ? _e8.tangent : -(_e8.tangent)));
    return sweepcap;
}

float2 sweep_scale(float4 scale_1, float u_7)
{
    return float2((scale_1.x + (u_7 * (scale_1.y + (u_7 * (scale_1.z + (u_7 * scale_1.w)))))), (scale_1.y + (u_7 * ((2.0 * scale_1.z) + ((u_7 * 3.0) * scale_1.w)))));
}

float3 sweep_leaning(float3 outwards, float3 offset_1, float3 tangent_2, float speed, float growth)
{
    float3 normal_2 = ((outwards * speed) - ((tangent_2 * dot(outwards, offset_1)) * growth));
    float len_3 = length(normal_2);
    if ((len_3 > 1e-30)) {
        return (normal_2 / (len_3).xxx);
    }
    return outwards;
}

SweepRow ConstructSweepRow(CurveFrame arg0, float arg1, float arg2, float arg3, float3 arg4) {
    SweepRow ret = (SweepRow)0;
    ret.frame = arg0;
    ret.speed = arg1;
    ret.scale = arg2;
    ret.growth = arg3;
    ret.facing = arg4;
    return ret;
}

SweepRow sweep_row(CubicNurbsSegmentCache spine, uint kind_1, float2 span, float4 scale_2, float u_8)
{
    if ((kind_1 != 0u)) {
        const SweepCap _e7 = sweep_cap(spine, kind_1, u_8);
        const SweepRow sweeprow = ConstructSweepRow(_e7.frame, 0.0, _e7.scale, 0.0, _e7.facing);
        return sweeprow;
    }
    float t = lerp(span.x, span.y, u_8);
    const float2 _e17 = sweep_scale(scale_2, u_8);
    const CurveFrame _e18 = curve_frame(spine, t);
    const float _e19 = curve_speed(spine, t);
    const SweepRow sweeprow_1 = ConstructSweepRow(_e18, (_e19 * (span.y - span.x)), _e17.x, _e17.y, (0.0).xxx);
    return sweeprow_1;
}

SweepRow surface_row(SweptPatch piece, float u_9)
{
    const SweepRow _e6 = sweep_row(piece.spine, piece.kind, piece.span, piece.scale, u_9);
    const SweepRow sweeprow_2 = _e6;
    return sweeprow_2;
}

SurfacePoint ConstructSurfacePoint(float3 arg0, float3 arg1) {
    SurfacePoint ret = (SurfacePoint)0;
    ret.position = arg0;
    ret.normal = arg1;
    return ret;
}

SurfacePoint surface_at(SweptPatch piece_1, SweepRow row, float2 uv)
{
    float2 flat_out = (0.0).xx;

    const CurvePoint _e5 = curve_point(piece_1.profile, uv.y);
    float3 outline = _e5.position;
    CurveFrame frame = row.frame;
    float3 across = ((frame.normal * outline.x) + (frame.binormal * outline.y));
    if ((piece_1.kind != 0u)) {
        const SurfacePoint surfacepoint = ConstructSurfacePoint((frame.position + ((across * row.scale) * piece_1.scale.x)), row.facing);
        return surfacepoint;
    }
    const float3 _e29 = curve_tangent(piece_1.profile, uv.y);
    float2 tangent_3 = _e29.xy;
    float len_4 = length(tangent_3);
    if ((len_4 > 1e-30)) {
        flat_out = (float2(tangent_3.y, -(tangent_3.x)) / (len_4).xx);
    }
    float _e45 = flat_out.x;
    float _e49 = flat_out.y;
    float3 outwards_1 = ((frame.normal * _e45) + (frame.binormal * _e49));
    float3 offset_2 = (across * row.scale);
    const float _e56 = sweep_cut(offset_2, frame.tangent, piece_1.miter_start);
    const float _e59 = sweep_cut(offset_2, frame.tangent, piece_1.miter_end);
    float along = lerp(_e56, _e59, uv.x);
    const float3 _e70 = sweep_leaning(outwards_1, across, frame.tangent, row.speed, row.growth);
    const SurfacePoint surfacepoint_1 = ConstructSurfacePoint(((frame.position + offset_2) + (frame.tangent * along)), _e70);
    return surfacepoint_1;
}

SurfacePoint surface_point(SweptPatch piece_2, float2 uv_1)
{
    const SweepRow _e3 = surface_row(piece_2, uv_1.x);
    const SurfacePoint _e4 = surface_at(piece_2, _e3, uv_1);
    const SurfacePoint surfacepoint_2 = _e4;
    return surfacepoint_2;
}

Sub ConstructSub(SweptPatch arg0, float2 arg1, float2 arg2) {
    Sub ret = (Sub)0;
    ret.piece = arg0;
    ret.low = arg1;
    ret.high = arg2;
    return ret;
}

Sub sub_of(SweptPatch piece_3, uint sub)
{
    uint2 place_1 = uint2((sub & 255u), ((sub >> 8u) & 255u));
    float2 cuts_1 = float2(((1u).xx << uint2(((sub >> 16u) & 15u), ((sub >> 20u) & 15u))));
    const Sub sub_8 = ConstructSub(piece_3, (float2(place_1) / cuts_1), (float2((place_1 + (1u).xx)) / cuts_1));
    return sub_8;
}

float2 sub_uv(Sub sub_1, float2 uv_2)
{
    return ((sub_1.low * ((1.0).xx - uv_2)) + (sub_1.high * uv_2));
}

SweepRow sub_row(Sub sub_2, float u_10)
{
    const float2 _e5 = sub_uv(sub_2, float2(u_10, 0.0));
    const SweepRow _e7 = surface_row(sub_2.piece, _e5.x);
    const SweepRow sweeprow_3 = _e7;
    return sweeprow_3;
}

SurfacePoint sub_at(Sub sub_3, SweepRow row_1, float2 uv_3)
{
    const float2 _e4 = sub_uv(sub_3, uv_3);
    const SurfacePoint _e5 = surface_at(sub_3.piece, row_1, _e4);
    const SurfacePoint surfacepoint_3 = _e5;
    return surfacepoint_3;
}

SurfacePoint sub_point(Sub sub_4, float2 uv_4)
{
    const float2 _e3 = sub_uv(sub_4, uv_4);
    const SurfacePoint _e4 = surface_point(sub_4.piece, _e3);
    const SurfacePoint surfacepoint_4 = _e4;
    return surfacepoint_4;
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

void lod_face(inout LodFacing facing, SurfacePoint point_2, bool first_2)
{
    bool local_7 = (bool)0;
    bool local_8 = (bool)0;

    const float3 _e4 = lod_looking(point_2.position);
    if (!((dot(point_2.normal, point_2.normal) < 1e-12))) {
        local_7 = (dot(_e4, _e4) < 1e-12);
    } else {
        local_7 = true;
    }
    bool _e17 = local_7;
    if (_e17) {
        facing.unsure = true;
        facing.after = false;
        return;
    }
    float3 normal_3 = normalize(point_2.normal);
    float3 way = normalize(_e4);
    float _e27 = facing.away;
    facing.away = min(_e27, dot(normal_3, way));
    if (!(first_2)) {
        bool _e34 = facing.after;
        local_8 = _e34;
    } else {
        local_8 = false;
    }
    bool _e36 = local_8;
    if (_e36) {
        float _e39 = facing.bend;
        float3 _e41 = facing.normal;
        facing.bend = min(_e39, dot(normal_3, _e41));
        float _e46 = facing.sweep;
        float3 _e48 = facing.way;
        facing.sweep = min(_e46, dot(way, _e48));
    }
    facing.normal = normal_3;
    facing.way = way;
    facing.after = true;
    return;
}

bool lod_turned_away(LodFacing facing_1)
{
    bool local_9 = (bool)0;

    float turn = (2.0 * (acos(clamp(facing_1.bend, -1.0, 1.0)) + acos(clamp(facing_1.sweep, -1.0, 1.0))));
    if (!(facing_1.unsure)) {
        local_9 = (turn >= 1.5707964);
    } else {
        local_9 = true;
    }
    bool _e21 = local_9;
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
    uint step_1 = 1u;
    float least = 1.0;

    const SurfacePoint _e5 = sub_point(sub_5, a);
    float3 first_3 = _e5.position;
    uint _e7 = beyond;
    const uint _e8 = lod_beyond(first_3);
    beyond = (_e7 & _e8);
    lod_face(facing_2, _e5, true);
    last = first_3;
    uint2 loop_bound_1 = uint2(4294967295u, 4294967295u);
    bool loop_init_1 = true;
    while(true) {
        if (all(loop_bound_1 == uint2(0u, 0u))) { break; }
        loop_bound_1 -= uint2(loop_bound_1.y == 0u, 1u);
        if (!loop_init_1) {
            uint _e43 = step_1;
            step_1 = (_e43 + 1u);
        }
        loop_init_1 = false;
        uint _e18 = step_1;
        if ((_e18 <= 4u)) {
        } else {
            break;
        }
        {
            uint _e21 = step_1;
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
    if ((distance(first_3, _e47) < (0.001 * _e49))) {
        least = 4.0;
    }
    uint _e57 = args.max_level;
    float most = float((1u << _e57));
    float _e60 = on_screen;
    float _e63 = args.pixels;
    float _e67 = least;
    float wanted_1 = max((_e60 / max(_e63, 1.0)), _e67);
    return float2(min(wanted_1, most), wanted_1);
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
    float2 along_1 = float2(_e11.x, _e18.x);
    float2 across_1 = float2(_e25.x, _e32.x);
    float2 inside = max(float2(max(along_1.x, along_1.y), max(across_1.x, across_1.y)), float2(_e39.x, _e46.x));
    float2 wanted_2 = max(float2(max(_e11.y, _e18.y), max(_e25.y, _e32.y)), float2(_e39.y, _e46.y));
    uint _e76 = beyond_1;
    LodFacing _e79 = facing_3;
    const bool _e80 = lod_turned_away(_e79);
    const LodLook lodlook = ConstructLodLook(ConstructLod(along_1, across_1, inside), (_e76 != 0u), wanted_2, _e80);
    return lodlook;
}

Sub lod_record_sub(uint record_1)
{
    uint base_1 = (record_1 * LOD_RECORD_WORDS);
    uint _e5 = asuint(lod_records.Load(base_1*4));
    const SweptPatch _e6 = element(_e5);
    uint _e11 = asuint(lod_records.Load((base_1 + 1u)*4));
    const Sub _e12 = sub_of(_e6, _e11);
    const Sub sub_9 = _e12;
    return sub_9;
}

typedef uint ret_Constructarray6_uint_[6];
ret_Constructarray6_uint_ Constructarray6_uint_(uint arg0, uint arg1, uint arg2, uint arg3, uint arg4, uint arg5) {
    uint ret[6] = { arg0, arg1, arg2, arg3, arg4, arg5 };
    return ret;
}

Lod lod_record_lod(uint record_2)
{
    uint base_2 = ((record_2 * LOD_RECORD_WORDS) + 2u);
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

uint2 lod_bucket_levels(uint bucket_2)
{
    return uint2(naga_div(bucket_2, 8u), naga_mod(bucket_2, 8u));
}

uint lod_record_of(uint index_4)
{
    const uint _e1 = piece_count();
    if ((index_4 < _e1)) {
        return index_4;
    }
    uint _e5 = args.capacity;
    return ((_e5 + index_4) - _e1);
}

uint lod_records_used()
{
    const uint _e0 = piece_count();
    uint _e3; lod_state.InterlockedOr(1056, 0, _e3);
    uint _e6 = args.extra;
    return (_e0 + min(_e3, _e6));
}

void lod_write_sub(uint record_3, uint piece_4, uint sub_7)
{
    uint base_3 = (record_3 * LOD_RECORD_WORDS);
    lod_records.Store(base_3*4, asuint(piece_4));
    lod_records.Store((base_3 + 1u)*4, asuint(sub_7));
    return;
}

uint lod_cuts(float wanted)
{
    uint _e4 = args.max_level;
    float most_1 = float((1u << _e4));
    uint level_1 = naga_f2u32(ceil(log2(max((wanted / most_1), 1.0))));
    uint _e19 = args.max_split;
    return min((1u << min(level_1, 15u)), _e19);
}

uint lod_log2_(uint value)
{
    return firstbitlow(value);
}

void lod_dispatch(uint at, uint count_1, uint per)
{
    uint groups = naga_div(((count_1 + per) - 1u), per);
    { uint dummy = 0; lod_state.InterlockedExchange(at*4, min(groups, FOLD), dummy); }
    { uint dummy_1 = 0; lod_state.InterlockedExchange((at + 1u)*4, naga_div(((groups + FOLD) - 1u), FOLD), dummy_1); }
    { uint dummy_2 = 0; lod_state.InterlockedExchange((at + 2u)*4, 1u, dummy_2); }
    return;
}

[numthreads(64, 1, 1)]
void cs_split(uint3 group : SV_GroupID, uint3 local : SV_GroupThreadID)
{
    uint2 cuts = (1u).xx;
    uint count = (uint)0;
    uint first = 0u;
    uint extra = (uint)0;
    uint k = 0u;
    uint record = (uint)0;

    uint index_5 = (((group.x + (group.y * FOLD)) * 64u) + local.x);
    const uint _e11 = piece_count();
    if ((index_5 >= _e11)) {
        return;
    }
    const bool _e13 = piece_present(index_5);
    if (!(_e13)) {
        lod_write_sub(index_5, LOD_EMPTY, 0u);
        return;
    }
    uint _e21 = cuts.x;
    uint _e23 = cuts.y;
    count = (_e21 * _e23);
    uint _e28 = count;
    if ((_e28 > 1u)) {
        uint _e33 = count;
        uint _e36; lod_state.InterlockedAdd(1056, (_e33 - 1u), _e36);
        first = _e36;
        uint _e37 = first;
        uint _e38 = count;
        uint _e44 = args.extra;
        if ((((_e37 + _e38) - 1u) > _e44)) {
            uint _e46 = first;
            extra = _e46;
            uint2 loop_bound_2 = uint2(4294967295u, 4294967295u);
            bool loop_init_2 = true;
            while(true) {
                if (all(loop_bound_2 == uint2(0u, 0u))) { break; }
                loop_bound_2 -= uint2(loop_bound_2.y == 0u, 1u);
                if (!loop_init_2) {
                    uint _e67 = extra;
                    extra = (_e67 + 1u);
                }
                loop_init_2 = false;
                uint _e48 = extra;
                uint _e49 = first;
                uint _e50 = count;
                uint _e56 = args.extra;
                if ((_e48 < min(((_e49 + _e50) - 1u), _e56))) {
                } else {
                    break;
                }
                {
                    uint _e61 = args.capacity;
                    uint _e62 = extra;
                    lod_write_sub((_e61 + _e62), LOD_EMPTY, 0u);
                }
            }
            cuts = (1u).xx;
            count = 1u;
        }
    }
    uint _e73 = cuts.x;
    const uint _e74 = lod_log2_(_e73);
    uint _e78 = cuts.y;
    const uint _e79 = lod_log2_(_e78);
    uint levels_1 = ((_e74 << 16u) | (_e79 << 20u));
    uint2 loop_bound_3 = uint2(4294967295u, 4294967295u);
    bool loop_init_3 = true;
    while(true) {
        if (all(loop_bound_3 == uint2(0u, 0u))) { break; }
        loop_bound_3 -= uint2(loop_bound_3.y == 0u, 1u);
        if (!loop_init_3) {
            uint _e115 = k;
            k = (_e115 + 1u);
        }
        loop_init_3 = false;
        uint _e85 = k;
        uint _e86 = count;
        if ((_e85 < _e86)) {
        } else {
            break;
        }
        {
            record = index_5;
            uint _e89 = k;
            if ((_e89 > 0u)) {
                uint _e94 = args.capacity;
                uint _e95 = first;
                uint _e97 = k;
                record = (((_e94 + _e95) + _e97) - 1u);
            }
            uint _e101 = record;
            uint _e102 = k;
            uint _e104 = cuts.y;
            uint _e106 = k;
            uint _e108 = cuts.y;
            lod_write_sub(_e101, index_5, ((naga_div(_e102, _e104) | (naga_mod(_e106, _e108) << 8u)) | levels_1));
        }
    }
    return;
}

[numthreads(1, 1, 1)]
void cs_split_done()
{
    const uint _e1 = lod_records_used();
    lod_dispatch(LOD_LOOK_ARGS, _e1, 64u);
    return;
}

[numthreads(64, 1, 1)]
void cs_look(uint3 group_1 : SV_GroupID, uint3 local_1 : SV_GroupThreadID)
{
    uint bucket = LOD_NO_BUCKET;
    bool local_2 = (bool)0;

    uint index_6 = (((group_1.x + (group_1.y * FOLD)) * 64u) + local_1.x);
    const uint _e11 = lod_records_used();
    if ((index_6 >= _e11)) {
        return;
    }
    const uint _e13 = lod_record_of(index_6);
    uint base_4 = (_e13 * LOD_RECORD_WORDS);
    uint _e18 = asuint(lod_records.Load(base_4*4));
    if ((_e18 == LOD_EMPTY)) {
        return;
    }
    const Sub _e21 = lod_record_sub(_e13);
    const LodLook _e22 = lod_look(_e21);
    if (!(_e22.hidden)) {
        const float2 _e28 = lod_inside(_e22.lod);
        const uint _e30 = lod_level(_e28.x);
        const uint _e32 = lod_level(_e28.y);
        uint _e36 = args.max_level;
        uint2 levels_2 = min(uint2(_e30, _e32), (_e36).xx);
        uint triangles = (((1u << levels_2.x) * (1u << levels_2.y)) * 2u);
        if (_e22.turned_away) {
            uint _e51; lod_state.InterlockedAdd(1068, triangles, _e51);
        }
        if (!(!(_e22.turned_away))) {
            uint _e59 = args.debug;
            local_2 = (_e59 == LOD_FACING);
        } else {
            local_2 = true;
        }
        bool _e63 = local_2;
        if (_e63) {
            bucket = ((levels_2.x * 8u) + levels_2.y);
            uint _e71 = bucket;
            uint _e75; lod_state.InterlockedAdd((LOD_COUNTS + _e71)*4, 1u, _e75);
            uint _e78; lod_state.InterlockedAdd(1060, triangles, _e78);
        }
    }
    Lod lod_5 = _e22.lod;
    lod_records.Store((base_4 + 2u)*4, asuint(asuint(lod_5.along.x)));
    lod_records.Store((base_4 + 3u)*4, asuint(asuint(lod_5.along.y)));
    lod_records.Store((base_4 + 4u)*4, asuint(asuint(lod_5.across.x)));
    lod_records.Store((base_4 + 5u)*4, asuint(asuint(lod_5.across.y)));
    lod_records.Store((base_4 + 6u)*4, asuint(asuint(lod_5.inside.x)));
    lod_records.Store((base_4 + 7u)*4, asuint(asuint(lod_5.inside.y)));
    uint _e126 = bucket;
    lod_records.Store((base_4 + 8u)*4, asuint(_e126));
    return;
}

[numthreads(1, 1, 1)]
void cs_buckets()
{
    uint start = 0u;
    uint first_1 = 0u;
    uint bucket_1 = 0u;

    uint2 loop_bound_4 = uint2(4294967295u, 4294967295u);
    bool loop_init_4 = true;
    while(true) {
        if (all(loop_bound_4 == uint2(0u, 0u))) { break; }
        loop_bound_4 -= uint2(loop_bound_4.y == 0u, 1u);
        if (!loop_init_4) {
            uint _e62 = bucket_1;
            bucket_1 = (_e62 + 1u);
        }
        loop_init_4 = false;
        uint _e6 = bucket_1;
        if ((_e6 < LOD_BUCKETS)) {
        } else {
            break;
        }
        {
            uint _e11 = bucket_1;
            uint count_2; lod_state.InterlockedOr((LOD_COUNTS + _e11)*4, 0, count_2);
            uint _e17 = bucket_1;
            uint _e20 = start;
            { uint dummy_3 = 0; lod_state.InterlockedExchange((LOD_BASES + _e17)*4, _e20, dummy_3); }
            uint _e23 = bucket_1;
            const uint2 _e24 = lod_bucket_levels(_e23);
            uint2 cells = ((1u).xx << _e24);
            uint _e27 = bucket_1;
            uint draw = (LOD_DRAW_ARGS + (_e27 * 4u));
            { uint dummy_4 = 0; lod_state.InterlockedExchange(draw*4, ((cells.x * cells.y) * 6u), dummy_4); }
            { uint dummy_5 = 0; lod_state.InterlockedExchange((draw + 1u)*4, count_2, dummy_5); }
            uint _e46 = first_1;
            { uint dummy_6 = 0; lod_state.InterlockedExchange((draw + 2u)*4, _e46, dummy_6); }
            { uint dummy_7 = 0; lod_state.InterlockedExchange((draw + 3u)*4, 0u, dummy_7); }
            uint _e52 = start;
            start = (_e52 + count_2);
            uint _e54 = first_1;
            first_1 = (_e54 + ((cells.x * cells.y) * 6u));
        }
    }
    uint _e66 = start;
    { uint dummy_8 = 0; lod_state.InterlockedExchange(1064, _e66, dummy_8); }
    uint _e68 = start;
    lod_dispatch(LOD_TASK_ARGS, _e68, LOD_TASK_GROUP);
    return;
}

[numthreads(64, 1, 1)]
void cs_scatter(uint3 group_2 : SV_GroupID, uint3 local_3 : SV_GroupThreadID)
{
    uint index_7 = (((group_2.x + (group_2.y * FOLD)) * 64u) + local_3.x);
    const uint _e11 = lod_records_used();
    if ((index_7 >= _e11)) {
        return;
    }
    const uint _e13 = lod_record_of(index_7);
    uint base_5 = (_e13 * LOD_RECORD_WORDS);
    uint _e18 = asuint(lod_records.Load(base_5*4));
    if ((_e18 == LOD_EMPTY)) {
        return;
    }
    uint bucket_3 = asuint(lod_records.Load((base_5 + 8u)*4));
    if ((bucket_3 == LOD_NO_BUCKET)) {
        return;
    }
    uint _e32; lod_state.InterlockedOr((LOD_BASES + bucket_3)*4, 0, _e32);
    uint _e38; lod_state.InterlockedAdd((LOD_CURSORS + bucket_3)*4, 1u, _e38);
    uint slot = (_e32 + _e38);
    lod_order.Store(slot*4, asuint(_e13));
    return;
}
