// Synthetic direct graphics comparison. Compile once per MODE and stage.
// MODE 0 split constants, 1 shared constants or CBV, 2 indexed CBV,
// 3 one instanced draw with native per-instance storage.
#if !defined(MODE) || !defined(VERTEX)
#error MODE and VERTEX required
#endif

struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint4 value : COLOR0;
};

uint4 fold4(uint4 h, uint4 next) {
    uint4 a = h.yzwx * 0x9e3779b1u + next.wxyz;
    return (a ^ (a >> 16u)) * 0x85ebca6bu;
}

#if MODE == 3
#if VERTEX
// Same 96-byte logical rows and byte offsets supplied to the direct arms.
ByteAddressBuffer instances : register(t0);
ByteAddressBuffer banks : register(t1);
#endif
#else
cbuffer Draw : register(b0) {
#if MODE != 0 || VERTEX
    uint4 geom0;
    uint4 geom1;
#endif
#if MODE != 0 || !VERTEX
    uint4 paint0;
    uint4 paint1;
    uint4 paint2;
#endif
#if MODE == 2
    uint4 address01;
    uint4 address23;
#endif
};
#if !VERTEX && MODE != 2
ByteAddressBuffer source0 : register(t0);
ByteAddressBuffer source1 : register(t1);
ByteAddressBuffer source2 : register(t2);
ByteAddressBuffer source3 : register(t3);
#endif
#endif

#if VERTEX
Vertex main(uint id : SV_VertexID, uint instance : SV_InstanceID) {
#if MODE == 3
    uint start = instance * 96u;
    uint4 geom0 = instances.Load4(start);
    uint4 geom1 = instances.Load4(start + 16u);
#endif
    uint tile = geom0.x & 4095u;
    uint2 corner = uint2(id & 1u, id >> 1u);
    uint2 pixel = uint2(tile & 63u, tile >> 6u) * 8u + 1u + corner * 6u;
    Vertex result;
    result.position = float4(float2(pixel) * float2(1.0 / 256.0, -1.0 / 256.0)
                            + float2(-1.0, 1.0), 0.0, 1.0);
    uint4 h = fold4(geom0, geom1);
#if MODE == 3
    // Native specialization: the material is uniform across each strip.
    // Move its evaluation out of the pixel shader, retaining every load.
    uint4 offsets = instances.Load4(start + 80u);
    h = fold4(h, instances.Load4(start + 32u));
    h = fold4(h, instances.Load4(start + 48u));
    h = fold4(h, instances.Load4(start + 64u));
    h = fold4(h, banks.Load4(offsets.x));
    h = fold4(h, banks.Load4(offsets.y));
    h = fold4(h, banks.Load4(offsets.z));
    h = fold4(h, banks.Load4(offsets.w));
#endif
    result.value = h;
    return result;
}
#else
#if MODE == 2
uint4 resolve4(uint2 address) {
    // The draw's b0 selects a uniform descriptor and aligned offset.
    ByteAddressBuffer source = ResourceDescriptorHeap[address.x];
    return source.Load4(address.y);
}
#endif
uint4 main(Vertex v) : SV_Target0 {
    uint4 h = v.value;
#if MODE != 3
    h = fold4(h, paint0);
    h = fold4(h, paint1);
    h = fold4(h, paint2);
#if MODE == 2
    h = fold4(h, resolve4(address01.xy));
    h = fold4(h, resolve4(address01.zw));
    h = fold4(h, resolve4(address23.xy));
    h = fold4(h, resolve4(address23.zw));
#else
    h = fold4(h, source0.Load4(0));
    h = fold4(h, source1.Load4(0));
    h = fold4(h, source2.Load4(0));
    h = fold4(h, source3.Load4(0));
#endif
#endif
    uint2 p = uint2(v.position.xy);
    return fold4(h, uint4(p.x, p.y, p.x ^ p.y, p.x + 512u * p.y));
}
#endif
