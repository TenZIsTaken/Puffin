// Independent decoder for the pinned mesh-grid input domain. No generated
// positions, count tables or expected pixels enter a program.
#if (LANES != 32 && LANES != 128) || !defined(CHECK) || (CHECK != 0 && CHECK != 1)
#error Supply LANES=32 or 128 and CHECK=0 or 1
#endif
cbuffer Schedule : register(b0) {
    uint4 first;
    uint4 second;
}
ByteAddressBuffer stream : register(t3, space1);
ByteAddressBuffer tables : register(t252, space1);
#if CHECK
RWByteAddressBuffer exports : register(u0);
#endif

struct Vertex {
    float4 clip : SV_Position;
};

float4 transform(ByteAddressBuffer data, uint start, float4 p) {
    return asfloat(data.Load4(start     )) * p.x
         + asfloat(data.Load4(start + 16)) * p.y
         + asfloat(data.Load4(start + 32)) * p.z
         + asfloat(data.Load4(start + 48)) * p.w;
}

[outputtopology("triangle")]
[numthreads(LANES, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex,
          out vertices Vertex verts[128], out indices uint3 faces[128]) {
    ByteAddressBuffer mesh = ResourceDescriptorHeap[second.w];
    uint base = (second.z >> 28) & 12;
    uint2 directory = mesh.Load2(base);
    uint meshlets = directory.x & 0x1ffff;
    uint index = group.x < meshlets ? group.x : 0;
    if ((first.w & (1u << 28)) != 0) {
        Buffer<float4> lookup = ResourceDescriptorHeap[first.w & 1023];
        uint start = (first.w >> 6) & 0x1ffff0;
        index = asuint(lookup.Load(start + group.x).x) & 65535;
    }
    uint2 header = mesh.Load2(base + 12 + 16 * index);
    uint nv = 1 + (header.x & 127);
    uint nt = 1 + ((header.x >> 7) & 127);
    SetMeshOutputCounts(nv, nt);
    uint block = base + 12 + meshlets * 16;
    uint primitives = block + 4 * (header.y >> 16);
    uint remap = block + 4 * directory.y + 2 * (header.y & 65535);
#if CHECK
    uint logBase = group.x * (16 + 2 * 128 * 16);
    if (lane == 0) exports.Store4(logBase, uint4(nv, nt, index, LANES));
#endif
    for (uint t = lane; t < nt; t += LANES) {
        uint packed = mesh.Load(primitives + 4 * t);
        uint3 tri = uint3(packed, packed >> 7, packed >> 14) & 127;
        faces[t] = tri;
#if CHECK
        exports.Store4(logBase + 16 + (128 + t) * 16, uint4(tri, t));
#endif
    }
    uint info = stream.Load(0);
    uint origin = (info >> 7) & 0x1fffffc;
    uint stride = (info >> 3) & 60;
    float3 scale = asfloat(stream.Load3(112));
    float3 offset = asfloat(stream.Load3(96));
    uint2 slots = tables.Load2((first.y >> 5) * 4 + 16);
    ByteAddressBuffer world = ResourceDescriptorHeap[slots.x];
    ByteAddressBuffer view = ResourceDescriptorHeap[slots.y];
    for (uint i = lane; i < nv; i += LANES) {
        uint halfAddress = remap + i * 2;
        uint vertex = (mesh.Load(halfAddress & ~3u) >> ((halfAddress & 2) * 8)) & 65535;
        uint2 p = stream.Load2(origin + stride * vertex);
        uint3 fields = uint3(p.x >> 8, (p.x & 255) | ((p.y & 65535) << 8), p.y >> 16);
        float3 xyz = float3(fields) * scale + offset;
        float4 clip = transform(view, 352, transform(world, 0, float4(xyz.zyx, 1)));
        verts[i].clip = clip;
#if CHECK
        exports.Store4(logBase + 16 + i * 16, asuint(clip));
#endif
    }
}
