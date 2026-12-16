// Independent native implementation of the eight-tile index export test.
// Compile as ms_6_6 with DXC -O3. The second selection wins on overlap.
cbuffer Input : register(b0) {
    uint count;
    uint firstMask;
    uint secondMask;
};
struct Vertex {
    float4 position : SV_Position;
};

[outputtopology("triangle")]
[numthreads(32,1,1)]
void main(uint id : SV_GroupIndex, out vertices Vertex verts[32],
          out indices uint3 tris[8]) {
    uint n = min(count, 8u);
    SetMeshOutputCounts(32, n);
    uint tile = id >> 2;
    uint2 grid = uint2(tile % 4, tile / 4) + uint2(id & 1, (id >> 1) & 1);
    verts[id].position = float4(float2(grid) * float2(.5, -1) + float2(-1, 1), .5, 1);
    if (id < n) {
        uint start = 4 * id;
        uint bit = 1u << id;
        bool second = (secondMask & bit) != 0;
        uint3 corners = uint3(0,1,2) + (start + uint(second));
        tris[id] = (second || (firstMask & bit)) ? corners : uint3(0,0,0);
    }
}
