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

struct Sphere {
    float4 rotation;
    float3 origin;
    int _pad2_0;
    float3 radii;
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

Sphere ConstructSphere(float4 arg0, float3 arg1, float3 arg2) {
    Sphere ret = (Sphere)0;
    ret.rotation = arg0;
    ret.origin = arg1;
    ret.radii = arg2;
    return ret;
}

Sphere element(uint index)
{
    uint _e3 = args.offset;
    uint base = (_e3 + (index * 10u));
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

bool piece_present(uint index_1)
{
    return true;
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
    float3 normal = (0.0).xxx;

    const float2 _e4 = primitive_turn(uv.y);
    float3 direction = float3((row.x * _e4.x), row.y, (row.x * _e4.y));
    float3 r = abs(piece_1.radii);
    float3 gradient = (direction * float3((r.y * r.z), (r.x * r.z), (r.x * r.y)));
    if ((dot(gradient, gradient) > 0.0)) {
        normal = normalize(gradient);
    }
    const float3 _e36 = primitive_rotate(piece_1.rotation, (piece_1.radii * direction));
    float3 _e40 = normal;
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
    const Sphere _e60 = element(instance);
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
