// Fixed table bindings and four traversals as in mesh_bind/records.hlsl.
// A comes from that file unmodified. B carries a remaining-byte cursor.
// C decodes four records per source word, with constant shifts.
// TRACE retains the same twenty positions for every logical visit.
#if !defined(TRACE) || !defined(NATIVE)
#error Define TRACE and NATIVE to zero or one
#endif
cbuffer B : register(b0) { uint4 row[2]; }
ByteAddressBuffer first  : register(t0, space2);
ByteAddressBuffer second : register(t1, space2);
ByteAddressBuffer ids    : register(t2, space2);
RWByteAddressBuffer result : register(u0, space1);

uint term(uint slot, uint value)
{
    return (slot * 2u + 9u) * value;
}
uint pairTerm(uint slot, uint2 v)
{
    return term(slot, v.x) + term(slot + 1u, v.y);
}
uint quadTerm(uint slot, uint4 v)
{
    return pairTerm(slot, v.xy) + pairTerm(slot + 2u, v.zw);
}

uint visit(ByteAddressBuffer records, uint lane, uint k, uint i, uint id, uint bias)
{
    const bool brief = (k & 1u) != 0;
    const uint at = id * 60u + bias;
    const uint flags = records.Load(at + 56u);
    uint sum = term(0, id) + term(1, flags);
#if TRACE
    const uint outAt = 16u + ((lane * 4u + k) * 256u + i) * 80u;
    result.Store2(outAt, uint2(id, flags));
#endif
    if (brief)
    {
        [branch]
        if ((flags & 2u) == 0u)
        {
            uint4 a = records.Load4(at);
            uint4 b = records.Load4(at + 16u);
            uint2 c = records.Load2(at + 32u);
            uint d = records.Load(at + 52u);
            sum += quadTerm(2, a) + quadTerm(6, b) + pairTerm(10, c) + term(12, d);
#if TRACE
            result.Store4(outAt + 8u, a);
            result.Store4(outAt + 24u, b);
            result.Store2(outAt + 40u, c);
            result.Store(outAt + 48u, d);
#endif
        }
    }
    else
    {
        uint3 head = records.Load3(at);
        sum += pairTerm(2, head.xy) + term(4, head.z);
#if TRACE
        result.Store3(outAt + 8u, head);
#endif
        [unroll]
        for (uint path = 0; path < 2; ++path)
        {
            [branch]
            if ((flags & (1u << path)) != 0u)
            {
                uint4 a = records.Load4(at + 12u);
                uint2 b = records.Load2(at + 44u);
                const uint slot = 5u + path * 7u;
                sum += quadTerm(slot, a) + pairTerm(slot + 4u, b);
#if TRACE
                result.Store4(outAt + slot * 4u, a);
                result.Store2(outAt + (slot + 4u) * 4u, b);
#endif
                [branch]
                if ((flags & (4u << path)) != 0u)
                {
                    uint c = records.Load(at + 28u);
                    sum += term(slot + 6u, c);
#if TRACE
                    result.Store(outAt + (slot + 6u) * 4u, c);
#endif
                }
            }
        }
    }
    return sum;
}

uint traverse(ByteAddressBuffer records, ByteAddressBuffer source,
              uint lane, uint k, uint base, uint shifts, uint mode)
{
    const uint disp = k == 0 ? 24u : k == 1 ? 4u : k == 2 ? 64u : 44u;
    const uint bias = (shifts >> (k < 2 ? 26 : 28)) & 12u;
    const uint srcBias = (shifts >> 24) & 12u;
    uint stop = 8u;
    if (mode == 1)
        stop = ((lane * 7u + k * 13u) & 31u) + 1u;
    if (mode == 2)
        stop = lane < 64 ? 0u : (lane < 96 ? lane - 63u : 257u);
    uint score = 0x134df00du ^ (lane + 91u * k);
#if NATIVE
    // A 16-bit row, disp <= 64, i <= 255 and a shift <= 12 never
    // reach the address clamp. The descriptor can still be short/null.
    const uint start = base + disp + srcBias;
    const uint count = stop == 0u ? 256u : min(stop, 256u);
    [loop]
    for (uint groupStart = 0; groupStart < count; groupStart += 4u)
    {
        const uint packed = source.Load(start + groupStart);
        [unroll]
        for (uint part = 0; part < 4; ++part)
        {
            const uint at = groupStart + part;
            [branch]
            if (at < count)
            {
                const uint id = (packed >> (part * 8u)) & 255u;
                score = score * 16777619u + visit(records, lane, k, at, id, bias);
            }
        }
    }
#else
    // Both of the old counters start at zero and take every backedge.
    // Keep the equality and 256-trip cap on the same index, with the
    // watchdog's carry slot now holding the unconsumed high bytes.
    uint i = 0, pending = 0;
    [loop]
    do
    {
        [branch]
        if ((i & 3u) == 0u)
        {
            const uint address = base + (i & ~3u) + disp;
            pending = source.Load(min(address, 0x7fffffc0u - srcBias) + srcBias);
        }
        const uint id = pending & 255u;
        score = score * 16777619u + visit(records, lane, k, i, id, bias);
        pending >>= 8u;
        ++i;
    } while (i != stop && i < 256u);
#endif
    return score;
}

struct Vertex { float4 pos : SV_Position; };

[outputtopology("triangle")]
[numthreads(128, 1, 1)]
void main(uint local : SV_GroupIndex, uint3 group : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 tri[1])
{
    SetMeshOutputCounts(3, 1);
    if (local < 3)
        v[local].pos = float4(0, 0, 0, 1);
    if (local == 0)
        tri[0] = uint3(0, 1, 2);
    const uint lane = local + group.x * 128u;
    const uint zero = row[1].x;
    uint4 args = row[zero];
    const uint mode = args.z;
    if (mode != 0 && ((lane & 7u) == 7u))
        return;
    const uint sourceID = ((args.x + lane * args.w) & args.y);
    const uint base = sourceID * 912u;
    const uint shifts = row[1u + zero].y;
    uint4 outWords;
    outWords.x = traverse(second, ids, lane, 0, base, shifts, mode);
    outWords.y = traverse(second, ids, lane, 1, base, shifts, mode);
    outWords.z = traverse(first, ids, lane, 2, base, shifts, mode);
    outWords.w = traverse(first, ids, lane, 3, base, shifts, mode);
#if !TRACE
    result.Store4(16u + lane * 16u, outWords);
#endif
}
