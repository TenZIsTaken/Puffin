// Standalone synthetic fixed-layout shader. All three vertices read the
// same immutable inputs. No sample coordinates or screen-space ramps
// participate in the computation of the six stops.
#include "surface.hlsli"

cbuffer C0 : register(b0) { uint4 mainRows[85]; };
ByteAddressBuffer expBuf : register(t0);
ByteAddressBuffer frmBuf : register(t1);
Texture2D<float4> lutParamTex : register(t4);

Surface main(uint id : SV_VertexID) {
    float2 uv = float2((id << 1u) & 2u, id & 2u);
    Surface v;
    v.svPos = float4(uv.x * 2 - 1, 1 - uv.y * 2, 0, 1);
    v.tc0 = float4(uv, 1.125, 0);
    v.tc1 = -0.125;

    float3 t20 = lutParamTex.Load(int3(2, 0, 0)).rgb;
    float3 t30 = lutParamTex.Load(int3(3, 0, 0)).rgb;
    const float4 r290 = asfloat(mainRows[41]);
    const float4 r2a0 = asfloat(mainRows[42]);
    const float4 r2b0 = asfloat(mainRows[43]);
    const float4 r2c0 = asfloat(mainRows[44]);
    const float4 r2d0 = asfloat(mainRows[45]);
    const float4 r2e0 = asfloat(mainRows[46]);
    const float4 r2f0 = asfloat(mainRows[47]);
    const float4 r300 = asfloat(mainRows[48]);
    const float4 r310 = asfloat(mainRows[49]);
    const float cb320 = asfloat(mainRows[50].x);

    float3 yA = max(cb320, mad(r2c0.z, t20.x, r290.xyz));
    float3 yB = max(cb320, mad(r2c0.w, t20.y, r2a0.xyz));
    float3 yC = max(cb320, mad(r2d0.x, t20.z, r2b0.xyz));
    float3 yMid = mad(r310.z, mad(yC + yA, 0.5f, -yB), yB);
    float3 xA = max(cb320, mad(r300.w, t30.x, r2d0.yzw));
    float3 xB = max(cb320, mad(r310.x, t30.y, r2e0.yzw));
    float3 xC = max(cb320, mad(r310.y, t30.z, r2f0.yzw));
    float3 xMid = mad(r310.w, mad(xC + xA, 0.5f, -xB), xB);

    // Preserve float bits, including signed zero. The W lanes save four
    // distinct ramp rows and both uniform raw loads in the pixel stage.
    v.lowY = uint4(asuint(yA), mainRows[41].w);
    v.midY = uint4(asuint(yMid), mainRows[42].w);
    v.highY = uint4(asuint(yC), mainRows[43].w);
    v.lowX = uint4(asuint(xA), mainRows[47].x);
    v.midX = uint4(asuint(xMid), expBuf.Load(0u));
    v.highX = uint4(asuint(xC), frmBuf.Load(1520u) & 31u);
    return v;
}
