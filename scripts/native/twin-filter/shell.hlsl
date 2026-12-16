// DXC layout template only. The PS body is replaced by cut.py before
// SDK assembly. The vertex entry is used as compiled.
float4 fullscreen(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0, 1);
}

cbuffer Policy : register(b0) { uint4 mode; }
cbuffer Params0 : register(b128,space1) { uint4 first[4096]; }
cbuffer Params1 : register(b129,space1) { uint4 second[4096]; }
ByteAddressBuffer raw0 : register(t128,space1);
ByteAddressBuffer raw1 : register(t129,space1);
Texture2D<float4> depth : register(t11,space2);
Texture2D<float4> field0 : register(t15,space2);
Texture2D<float4> field1 : register(t16,space2);
Texture2D<float4> mask : register(t39,space2);
SamplerState point0 : register(s0);
SamplerState point2 : register(s2);

uint4 main(float4 p : SV_Position) : SV_Target0 {
    float2 uv = p.xy / float2(256, 128);
    float4 c = field0.SampleLevel(point2, uv, 0) + field1.SampleLevel(point2, uv, 0);
    c += depth.Load(int3(p.xy, 0)) + mask.GatherRed(point0, uv);
    c += asfloat(raw0.Load4(0)) + asfloat(raw1.Load4(16));
    return asuint(c) ^ first[30] ^ second[117] ^ mode;
}
