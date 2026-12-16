// Diagnostic only. Same b0, t0..t5 and grid as the seed-517 half.bin guide
// control. The host must use the distinct u0..u4 formats below, then copy
// each full plane in binding order, without row padding, into transfer.bin.
#define SIGNATURE "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=5))"

cbuffer Frame : register(b0) {
    uint4 geometry;
    uint4 axes0;
    uint4 axes1;
    uint4 axes2;
};

Texture2D<float4> base : register(t0);                // 27 via 29, sRGB
Texture2D<float4> radiance : register(t5);            // 10, RGBA16F
RWTexture2D<uint4> decoded : register(u0);             // 3, RGBA32_UINT
RWTexture2D<float4> narrowed : register(u1);          // 10, RGBA16F
RWTexture2D<uint4> measured : register(u2);            // 3, RGBA32_UINT
RWTexture2D<unorm float> thresholds : register(u3);    // 61, R8_UNORM
RWTexture2D<unorm float> mask : register(u4);          // 61, R8_UNORM

[RootSignature(SIGNATURE)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(geometry != uint4(1712, 960, 0x3f000000, 1)) || axes2.w != 15u) return;
    uint2 p = id.xy;
    float3 rgb = base.Load(int3(p, 0)).rgb;
    float3 c = radiance.Load(int3(p, 0)).rgb;
    bool invalid = any((asuint(c) & 0x7f800000u) == 0x7f800000u);
    float3 clean = invalid ? float3(0.0, 0.0, 0.0) : max(c, 0.0);
    float luma = dot(clean, float3(0.2126, 0.7152, 0.0722));
    float result = saturate((luma - 4.0) / 12.0) * 0.85;

    // No empty-geometry override here. The evaluator checks every Load
    // and every conversion, then separately reconstructs the guide hash.
    decoded[p] = asuint(float4(rgb, luma));
    narrowed[p] = float4(rgb, 1.0);
    measured[p] = asuint(float4(c, result));
    mask[p] = result;

    // Exact binary32 points from zero through one inclusive. The repeated
    // prefix tests for dependence on the location or previous store.
    uint index = (p.x + p.y * 1712u) % 1048577u;
    thresholds[p] = float(index) * (1.0 / 1048576.0);
}
