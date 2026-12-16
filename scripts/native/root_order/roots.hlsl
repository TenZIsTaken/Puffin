// Same registers, separate VS/PS visibility except for shared t255.
cbuffer Words : register(b0, space0) { uint4 roots; }
cbuffer Left  : register(b128, space1) { uint leftWord; }
cbuffer Right : register(b129, space1) { uint rightWord; }
ByteAddressBuffer firstRaw : register(t3, space1);
ByteAddressBuffer secondRaw : register(t4, space1);
ByteAddressBuffer tableRaw : register(t252, space1);
ByteAddressBuffer commonRaw : register(t255, space1);

struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint4 fixedWords : TEXCOORD0;
    nointerpolation uint2 otherWords : TEXCOORD1;
    nointerpolation uint4 constants : TEXCOORD2;
};

Vertex vs(uint id : SV_VertexID) {
    Vertex v;
    float2 uv = float2((id << 1) & 2, id & 2);
    v.position = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    v.fixedWords = uint4(leftWord, rightWord, firstRaw.Load(0), secondRaw.Load(0));
    v.otherWords = uint2(tableRaw.Load(0), commonRaw.Load(0));
    v.constants = roots;
    return v;
}

#ifdef PROGRAM
uint4 ps(Vertex v) : SV_Target0 {
    switch (uint(v.position.x) % 5u) {
        case 0: return v.fixedWords;
        case 1: return uint4(v.otherWords, commonRaw.Load(4), 0xcab10000u + PROGRAM);
        case 2: return v.constants;
        case 3: return roots;
        default: return uint4(firstRaw.Load2(0), secondRaw.Load2(0));
    }
}
#endif
