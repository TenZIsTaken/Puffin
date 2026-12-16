// Multi-source scatter. Only the winning, disjoint ranges are published.
cbuffer Params : register(b0) { uint a; uint b; };
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src1 : register(t1);
ByteAddressBuffer src2 : register(t2);
ByteAddressBuffer src3 : register(t3);
ByteAddressBuffer src4 : register(t4);
RWByteAddressBuffer dst : register(u0);

uint read_one(uint rank, uint at) {
    uint value = 0;
    [branch] if (rank == 2) value = src2.Load(at);
    else if (rank == 3) value = src3.Load(at);
    else if (rank == 4) value = src4.Load(at);
    else value = src1.Load(at);
    return value;
}
uint4 read_four(uint rank, uint at) {
    uint4 value = 0;
    [branch] if (rank == 2) value = src2.Load4(at);
    else if (rank == 3) value = src3.Load4(at);
    else if (rank == 4) value = src4.Load4(at);
    else value = src1.Load4(at);
    return value;
}

void one(uint4 row, uint word) {
    uint dx = word * 4;
    dst.Store(row.y + dx, read_one(row.w, row.x + dx));
}

[numthreads(128, 1, 1)]
void main(uint3 gid : SV_GroupID, uint lane : SV_GroupIndex) {
    // a = small records, b = remaining 16 KiB records. Four independent
    // 32-lane stripes in a group. Correct for any physical wave width.
    uint stripes = (a + 3) >> 2;
    [branch] if (gid.x < stripes) {
        uint index = gid.x * 4 + (lane >> 5);
        if (index >= a) return;
        uint4 small_row = entries.Load4(index * 16);
        uint i = lane & 31;
        if (i < small_row.z) one(small_row, i);
        if (i + 32 < small_row.z) one(small_row, i + 32);
        return;
    }
    uint tile = gid.x - stripes;
    if ((tile >> 2) >= b) return;
    uint4 row = entries.Load4((a + (tile >> 2)) * 16);
    uint base_word = (tile & 3) * 1024;
    if (base_word >= row.z) return;
    uint count = min(row.z - base_word, 1024u);
    uint vector_words = count & ~3u;
    // Two independent 2 KiB stripes per 4 KiB tile.
    [unroll] for (uint j = 0; j < 2; ++j) {
        uint word = lane * 4 + j * 512;
        if (word < vector_words) {
            uint dx = (base_word + word) * 4;
            dst.Store4(row.y + dx, read_four(row.w, row.x + dx));
        }
    }
    if (lane < count - vector_words) one(row, base_word + vector_words + lane);
}
