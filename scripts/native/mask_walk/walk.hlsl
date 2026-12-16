// Projected 5cf00dc39042edaf dependency workload. No title data. A and B
// reproduce the address chain. C distributes records over the wave, then
// returns the tokens to every consumer in the original mask order.
#if !defined(ARM) || !defined(TRACE) || ARM < 0 || ARM > 2 || TRACE < 0 || TRACE > 1
#error Require ARM=0,1,2 and TRACE=0,1
#endif

#if ARM == 2
cbuffer Args : register(b0) { uint4 args[1]; }
#else
cbuffer Args : register(b0) { uint4 args[6]; }
#endif
cbuffer Remaps : register(b128, space1) { uint4 mapping[11]; }
RWByteAddressBuffer result : register(u0, space1);
#if ARM != 0
ByteAddressBuffer fixedRecords : register(t0, space2);
ByteAddressBuffer fixedDirectory : register(t1, space2);
#endif
#if ARM == 2
Texture3D<uint4> masks : register(t8, space2);
#endif

static const uint limit = 0x7fffffc0u;
static const uint traceGroups = 8;
static const uint ids = 256;

// This consumer is deliberately synthetic. Weight every projected word.
// The verification build also emits every intermediate independently.
uint token(uint4 v[7]) {
    uint4 s = v[0] * 0x85ebca6bu + v[1];
    s ^= v[2] * 0x9e3779b9u + v[3];
    s += v[4] * 0xc2b2ae35u + v[5];
    s ^= v[6] * 0x27d4eb2du;
    return (s.x + s.y * 3u) ^ (s.z * 17u + s.w * 67u);
}

uint visit(uint groupIndex, uint id, uint lane,
           ByteAddressBuffer records, ByteAddressBuffer directory) {
    uint r = (args[0].y >> 28) & 12u;
    uint d = (args[0].y >> 26) & 12u;
    uint entry = id << 9;
    uint4 v[7];
    [unroll] for (uint j = 0; j < 7; j++) v[j] = 0;
    v[0].x = id;
    v[0].y = directory.Load(min(entry | 84u, limit - d) + d);
    if ((v[0].y & 511u) != 511u) {
        v[0].z = directory.Load(min(entry + 16u + d, limit));
        uint key = (v[0].z >> 9) & 511u;
        v[0].w = key;
        if (key != 511u) {
            // The parent shader can reach either predecessor of the merge.
            // A uniform external live-in chooses remap vs original on hits.
            uint chosen = key;
            if (key == mapping[9].x || key == mapping[10].x) {
                uint replacement = key == mapping[9].x ? mapping[9].y : mapping[10].y;
                uint merged = (args[0].x & 1u) != 0 ? replacement : key;
#if ARM == 2
                chosen = merged;
#else
                chosen = WaveReadLaneFirst(merged);
#endif
            }
            uint base = chosen * 136u;
            v[1].x = chosen;
            v[1].y = records.Load(min(base, limit - r) + r);
            v[1].z = records.Load(min(base + 96u, limit - r) + r);
            v[2].xy = directory.Load2(min(entry + 20u + d, limit));
            v[1].w = records.Load(min(base + 112u, limit - r) + r);
            // Blocks 231 and 260 use the same pairs. Retain the predicate
            // as an observable, omit the unrelated material computation.
            v[2].z = int(chosen) > -1 && (v[1].y & 3u) == 3u ? 260u : 231u;
            v[2].w = 1;
#if ARM == 2
            // Only widen fully covered groups. The oracle bounds chosen
            // below 512. Null and short descriptors use the original loads.
            if (base + 64u + r <= args[0].z) {
                v[3] = records.Load4(base + 16u + r);
                v[4] = records.Load4(base + 32u + r);
                v[5] = records.Load4(base + 48u + r);
            } else
#endif
            {
                v[5].xy = records.Load2(min(base + 48u, limit - r) + r);
                v[5].zw = records.Load2(min(base + 56u, limit - r) + r);
                v[3].xy = records.Load2(min(base + 16u, limit - r) + r);
                v[3].zw = records.Load2(min(base + 24u, limit - r) + r);
                v[4].xy = records.Load2(min(base + 32u, limit - r) + r);
                v[4].zw = records.Load2(min(base + 40u, limit - r) + r);
            }
            v[6].xyz = uint3(records.Load(min(base + 92u, limit - r) + r),
                             records.Load(min(base + 100u, limit - r) + r),
                             records.Load(min(base + 4u, limit - r) + r));
        }
    }
    uint folded = token(v);
#if TRACE
#if ARM != 2
    if (lane == 0)
#endif
    {
        uint start = traceGroups * 32u * 16u + (groupIndex * ids + id) * 112u;
        v[6].w = folded;
        [unroll] for (uint i = 0; i < 7; i++) result.Store4(start + i * 16u, v[i]);
    }
#endif
    return folded;
}

[numthreads(32, 1, 1)]
[WaveSize(32)]
void main(uint3 gid : SV_GroupID) {
    // The archive creates both uniform raw handles in the entry block.
    // Pass them through the loops instead of reindexing at each visit.
#if ARM == 0
    ByteAddressBuffer records = ResourceDescriptorHeap[args[0].z];
    ByteAddressBuffer directory = ResourceDescriptorHeap[args[0].w];
    Texture3D<uint4> masks = ResourceDescriptorHeap[args[2].z];
#else
    ByteAddressBuffer records = fixedRecords;
    ByteAddressBuffer directory = fixedDirectory;
#if ARM == 1
    Texture3D<uint4> masks = ResourceDescriptorHeap[args[2].x];
#endif
#endif
    uint lane = WaveGetLaneIndex();
    uint groupIndex = gid.y * 16u + gid.x;
    uint header = WaveReadLaneFirst(masks.Load(int4(gid.xy, 0, 0)).x);
    uint lo = header & 65535u;
    uint hi = header >> 16;
    uint seed = (0x9e3779b9u * (lane + 1u)) ^ groupIndex ^ args[0].x;
    uint2 check = uint2(seed, ~seed);
    uint count = 0;
    if (header != 0xffffffffu && lo <= hi) {
        [loop] for (uint word = lo; word <= hi && word - lo < 4096u; ++word) {
            uint mask = WaveReadLaneFirst(masks.Load(int4(gid.xy, word + 1u, 0)).x);
#if ARM == 2
            uint own = 0;
            if ((mask & (1u << lane)) != 0)
                own = visit(groupIndex, 32u * word + lane, lane, records, directory);
#endif
            [loop] for (uint trip = 0; mask != 0 && trip < 4096u; ++trip) {
                uint bit = firstbitlow(mask);
#if ARM == 2
                uint value = WaveReadLaneAt(own, bit);
                mask &= mask - 1u;
#else
                uint value = visit(groupIndex, 32u * word + bit, lane, records, directory);
                mask ^= 1u << bit;
#endif
                check.x = (check.x ^ value) * 16777619u;
                check.y += (value ^ seed) * (count + 1u);
                ++count;
            }
        }
    }
    result.Store4((groupIndex * 32u + lane) * 16u, uint4(check, count, header));
}
