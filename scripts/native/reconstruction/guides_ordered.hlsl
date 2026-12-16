// Native guide experiment for the packed oct24 / squared-F0 profile.
// Use the same 16 root words, descriptors, GUIDE_FLAGS, GUIDE_CAMERA,
// GUIDE_LAYOUT and dispatch grid as GUIDES.md. The arithmetic is fixed.
// Shader model 5.1 or 6.6. Compare all five planes before any timing.
#if !defined(GUIDE_FLAGS) || !defined(GUIDE_CAMERA) || !defined(GUIDE_LAYOUT)
#error Specify GUIDE_FLAGS, GUIDE_CAMERA and GUIDE_LAYOUT
#endif
#if GUIDE_FLAGS != 0 && GUIDE_FLAGS != 1 && GUIDE_FLAGS != 2 && GUIDE_FLAGS != 3 && GUIDE_FLAGS != 5 && GUIDE_FLAGS != 7 && GUIDE_FLAGS != 13 && GUIDE_FLAGS != 15
#error Invalid distance or mask configuration
#endif
#if GUIDE_CAMERA < 0 || GUIDE_CAMERA > 1 || GUIDE_LAYOUT < 0 || GUIDE_LAYOUT > 2
#error Invalid camera or thread layout
#endif
#define SIGNATURE "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=5))"

cbuffer GuideFrame : register(b0) {
    uint2 size;
    float defaultV;
    uint camera;
    float3 horizontal;
    float fx;
    float3 vertical;
    float fy;
    float3 back;
    uint flags;
};

Texture2D<float4> colorSRGB : register(t0);
Texture2D<float4> glossOct : register(t1);
// The host requires t2 to be the same RGBA8 view as t1.
Texture2D<float4> fresnel : register(t3);
RWTexture2D<float4> linearColor : register(u0);
RWTexture2D<float4> reflection : register(u1);
RWTexture2D<float4> surface : register(u2);
#if (GUIDE_FLAGS & 1)
Texture2D<float> hit : register(t4);
RWTexture2D<float> distanceGuide : register(u3);
#endif
#if (GUIDE_FLAGS & 2)
Texture2D<float4> hdr : register(t5);
RWTexture2D<unorm float> biasMask : register(u4);
#endif

// The control's compiled oct fold uses MAX rather than an upper clamp.
// A 12-bit endpoint times binary32 (2/4095) in a MAD can exceed +1 by
// one ULP. Preserve that residual through the fold and normalization.
float3 unitNormal(float3 gba) {
    uint3 q = uint3(round(gba * 255.0));
    float2 uv = float2(q.x + ((q.y & 15u) << 8), (q.y >> 4) + (q.z << 4));
    float2 xy = mad(uv, 2.0 / 4095.0, -1.0);
    float z = (1.0 - abs(xy.x)) - abs(xy.y);
    float excess = max(-z, 0.0);
    float2 shift = float2(xy.x >= 0.0 ? excess : -excess,
                          xy.y >= 0.0 ? excess : -excess);
    float3 n = float3(xy - shift, z);
    // Every oct direction here has length squared near or above 1/3.
    return n * rsqrt(dot(n, n));
}

// Match the observed FXC dot operands. Keep the intercept in the first
// coordinate. Dot the rows with (1, alpha [, alpha^3]) only after the
// inner dots. Both contraction and reassociation can affect 16-bit results.
float affine(float v, float intercept, float slope) {
    return dot(float2(intercept, v), float2(1.0, slope));
}

float series(float2 powers, float constantTerm, float first, float last) {
    return dot(float3(constantTerm, powers), float3(1.0, first, last));
}

float3 integrate(float3 s, float rough, float v) {
    // Keep two distinct rounding points. FXC emits MUL(s,s) for the
    // first factor and MAD(-s,s,2) for the second.
    float3 f = (s * s) * mad(-s, s, 2.0);
    float a = rough * rough;
    float vv = v * v;
    float vvv = vv * v;
    float2 bPower = float2(v, vvv);
    float2 gPower = float2(vv, vvv);
    float3 basis = float3(1.0, a, (a * a) * a);

    float2 biasRows = float2(affine(v, 0.99044, -1.28514),
                             affine(v, 1.29678, -0.755907));
    float3 biasWeights = float3(series(bPower, 1.0, 2.92338, 59.4188),
                                series(bPower, 20.3225, -27.0302, 222.592),
                                series(bPower, 121.563, 626.13, 316.627));
    float2 gainRows = float2(affine(v, 0.0365463, 3.32707),
                             affine(v, 9.0632, -9.04756));
    float3 gainWeights = float3(series(gPower, 1.0, 3.59685, -1.36772),
                                series(gPower, 9.04401, -16.3174, 9.22949),
                                series(gPower, 5.56589, 19.7886, -20.2123));
    float b = dot(biasRows, basis.xy) * rcp(dot(biasWeights, basis));
    float g = dot(gainRows, basis.xy) * rcp(dot(gainWeights, basis));
    b *= saturate(f.g * 50.0);
    return mad(f, max(g, 0.0), max(b, 0.0));
}

