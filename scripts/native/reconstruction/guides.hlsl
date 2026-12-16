// Standalone D3D12 reference for the fixed 1712 x 960 guide profile.
// The host validates the resource identities, shapes, flags and camera before
// selecting a PSO. All tiled paths cover the full grid without a fringe.
#if !defined(GUIDE_FLAGS) || !defined(GUIDE_CAMERA) || !defined(GUIDE_LAYOUT) || !defined(GUIDE_POLY)
#error Specify GUIDE_FLAGS, GUIDE_CAMERA, GUIDE_LAYOUT and GUIDE_POLY
#endif
#if GUIDE_FLAGS != 0 && GUIDE_FLAGS != 1 && GUIDE_FLAGS != 2 && GUIDE_FLAGS != 3 && GUIDE_FLAGS != 5 && GUIDE_FLAGS != 7 && GUIDE_FLAGS != 13 && GUIDE_FLAGS != 15
#error Unsupported hit or luminance mode
#endif
#if GUIDE_CAMERA < 0 || GUIDE_CAMERA > 1 || GUIDE_LAYOUT < 0 || GUIDE_LAYOUT > 2 || GUIDE_POLY < 0 || GUIDE_POLY > 1
#error Unsupported guide variant
#endif
#define GUIDE_RS "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=5))"

cbuffer Frame : register(b0) {
    uint2 extent;
    float fallbackCosine;
    uint hasCamera;
    float3 axisX;
    float focalX;
    float3 axisY;
    float focalY;
    float3 towardEye;
    uint features;
};

Texture2D<float4> baseColor : register(t0);
Texture2D<float4> material : register(t1);
// t2 must alias t1. Gloss is packed into material.r.
Texture2D<float4> reflectance : register(t3);
RWTexture2D<float4> diffuse : register(u0);
RWTexture2D<float4> integrated : register(u1);
RWTexture2D<float4> surface : register(u2);
#if (GUIDE_FLAGS & 1)
Texture2D<float> distanceIn : register(t4);
RWTexture2D<float> distanceOut : register(u3);
#endif
#if (GUIDE_FLAGS & 2)
Texture2D<float4> radiance : register(t5);
RWTexture2D<unorm float> historyBias : register(u4);
#endif

// The two 12-bit coordinates straddle the middle byte. The folded vector
// has unit L1 norm before rounding, hence its squared length is at least
// 1/3. All inputs here come from the non-sRGB RGBA8 UNORM view.
float3 direction(float3 encoded) {
    uint3 bytes = (uint3)round(encoded * 255.0);
    uint2 lanes = uint2(bytes.x + ((bytes.y & 15) << 8), (bytes.y >> 4) + (bytes.z << 4));
    float2 xy = float2(lanes) / 2047.5 - 1.0;
    float height = (1.0 - abs(xy.x)) - abs(xy.y);
    float fold = saturate(-height);
    xy -= float2(xy.x < 0.0 ? -fold : fold, xy.y < 0.0 ? -fold : fold);
    return normalize(float3(xy, height));
}

// Rational EnvBRDFApprox2 fit. The pair always holds (bias, gain). Both
// alternatives use the same coefficients, monomials and binary32 arithmetic.
float2 factors(float v, float a) {
    float v2 = v * v, v3 = v2 * v, a3 = (a * a) * a;
#if GUIDE_POLY == 0
    // Row evaluation in the original power order for the strict comparison.
    float3 u = float3(1.0, v, v3);
    float3 w = float3(1.0, v2, v3);
    float3 r = float3(1.0, a, a3);
    float3 b = float3(dot(u, float3(1.0, 2.92338, 59.4188)),
                      dot(u, float3(20.3225, -27.0302, 222.592)),
                      dot(u, float3(121.563, 626.13, 316.627)));
    float3 g = float3(dot(w, float3(1.0, 3.59685, -1.36772)),
                      dot(w, float3(9.04401, -16.3174, 9.22949)),
                      dot(w, float3(5.56589, 19.7886, -20.2123)));
    float2 numer = float2(0.99044, 0.0365463) + v * float2(-1.28514, 3.32707);
    numer += a * (float2(1.29678, 9.0632) + v * float2(-0.755907, -9.04756));
    float2 denom = float2(dot(b, r), dot(g, r));
#else
    // Evaluate the roughness polynomials first. Independent paired FMAs
    // permit overlap with the per-pixel normal and camera calculations.
    float2 p = mad(a3, float2(121.563, 5.56589), mad(a, float2(20.3225, 9.04401), 1.0));
    float2 q = mad(a3, float2(626.13, 19.7886),
                   mad(a, float2(-27.0302, -16.3174), float2(2.92338, 3.59685)));
    float2 t = mad(a3, float2(316.627, -20.2123),
                   mad(a, float2(222.592, 9.22949), float2(59.4188, -1.36772)));
    float2 denom = mad(v3, t, mad(float2(v, v2), q, p));
    float2 numer = mad(v, mad(a, float2(-0.755907, -9.04756), float2(-1.28514, 3.32707)),
                       mad(a, float2(1.29678, 9.0632), float2(0.99044, 0.0365463)));
#endif
    return numer * rcp(denom);
}

