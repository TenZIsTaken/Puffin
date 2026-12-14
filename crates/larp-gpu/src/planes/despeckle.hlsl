// SDR scene only, before HUD composition. Distinguish neighboring dark
// dots from continuous lines by comparing opposite sides of a 5x5 patch.
Texture2D<float4> scene : register(t0);

float luma(float3 rgb) {
    return dot(rgb, float3(54, 183, 19) * (255.0 / 256.0));
}

float4 clean(float4 at : SV_Position) : SV_Target {
    int3 pos = int3(at.xy, 0);
    float4 center = scene.Load(pos);
    float3 sum = 0.0;
    float c = luma(center.rgb);
    float low = 255.0, high = 0.0, across = 255.0, brighter = 0.0;
    const int2 axes[4] = { int2(2, 0), int2(0, 2), int2(2, 2), int2(2, -2) };
    [unroll] for (int i = 0; i < 4; ++i) {
        int3 delta = int3(axes[i], 0);
        float3 a = scene.Load(pos + delta).rgb;
        float3 b = scene.Load(pos - delta).rgb;
        sum += a + b;
        float x = luma(a), y = luma(b);
        low = min(low, min(x, y));
        high = max(high, max(x, y));
        // Two dark ends on any axis suggest a line passing through
        // the center. A single dark neighbor may just be another dot.
        across = min(across, max(x, y));
        brighter += step(c + 1.5, x) + step(c + 1.5, y);
    }
    float3 mean = sum / 8.0;
    float m = luma(mean);
    float isolated = smoothstep(0.0, 3.0, across - c) * smoothstep(4.0, 6.0, brighter);
    float dip = smoothstep(2.0, 6.0, m - c) * (1.0 - smoothstep(45.0, 85.0, m - c));
    float flat = (1.0 - smoothstep(34.0, 64.0, high - low)) * (1.0 - smoothstep(12.0, 28.0, high - m));
    float weight = 0.96 * isolated * dip * flat * smoothstep(52.0, 96.0, m);
    return float4(lerp(center.rgb, mean, weight), center.a);
}
