// Sample a 16 by 16 fixed grid across the full 256 by 256 target.
// Preserve every covered fragment, including overdraw. No floating-point
// operations on the attributes before copying their bits to the log.
#if !defined(LINKED) || LINKED < 0 || LINKED > 1
#error Set LINKED to 0 or 1
#endif
struct Fragment {
    noperspective float4 p : SV_Position;
#if LINKED
    float3 color : COLOR1;
#else
    float4 color : COLOR1;
#endif
    float2 uv : TEXCOORD0;
    float t9 : TEXCOORD9;
    float3 t1 : TEXCOORD1;
    float4 t4 : TEXCOORD4;
    float3 t3 : TEXCOORD3;
#if LINKED
    float3 t10 : TEXCOORD10;
#else
    float4 t10 : TEXCOORD10;
#endif
};

RWByteAddressBuffer logData : register(u0);
float main(Fragment f) : SV_Target0 {
    uint2 p = uint2(f.p.xy);
    if (all((p & 15) == 8) && all(p < 256)) {
        uint offset = ((p.y >> 4) * 16 + (p.x >> 4)) * (4 + 512 * 96);
        uint i;
        logData.InterlockedAdd(offset, 1, i);
        if (i < 512) {
            uint at = offset + 4 + i * 96;
            logData.Store4(at, asuint(f.p));
            logData.Store4(at + 16, asuint(float4(f.color.xyz, f.t9)));
            logData.Store4(at + 32, asuint(float4(f.uv, f.t1.xy)));
            logData.Store4(at + 48, asuint(float4(f.t1.z, f.t3)));
            logData.Store4(at + 64, asuint(f.t4));
#if LINKED
            logData.Store3(at + 80, asuint(f.t10.xyz));
#else
            logData.Store3(at + 80, asuint(f.t10.xyw));
#endif
            logData.Store(at + 92, 0x7ca2beef);
        }
    }
    return 1.0;
}
