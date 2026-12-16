// generate.py extracts the unchanged fixed-layout bindings, helpers and
// grading tail from the reviewed reference. These includes are private
// scratch files, not additional inputs from the game.
#include "surface.hlsli"
#include "bindings.hlsli"

float4 main(Surface inp) : SV_Target0
{
    const float2 uv = inp.tc0.xy;
    const float4 r510 = asfloat(mainRows[81]);
    const bool useTonemap3D = (asuint(r510.y) != 0u);
    const float4 r2c0 = asfloat(mainRows[44]);
    const float4 r2e0 = asfloat(mainRows[46]);
    const float4 r300 = asfloat(mainRows[48]);
    const float3 yA = asfloat(inp.lowY.xyz);
    const float3 yMid = asfloat(inp.midY.xyz);
    const float3 yC = asfloat(inp.highY.xyz);
    const float3 xA = asfloat(inp.lowX.xyz);
    const float3 xMid = asfloat(inp.midX.xyz);
    const float3 xC = asfloat(inp.highX.xyz);
    const float expScale = asfloat(inp.midX.w);
    const uint noiseLayer = inp.highX.w;

    Texture2D<float4> sceneTex = fixed3;
    float3 sceneRGB = sceneTex.Sample(s1, uv).rgb;
    Texture2D<float4> lutParamTex = fixed4; // t40 still belongs to local exposure

    float tY0 = saturate(asfloat(inp.lowY.w) + saturate(r2c0.y * uv.y));
    float tY1 = saturate(saturate(r2c0.x * saturate(uv.y - asfloat(inp.midY.w))) - asfloat(inp.highY.w));
    float3 yLow  = mad(yMid - yA, tY0, yA);
    float3 yHigh = mad(yC - yMid, tY1, yMid);
    float3 gradY = mad(yHigh - yLow, uv.y, yLow);

    float tX0 = saturate(r2e0.x + saturate(r300.z * uv.x));
    float tX1 = saturate(saturate(r300.y * saturate(uv.x - asfloat(inp.lowX.w))) - r300.x);
    float3 xLow  = mad(xMid - xA, tX0, xA);
    float3 xHigh = mad(xC - xMid, tX1, xMid);
    float3 gradX = mad(xHigh - xLow, uv.x, xLow);

    float3 color = (gradY * sceneRGB) * gradX;
#include "grading.hlsli"
}
