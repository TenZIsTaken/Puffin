// Offline D3D12 reference for the RGBA16F linear HDR RCAS replay.
// Each group still produces 8 x 8 pixels. One 32-lane wave exchanges
// converted taps in registers, with no shared tile or group barriers.
cbuffer Filter : register(b0) {
    uint2 size;
    float amount;
    uint reserved;
};
Texture2D<float4> hdr : register(t0);
RWTexture2D<float4> result : register(u0);

float peak(float3 rgb) {
    return max(rgb.x, max(rgb.y, rgb.z));
}

// Convert once per input. Keep the linear peak in w for the output limit.
float4 encode(float3 v) {
    float3 c = select(v > 0.0, min(v, 65000.0), 0.0);
    float m = peak(c);
    float gain = m > 1e-6 ? sqrt(m / (1.0 + m)) / m : 0.0;
    return float4(c * gain, m);
}

float luma(float4 t) {
    // Match the R,B,G dot-product order used by the captured FXC shader.
    return dot(t.rbg, float3(0.25, 0.25, 0.5));
}

float3 sharpen(float4 center, float4 n, float4 w, float4 e, float4 s) {
    float3 lo = min(min(n.rgb, w.rgb), min(e.rgb, s.rgb));
    float4 hi = max(max(n, w), max(e, s));

    // Largest positive sharpening magnitude that stays inside both rails.
    float3 dark = min(lo, center.rgb) * rcp(max(4.0 * hi.rgb, 1e-5));
    float3 light = (1.0 - max(hi.rgb, center.rgb)) * rcp(max(mad(-4.0, lo, 4.0), 1e-5));
    float3 range = min(dark, light);
    float weight = clamp(min(range.r, min(range.g, range.b)), 0.0, 0.1875);

    float4 y = float4(luma(n), luma(w), luma(e), luma(s));
    float yc = luma(center);
    float2 low = min(y.xy, y.zw);
    float2 high = max(y.xy, y.zw);
    float contrast = max(yc, max(high.x, high.y)) - min(yc, min(low.x, low.y));
    // RCAS_ORDERED keeps the N,W,E,S sum order. The qualifier also
    // propagates to upstream tap math. Test the fast variant separately.
#ifdef RCAS_ORDERED
    precise
#endif
    float4 sum = ((float4(n.rgb, y.x) + float4(w.rgb, y.y))
                + float4(e.rgb, y.z)) + float4(s.rgb, y.w);
    float diff = abs(mad(0.25, sum.w, -yc));
    float damping = mad(-0.5, saturate(diff * rcp(max(contrast, 1e-5))), 1.0);
    float k = mad(-weight, saturate(amount), 0.0) * damping;
    float3 filtered = max(0.0, mad(k, sum.rgb, center.rgb) * rcp(mad(4.0, k, 1.0)));

    // Invert the perceptual mapping but cap the local HDR peak.
    float p = peak(filtered);
    float u = min(0.9999, p);
    float ceiling = mad(1.25, max(hi.w, center.w), 0.25);
    float linearPeak = min(ceiling, (u * u) / max(mad(-u, u, 1.0), 1e-4));
    return filtered * (p > 1e-6 ? linearPeak / p : 0.0);
}

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(uint3 group : SV_GroupID) {
    // Use the lane index itself for addressing. No assumption about how
    // group thread IDs are packed into the hardware wave is needed.
    uint lane = WaveGetLaneIndex();
    uint x = lane & 7;
    uint pair = lane >> 3;
    int2 origin = int2(group.xy) * 8;
    int2 a = origin + int2(x, 2 * pair);
    int2 b = a + int2(0, 1);
    int2 last = int2(size) - 1;

    // The 32 border slots in lane order are south, west, east, north.
    int2 side = (pair == 0 || pair == 3)
        ? int2(x, pair == 0 ? 8 : -1)
        : int2(pair == 1 ? -1 : 8, x);
    float4 rawA = hdr.Load(int3(min(a, last), 0));
    float4 rawB = hdr.Load(int3(min(b, last), 0));
    float4 border = encode(hdr.Load(int3(clamp(origin + side, int2(0, 0), last), 0)).rgb);
    float4 top = encode(rawA.rgb);
    float4 bottom = encode(rawB.rgb);

    // For an adjacent row pair the unused far end of the column holds
    // the cross-tile neighbour. The lane arithmetic wraps within the wave.
    float4 above = WaveReadLaneAt(pair == 3 ? border : bottom, (lane + 24) & 31);
    float4 below = WaveReadLaneAt(pair == 0 ? border : top, (lane + 8) & 31);
    uint rim = (x == 0 ? 8 : 16) + 2 * pair;
    float4 rimA = WaveReadLaneAt(border, rim);
    float4 rimB = WaveReadLaneAt(border, rim + 1);
    float4 leftA = WaveReadLaneAt(top, (lane + 31) & 31);
    float4 rightA = WaveReadLaneAt(top, (lane + 1) & 31);
    float4 leftB = WaveReadLaneAt(bottom, (lane + 31) & 31);
    float4 rightB = WaveReadLaneAt(bottom, (lane + 1) & 31);

    // No lane exits before the last exchange, even for partial groups.
    if (all(a <= last)) {
        float3 c = sharpen(top, above, x == 0 ? rimA : leftA, x == 7 ? rimA : rightA, bottom);
        result[a] = float4(c, rawA.a);
    }
    if (all(b <= last)) {
        float3 c = sharpen(bottom, top, x == 0 ? rimB : leftB, x == 7 ? rimB : rightB, below);
        result[b] = float4(c, rawB.a);
    }
}