void shade(uint2 p, float2 slopes) {
    float4 m = material.Load(int3(p, 0));
    float3 base = baseColor.Load(int3(p, 0)).rgb;
    float3 s = reflectance.Load(int3(p, 0)).rgb;
#if (GUIDE_FLAGS & 2)
    // Test all three channels before clamping. A single infinity or NaN
    // clears the mask even when the other channels are bright.
    float3 c = radiance.Load(int3(p, 0)).rgb;
    bool invalid = any((asuint(c) & 0x7f800000u) == 0x7f800000u);
    float3 rgb = invalid ? float3(0.0, 0.0, 0.0) : max(c, 0.0);
    float intensity = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    historyBias[p] = 0.85 * saturate((intensity - 4.0) / 12.0);
#endif
    // The unwritten test includes gloss and deliberately ignores alpha.
    [branch] if (!any(max(m.rgb, max(base, s)))) {
        diffuse[p] = float4(0.5, 0.5, 0.5, 1.0);
        surface[p] = 0.0;
        integrated[p] = float4(0.0, 0.0, 0.0, 1.0);
        return;
    }
    diffuse[p] = float4(base, 1.0);
    float rough = 1.0 - m.r;
    float3 n = direction(m.gba);
    surface[p] = float4(n, rough);
    float3 f = s * s;
    f *= 2.0 - f;
#if GUIDE_CAMERA
    float3 eye = -normalize(slopes.x * axisX + slopes.y * axisY - towardEye);
    float cosine = saturate(abs(dot(n, eye)));
#else
    float cosine = fallbackCosine;
#endif
    float2 bg = factors(cosine, rough * rough);
    float bias = max(0.0, bg.x * saturate(50.0 * f.g));
    integrated[p] = float4(mad(f, max(0.0, bg.y), bias), 1.0);
}

#if GUIDE_LAYOUT == 2
#define TILE 2
#else
#define TILE 1
#endif

[RootSignature(GUIDE_RS)]
#if GUIDE_LAYOUT == 1
[numthreads(16, 8, 1)]
#else
[numthreads(8, 8, 1)]
#endif
void main(uint3 id : SV_DispatchThreadID) {
    if (features != GUIDE_FLAGS || hasCamera != GUIDE_CAMERA || any(extent != uint2(1712, 960))) return;
    const uint2 first = id.xy * TILE;
#if (GUIDE_FLAGS & 1)
#if (GUIDE_FLAGS & 8) && TILE == 2
    // One fetch for all four destination pixels in an exact half-size tile.
    float sharedDistance = distanceIn.Load(int3(id.xy, 0));
    distanceOut[first] = sharedDistance;
    distanceOut[first + uint2(1, 0)] = sharedDistance;
    distanceOut[first + uint2(0, 1)] = sharedDistance;
    distanceOut[first + uint2(1, 1)] = sharedDistance;
#else
#if !(GUIDE_FLAGS & 4)
    uint2 srcSize;
    distanceIn.GetDimensions(srcSize.x, srcSize.y);
#endif
    [unroll] for (uint dy = 0; dy < TILE; ++dy) {
        [unroll] for (uint dx = 0; dx < TILE; ++dx) {
            uint2 dst = first + uint2(dx, dy);
#if (GUIDE_FLAGS & 4)
            uint2 src = dst >> ((GUIDE_FLAGS >> 3) & 1);
#else
            uint2 src = min((dst * srcSize) / extent, srcSize - 1);
#endif
            distanceOut[dst] = distanceIn.Load(int3(src, 0));
        }
    }
#endif
#endif
#if GUIDE_CAMERA
    float2 x = ((float(first.x) + float2(0.5, 1.5)) / float(extent.x) * 2.0 - 1.0) / focalX;
    float2 y = (1.0 - (float(first.y) + float2(0.5, 1.5)) / float(extent.y) * 2.0) / focalY;
#endif
    [unroll] for (uint row = 0; row < TILE; ++row) {
        [unroll] for (uint col = 0; col < TILE; ++col) {
#if GUIDE_CAMERA
            float2 projection = float2(x[col], y[row]);
#else
            float2 projection = 0.0;
#endif
            shade(first + uint2(col, row), projection);
        }
    }
}
