// Two implementations of the synthetic record traversal. The output of
// each visit is the unpacked index followed by the selected record fields.
// Bytes skipped by a branch or by an early exit keep the host sentinel.
ByteAddressBuffer indices : register(t0);
ByteAddressBuffer records : register(t1);
ByteAddressBuffer jobs : register(t2);
RWByteAddressBuffer trace : register(u0);

#if NATIVE
// The input is 15 DWORDs per record. Do not widen through gaps, into
// the next record, or across a conditional field selection.
void emitRecord(uint id, uint bias, bool second, uint dst)
{
    const uint base = id * 60u + bias;
    const uint flags = records.Load(base + 56);
    trace.Store(dst, id);
    trace.Store(dst + 60, flags);
    if (second)
    {
        if ((flags & 2u) == 0)
        {
            trace.Store4(dst + 4, records.Load4(base));
            trace.Store4(dst + 20, records.Load4(base + 16));
            trace.Store2(dst + 36, records.Load2(base + 32));
            trace.Store(dst + 56, records.Load(base + 52));
        }
    }
    else
    {
        trace.Store3(dst + 4, records.Load3(base));
        // A truncated flag reads zero. Keep the vector reads enabled in
        // that case so the fixture exercises partially present vectors.
        if ((flags & 3u) != 2u)
        {
            trace.Store4(dst + 16, records.Load4(base + 12));
            trace.Store2(dst + 48, records.Load2(base + 44));
            if (flags & 1u)
                trace.Store(dst + 32, records.Load(base + 28));
        }
    }
}
#else
uint scalarField(uint address, uint bias)
{
    return records.Load(min(address, 0x7fffffc0u - bias) + bias);
}

void emitScalar(uint id, uint bias, bool second, uint dst)
{
    uint off = id * 60u;
    uint flags = scalarField(off + 56, bias);
    trace.Store(dst, id);
    trace.Store(dst + 60, flags);
    [unroll]
    for (uint j = 0; j < 14; ++j)
    {
        bool take = second
            ? ((flags & 2u) == 0 && (j < 10 || j == 13))
            : (j < 3 || ((flags & 3u) != 2u && (j < 7 || j == 11 || j == 12))
                     || ((flags & 1u) != 0 && j == 7));
        if (take)
            trace.Store(dst + 4 + j * 4, scalarField(off + j * 4, bias));
    }
}
#endif

[numthreads(128, 1, 1)]
void main(uint lane : SV_GroupIndex)
{
    // Job = index byte origin, record byte bias, equality exit, mode bits.
    uint4 job = jobs.Load4(lane * 16);
    if ((job.w & 1u) == 0)
        return;
    bool second = (job.w & 2u) != 0;
    uint dst = lane * 256u * 64u;
#if NATIVE
    uint count = job.z == 0 ? 256u : min(256u, job.z);
    [loop]
    for (uint i = 0; i < count; i += 4)
    {
        uint packed = indices.Load(job.x + i);
        [unroll]
        for (uint k = 0; k < 4; ++k)
            if (i + k < count)
                emitRecord((packed >> (8 * k)) & 255u, job.y, second, dst + (i + k) * 64);
    }
#else
    uint i = 0;
    uint watchdog = 0;
    [loop]
    do
    {
        uint corrected = i + (asuint(asint(i) >> 31) >> 30);
        uint base = job.x & ~15u;
        uint bias = job.x & 15u;
        uint address = base + (corrected & ~3u);
        uint word = indices.Load(min(address, 0x7fffffc0u - bias) + bias);
        uint code = ((i - (corrected & 0x1ffffffcu)) << 3) | (8u << 16);
        uint width = (code >> 16) & 127u;
        uint mask = width >= 32 ? ~0u : ((1u << (width & 31u)) - 1u);
        uint id = (word >> (code & 31u)) & mask;
        emitScalar(id, job.y, second, dst + i * 64);
        ++i;
        ++watchdog;
    }
    while (i != job.z && watchdog < 256);
#endif
}