void convertPixel(uint2 p, float2 slope) {
#if (GUIDE_FLAGS & 2)
    float3 light = hdr.Load(int3(p, 0)).rgb;
    bool finite = all((asuint(light) & 0x7f800000u) != 0x7f800000u);
    float3 safe = finite ? max(light, 0.0) : float3(0.0, 0.0, 0.0);
    float y = dot(safe, float3(0.2126, 0.7152, 0.0722));
    biasMask[p] = saturate((y - 4.0) * (1.0 / 12.0)) * 0.85;
#endif
    float4 m = glossOct.Load(int3(p, 0));
    float3 base = colorSRGB.Load(int3(p, 0)).rgb;
    float3 s = fresnel.Load(int3(p, 0)).rgb;
    // All are nonnegative UNORM inputs. Alpha never determines coverage.
    [branch] if (!any(max(m.rgb, max(base, s)))) {
        linearColor[p] = float4(0.5, 0.5, 0.5, 1.0);
        reflection[p] = float4(0.0, 0.0, 0.0, 1.0);
        surface[p] = 0.0;
        return;
    }
    linearColor[p] = float4(base, 1.0);
    float rough = 1.0 - m.r;
    float3 n = unitNormal(m.gba);
#if GUIDE_CAMERA
    // Do the vertical multiply first. Horizontal is the MAD operand,
    // followed by a separate translation and a normalized ray.
    float3 d = mad(slope.x, horizontal, slope.y * vertical) - back;
    float3 ray = d * rsqrt(dot(d, d));
    float v = saturate(abs(dot(n, -ray)));
#else
    float v = defaultV;
#endif
    reflection[p] = float4(integrate(s, rough, v), 1.0);
    surface[p] = float4(n, rough);
}

#if GUIDE_LAYOUT == 2
#define SIDE 2
#else
#define SIDE 1
#endif

[RootSignature(SIGNATURE)]
#if GUIDE_LAYOUT == 1
[numthreads(16, 8, 1)]
#else
[numthreads(8, 8, 1)]
#endif
void main(uint3 tid : SV_DispatchThreadID) {
    if (any(size != uint2(1712, 960)) || camera != GUIDE_CAMERA || flags != GUIDE_FLAGS) return;
    uint2 origin = tid.xy * SIDE;
#if (GUIDE_FLAGS & 8) && SIDE == 2
    float tileHit = hit.Load(int3(tid.xy, 0));
#elif (GUIDE_FLAGS & 1) && !(GUIDE_FLAGS & 4)
    uint2 hitSize;
    hit.GetDimensions(hitSize.x, hitSize.y);
#endif
#if GUIDE_CAMERA
    // Share one coordinate per row and column in the four-pixel layout.
    float2 centers = float2(0.5, 1.5);
    float2 u = (float(origin.x) + centers) / float(size.x);
    float2 v = (float(origin.y) + centers) / float(size.y);
    float2 sx = mad(u, 2.0, -1.0) / fx;
    float2 sy = mad(-v, 2.0, 1.0) / fy;
#endif
    [unroll] for (uint row = 0; row < SIDE; ++row) {
        [unroll] for (uint col = 0; col < SIDE; ++col) {
            uint2 dest = origin + uint2(col, row);
#if (GUIDE_FLAGS & 8) && SIDE == 2
            distanceGuide[dest] = tileHit;
#elif (GUIDE_FLAGS & 4)
            distanceGuide[dest] = hit.Load(int3(dest >> ((GUIDE_FLAGS >> 3) & 1), 0));
#elif (GUIDE_FLAGS & 1)
            uint2 src = min((dest * hitSize) / size, hitSize - 1);
            distanceGuide[dest] = hit.Load(int3(src, 0));
#endif
#if GUIDE_CAMERA
            convertPixel(dest, float2(sx[col], sy[row]));
#else
            convertPixel(dest, float2(0.0, 0.0));
#endif
        }
    }
}
