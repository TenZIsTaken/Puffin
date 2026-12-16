// Independent raster reference. t3 is a bounded descriptor-table SRV.
ByteAddressBuffer raw : register(t3, space2);
Texture2D<float> selector : register(t4, space2);
SamplerState pointClamp : register(s0, space2);
cbuffer Case : register(b0) { uint4 constants; }

float4 fullscreen(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

uint4 pixel(float4 p : SV_Position) : SV_Target0 {
    uint k = min((uint)(selector.SampleBias(pointClamp, p.xy / float2(256, 128), 0) * 8.0f), 7u);
    uint row = constants.x + (k << 4);
    uint shift = constants.y & 12;
    uint limit = 0x7fffffc0u - shift;
    uint4 values = uint4(raw.Load(min(row, limit) + shift), 0, 0, 0);
    [unroll] for (uint j = 0; j < 24; ++j) {
        values[j % 4] ^= raw.Load(min(row + (64 + 128 * j), limit) + shift);
    }
    return values;
}
