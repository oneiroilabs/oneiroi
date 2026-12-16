struct SurfacePoint {
    float3 position;
    int _pad1_0;
    float3 normal;
    int _end_pad_0;
};

struct DrawArgs {
    row_major float4x4 view_projection;
    float4 light;
    float4 color;
    uint offset;
    uint rings;
    uint sides;
    int _end_pad_0;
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

struct VertexOutput {
    float4 position : SV_Position;
    float3 normal : LOC0;
};

ByteAddressBuffer page : register(t0);
cbuffer args : register(b1) { DrawArgs args; }

struct VertexOutput_vs_main {
    float3 normal_1 : LOC0;
    float4 position : SV_Position;
};

struct FragmentInput_fs_main {
    float3 normal_2 : LOC0;
    float4 position_1 : SV_Position;
};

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

SweptPatch element(uint index)
{
    uint _e3 = args.offset;
    uint base = (_e3 + (index * 67u));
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

bool piece_present(uint index_1)
{
    return true;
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
    float3 position_2 = (hom.xyz / (hom.w).xxx);
    float4 derivative_1 = mad(mad(m[0], ((u * 3.0)).xxxx, (m[1] * 2.0)), us, m[2]);
    float3 velocity = ((derivative_1.xyz - (derivative_1.w * position_2)) / (hom.w).xxx);
    const CurvePoint curvepoint = ConstructCurvePoint(position_2, velocity);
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
    bool local = (bool)0;

    float3 a = abs(tangent);
    if ((a.x < a.y)) {
        local = (a.x < a.z);
    } else {
        local = false;
    }
    bool _e16 = local;
    if (_e16) {
        reference = float3(1.0, 0.0, 0.0);
    } else {
        if ((a.y < a.z)) {
            reference = float3(0.0, 1.0, 0.0);
        }
    }
    float3 _e28 = reference;
    const float3 _e30 = curve_normalize_or_zero(cross(_e28, tangent));
    return _e30;
}

float3 curve_end_tangent(float4 point_, float4 derivative)
{
    return ((derivative.xyz * point_.w) - (point_.xyz * derivative.w));
}

typedef float3 ret_Constructarray2_float3_[2];
ret_Constructarray2_float3_ Constructarray2_float3_(float3 arg0, float3 arg1) {
    float3 ret[2] = { arg0, arg1 };
    return ret;
}

typedef float3 ret_curve_end_tangents[2];
ret_curve_end_tangents curve_end_tangents(CubicNurbsSegmentCache segment_2)
{
    float3 start = (float3)0;
    float3 end = (float3)0;

    float4x4 m_1 = segment_2.monomial_basis;
    const float3 _e4 = curve_end_tangent(m_1[3], m_1[2]);
    start = _e4;
    const float3 _e22 = curve_end_tangent((((m_1[0] + m_1[1]) + m_1[2]) + m_1[3]), (((m_1[0] * 3.0) + (m_1[1] * 2.0)) + m_1[2]));
    end = _e22;
    float3 _e24 = start;
    if ((length(_e24) > 1e-30)) {
        float3 _e28 = start;
        start = normalize(_e28);
    } else {
        const float3 _e31 = curve_tangent(segment_2, 0.0);
        start = _e31;
    }
    float3 _e32 = end;
    if ((length(_e32) > 1e-30)) {
        float3 _e36 = end;
        end = normalize(_e36);
    } else {
        const float3 _e39 = curve_tangent(segment_2, 1.0);
        end = _e39;
    }
    float3 _e40 = start;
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
        float a_1 = (-1.0 / (s + from.z));
        float b = ((from.x * from.y) * a_1);
        q = float4(b, (s + ((from.y * from.y) * a_1)), -(from.y), 0.0);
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
    float3 normal = (float3)0;

    const CurvePoint _e2 = curve_point(segment_3, u_2);
    float3 position_3 = _e2.position;
    const float3 _e4 = curve_tangent(segment_3, u_2);
    const float3 _e5[2] = curve_end_tangents(segment_3);
    const float3 _e8 = curve_rotate_arc(_e5[0], _e4, segment_3.rmf_start_normal);
    const float3 _e11 = curve_rotate_arc(_e5[1], _e4, segment_3.rmf_end_normal);
    float3 blended = lerp(_e8, _e11, u_2);
    normal = (blended - (_e4 * dot(blended, _e4)));
    float3 _e17 = normal;
    float len_2 = length(_e17);
    if ((len_2 > 1e-30)) {
        float3 _e21 = normal;
        normal = (_e21 / (len_2).xxx);
    } else {
        const float3 _e24 = curve_reference_normal(_e4);
        normal = _e24;
    }
    float3 _e25 = normal;
    const float3 _e27 = curve_normalize_or_zero(cross(_e4, _e25));
    float3 _e28 = normal;
    const CurveFrame curveframe = ConstructCurveFrame(position_3, _e4, _e28, _e27);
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
    float facing = dot(tangent_1, miter.xyz);
    if ((abs(facing) < 0.001)) {
        return 0.0;
    }
    return (-(dot(offset, miter.xyz)) / facing);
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
    float3 normal_3 = ((outwards * speed) - ((tangent_2 * dot(outwards, offset_1)) * growth));
    float len_3 = length(normal_3);
    if ((len_3 > 1e-30)) {
        return (normal_3 / (len_3).xxx);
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

uint naga_div(uint lhs, uint rhs) {
    return lhs / (rhs == 0u ? 1u : rhs);
}

uint naga_mod(uint lhs, uint rhs) {
    return lhs % (rhs == 0u ? 1u : rhs);
}

VertexOutput ConstructVertexOutput(float4 arg0, float3 arg1) {
    VertexOutput ret = (VertexOutput)0;
    ret.position = arg0;
    ret.normal = arg1;
    return ret;
}

typedef uint2 ret_Constructarray6_uint2_[6];
ret_Constructarray6_uint2_ Constructarray6_uint2_(uint2 arg0, uint2 arg1, uint2 arg2, uint2 arg3, uint2 arg4, uint2 arg5) {
    uint2 ret[6] = { arg0, arg1, arg2, arg3, arg4, arg5 };
    return ret;
}

VertexOutput_vs_main vs_main(uint vertex : SV_VertexID, uint instance : SV_InstanceID)
{
    uint2 corners[6] = Constructarray6_uint2_(uint2(0u, 0u), uint2(0u, 1u), uint2(1u, 0u), uint2(0u, 1u), uint2(1u, 1u), uint2(1u, 0u));

    const bool _e2 = piece_present(instance);
    if (!(_e2)) {
        const VertexOutput vertexoutput = ConstructVertexOutput((0.0).xxxx, (0.0).xxx);
        const VertexOutput_vs_main vertexoutput_1 = { vertexoutput.normal, vertexoutput.position };
        return vertexoutput_1;
    }
    uint cell = naga_div(vertex, 6u);
    uint2 corner = corners[min(uint(naga_mod(vertex, 6u)), 5u)];
    uint _e37 = args.sides;
    uint ring = (naga_div(cell, _e37) + corner.x);
    uint _e43 = args.sides;
    uint side = (naga_mod(cell, _e43) + corner.y);
    uint _e50 = args.rings;
    uint _e56 = args.sides;
    float2 uv_2 = float2((float(ring) / float(_e50)), (float(side) / float(_e56)));
    const SweptPatch _e60 = element(instance);
    const SurfacePoint _e61 = surface_point(_e60, uv_2);
    float4x4 _e64 = args.view_projection;
    const VertexOutput vertexoutput_2 = ConstructVertexOutput(mul(float4(_e61.position, 1.0), _e64), _e61.normal);
    const VertexOutput_vs_main vertexoutput_2_ = { vertexoutput_2.normal, vertexoutput_2.position };
    return vertexoutput_2_;
}

float4 fs_main(FragmentInput_fs_main fragmentinput_fs_main) : SV_Target0
{
    VertexOutput input = { fragmentinput_fs_main.position_1, fragmentinput_fs_main.normal_2 };
    float4 _e5 = args.light;
    float diffuse = abs(dot(normalize(input.normal), normalize(_e5.xyz)));
    float4 _e12 = args.color;
    return float4((_e12.xyz * (0.2 + (0.8 * diffuse))), 1.0);
}
