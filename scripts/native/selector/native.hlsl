// A separately optimized fixed lookup specialization. The values come
// only from evaluating the original private scalar ladders on the CPU.
#include "selector_values.hlsli"

ByteAddressBuffer records : register(t0, space1);
RWByteAddressBuffer results : register(u0, space1);

#ifdef PAIRED
uint2 lookup(uint raw, uint gate, uint previous, uint auxiliary)
{
    uint k = raw & 31u;
    uint selected = values[k];
    // All labels except 26,27,30,31 bypass the final auxiliary write.
    // Express the residual as a range union rather than deriving it
    // from the optimizer's predicate. Disabled carries have priority.
    bool tail = (k >= 26u && k < 28u) || k >= 30u;
    uint payload = k == 27u ? selected : 0u;
    return uint2(gate && tail ? payload : auxiliary, gate ? selected : previous);
}

uint4 evaluate(uint2 raw, uint gates, uint2 previous, uint2 auxiliary)
{
    uint2 a = lookup(raw.x, gates & 1u, previous.x, auxiliary.x);
    uint2 b = lookup(raw.y, gates & 2u, previous.y, auxiliary.y);
    return uint4(a.x,b.x,a.y,b.y);
}
#endif

[WaveSize(32)]
[numthreads(64,1,1)]
void main(uint3 tid : SV_DispatchThreadID)
{
#ifdef PAIRED
    uint p = tid.x*48u;
    uint4 first = records.Load4(p);
    if ((first.z >> 31u) != 0u)
        return;
    // Disabled arbitrary carried keys do not participate in addressing.
    uint2 raw = records.Load2(p+16u);
    uint4 carries = records.Load4(p+32u);
    uint q = tid.x*32u;
    results.Store4(q, evaluate(first.xy, first.z, 0u, 0u));
    results.Store4(q+16u, evaluate(raw, first.w, carries.xy, carries.zw));
#else
    uint p = tid.x*4u;
    results.Store(p, values[records.Load(p) & 31u]);
#endif
}
