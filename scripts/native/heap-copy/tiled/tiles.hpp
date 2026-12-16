#pragma once
// Included after the checked frozen fixture. Rank 0 always means output.

namespace sparse_copy {
enum class Trial : U { Scalar, Mixed, Vector, Packed };
constexpr Trial trials[] = {Trial::Scalar, Trial::Mixed, Trial::Vector, Trial::Packed};
constexpr char label(Trial t) { return "BDEF"[U(t)]; }
constexpr U max_entries = entry_pitch / sizeof(Entry);
static_assert(max_entries == 2048);

struct Layout {
    U tiny{}, bulk{};
    U count() const { return tiny + bulk; }
    U stripes() const { return (tiny + 3) / 4; }
    U groups() const { return stripes() + 4 * bulk; }
};

// F writes each entry exactly once. No rank map or per-source vectors,
// no per-tile descriptor expansion. The entire two-pass walk and table
// publication are inside the measured recording interval.
template<class Emit> Layout pack(const Batch& batch, Emit emit) {
    U tiny = 0;
    for (Row r : batch.canonical) tiny += U(r.size <= limit);
    U next = tiny, small_at = 0;
    for (Row r : batch.canonical) {
        const bool is_tiny = r.size <= limit;
        for (U used = 0; used < r.size; ) {
            const U bytes = std::min(16384u, r.size - used);
            const U index = is_tiny ? small_at++ : next++;
            check(index < max_entries, "packed table overflow");
            emit(index, Entry{r.offset + used, r.at + used, bytes / 4, r.src});
            used += bytes;
        }
    }
    Layout layout{tiny, next - tiny};
    check(small_at == tiny && next <= max_entries && layout.groups() &&
          layout.groups() <= 65535, "packed dispatch range");
    return layout;
}

struct Table {
    std::array<Entry, max_entries> entries{};
    Layout layout;
    explicit Table(const Batch& batch) {
        layout = pack(batch, [&](U i, Entry row) { entries[i] = row; });
    }
};

struct Projection {
    N groups{}, vectors{}, unaligned_vectors{}, scalar_words{}, short_tails{}, vacant_tiles{};
    N payload() const { return 16 * vectors + 4 * scalar_words; }
};

// Expand the shader's 32-thread stripes, 128-thread vector loops and
// independent scalar tails into a *different* CPU representation. Every
// path must account for every covered DWORD exactly once. Finally compare
// all interval labels, including holes, with the raw chronological rows.
inline void local_check(Projection& stats, Entry e, U base, U n, bool tiny, U passes) {
    check(n && base <= e.words && n <= e.words - base, "invalid tile");
    if (tiny) {
        check(!base && n <= 64, "small record overflow");
        stats.scalar_words += n;
        return;
    }
    const U wide = n / 4;
    check(wide <= 128 * passes && n - 4 * wide <= 3, "thread coverage");
    stats.vectors += wide;
    if ((e.at | e.offset) & 15) stats.unaligned_vectors += wide;
    stats.scalar_words += n % 4;
    stats.short_tails += U(n % 4 != 0);
}

inline void prove_vector(const Batch& batch, Projection& stats) {
    Packet projected = packet(batch, Arm::Scatter);
    certify(batch, projected, Arm::Scatter);
    for (const Group& g : projected.groups) {
        stats.groups += g.entries.size();
        for (Entry e : g.entries)
            local_check(stats, e, 0, e.words, e.words <= 64, 8);
    }
}

inline void prove_packed(const Batch& batch, const Table& table, Projection& stats) {
    const auto l = table.layout;
    check(l.tiny <= max_entries && l.bulk <= max_entries - l.tiny && l.count() &&
          l.groups() <= 65535, "invalid packed layout");
    Packet decoded;
    std::array<U, 5> ids{};
    std::array<U, max_entries> accounted{};
    auto put = [&](U index, U start, U count, bool tiny) {
        const Entry e = table.entries[index];
        const U rank = e.reserved;
        check(rank && rank < batch.extent.size() && !((e.offset | e.at) & 3) &&
              e.words && e.words <= 4096 && N(e.at) + 4 * e.words <= destination_size &&
              N(e.offset) + 4 * e.words <= batch.extent[rank], "packed address");
        check(accounted[index] == start, "noncontiguous local coverage");
        local_check(stats, e, start, count, tiny, 2);
        accounted[index] += count;
        if (!ids[rank]) {
            decoded.groups.push_back({rank, {}});
            ids[rank] = U(decoded.groups.size());
        }
        decoded.groups[ids[rank] - 1].entries.push_back({e.offset + 4 * start, e.at + 4 * start, count, 0});
    };
    for (U g = 0; g < l.groups(); ++g) {
        ++stats.groups;
        if (g < l.stripes()) {
            for (U j = 0; j < 4; ++j) {
                const U index = 4 * g + j;
                if (index < l.tiny) put(index, 0, table.entries[index].words, true);
            }
        } else {
            const U tile = g - l.stripes();
            const U index = l.tiny + tile / 4, start = (tile % 4) * 1024;
            const U n = table.entries[index].words;
            if (start < n) put(index, start, std::min(n - start, 1024u), false);
            else ++stats.vacant_tiles;
        }
    }
    for (U i = 0; i < l.count(); ++i)
        check(accounted[i] && accounted[i] == table.entries[i].words, "incomplete record");
    certify(batch, decoded, Arm::Scatter);
}

inline void tile_controls() {
    // All 4-byte alignments modulo 16, every tail and both sides of the
    // one-warp, small, loop, tile and descriptor boundaries.
    for (U src = 0; src < 16; src += 4) {
        for (U dst = 0; dst < 16; dst += 4) {
            for (U length : {1u,2u,3u,4u,31u,32u,33u,63u,64u,65u,511u,512u,513u,
                             1023u,1024u,1025u,4095u,4096u,4097u}) {
                Batch b;
                b.extent[4] = src + length * 4;
                b.raw = {{4, dst, src, length * 4}};
                b.canonical = resolve(b.raw);
                Projection e, f;
                prove_vector(b, e);
                prove_packed(b, Table(b), f);
                check(e.payload() == length * 4 && f.payload() == e.payload(), "tail control");
            }
        }
    }
    Batch b;
    b.extent = {0, 65536, 65536, 65536, 65536};
    b.raw = {{1,4,8,37000}, {3,16,4,260}, {2,24,8,12}, {4,24000,0,240}, {1,24008,32000,16}};
    b.canonical = resolve(b.raw);
    Projection p;
    const Table good(b);
    prove_packed(b, good, p);
    auto corrupt = [&](auto change) {
        Table altered = good;
        change(altered);
        rejects([&] {
            Projection ignored;
            prove_packed(b, altered, ignored);
        });
    };
    corrupt([](Table& t) { t.entries[0].reserved = 0; });
    corrupt([](Table& t) { t.entries[0].reserved = 5; });
    corrupt([](Table& t) { t.entries[0].offset ^= 4; });
    corrupt([](Table& t) { t.entries[0].at |= 2; });
    corrupt([](Table& t) { t.entries[1] = t.entries[0]; });
    corrupt([](Table& t) { t.entries[0].words = 65; });
    corrupt([](Table& t) { t.entries[t.layout.tiny].words = 4097; });
    corrupt([](Table& t) { --t.layout.bulk; });
    corrupt([](Table& t) { t.layout.bulk = UINT32_MAX; });
}
} // namespace sparse_copy
