// Exact color-history probe for the bias-zero b7a8 synthetic grid.
// Keep every output register in the unmodified MS interface. Select the
// leading vertex of a triangle without any floating-point interpolation.
struct Fragment {
    noperspective float4 position : SV_Position;
    nointerpolation float4 color : COLOR1;
    nointerpolation float2 uv : TEXCOORD0;
    nointerpolation float t9 : TEXCOORD9;
    nointerpolation float3 normal : TEXCOORD1;
    nointerpolation float4 tangent : TEXCOORD4;
    nointerpolation float3 clip : TEXCOORD3;
    nointerpolation float4 t10 : TEXCOORD10;
};

float4 main(Fragment f) : SV_Target0 {
    // No valid input can reach the poison value. Even when it is first
    // among 22 hits, halving through the remainder leaves RGB negative.
    bool valid = (f.clip.x == -0.71875 || f.clip.x == 0.765625)
              && all(f.clip.yz == float2(-0.71875, 0.5))
              && all(abs(f.normal) <= 1.0)
              && f.tangent.x < -0.5 && f.tangent.y == 0.0 && f.tangent.z < -0.5
              && f.uv.y == 0.0 && all(f.t10.xyw == float3(0.0, 0.0, 1.0));
    if (!valid) return float4(-16777216.0, -16777216.0, -16777216.0, -16777216.0);
    uint2 p = uint2(f.position.xy);
    bool phase = ((p.x ^ p.y) & 1u) != 0;
    bool band = (((p.x >> 2) ^ (p.y >> 3)) & 1u) != 0;
    float r = f.clip.x > 0.0 ? f.color.z : f.color.x;
    float g = (f.normal.z > 0.0) != phase ? f.color.y : f.uv.x;
    float b = (f.normal.y < -0.5) != band ? f.color.w : f.t10.z;
    return float4(r, g, b, f.tangent.w * f.t9);
}
