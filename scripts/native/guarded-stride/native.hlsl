// Independent implementation for the scalar vs masked raw-load experiment.
cbuffer Parameters : register(b0) { uint4 fields; }

float4 fullscreen(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

uint4 pixel(float4 position : SV_Position) : SV_Target0 {
    const uint2 p = uint2(position.xy);
    if (p.x % 8 == 7) discard;
    ByteAddressBuffer indices = ResourceDescriptorHeap[fields.x];
    ByteAddressBuffer records = ResourceDescriptorHeap[fields.y];
    const uint bias = (fields.z >> 14) & 12;
    uint bytes;
    records.GetDimensions(bytes);
    const uint cap = min(bytes, 0x7fffffc4u);
    const uint required = 80 + bias;
    const uint limit = max(cap, required - 1) - (required - 1);
    const uint count = 1 + ((p.x ^ p.y) & 7);
    uint4 h = 0;
    for (uint i = 0; i < count; ++i) {
        const uint base = 84 * indices.Load(4 * (p.x + 256 * (p.y % 16) + 4096 * i));
        if (base < limit) {
            const uint address = base + bias + 4;
            [unroll] for (uint row = 0; row < 4; ++row) {
                h = h * 0x01000193u ^ records.Load4(address + row * 16);
            }
            h.xyz = h.xyz * 0x01000193u ^ records.Load3(address + 64);
        } else {
            [unroll] for (uint lane = 0; lane < 19; ++lane) {
                const uint at = min(base + 4 * (lane + 1), 0x7fffffc0u - bias) + bias;
                h[lane % 4] = h[lane % 4] * 0x01000193u ^ records.Load(at);
            }
        }
        if (h.x & 1) h.w ^= 0xa5a55a5au;
    }
    h.w ^= uint(ddx_fine(float(h.x & 65535u)) + 65536.0f);
    return h;
}
