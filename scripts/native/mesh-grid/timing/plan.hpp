// Fixed matched workloads and their CPU command-stream oracle. Only the
// two original eight-DWORD b0 records feed publication. The oracle alone
// reads the four-row images in grouped.hpp.
#pragma once
#include "../grouped.hpp"

namespace timing {
using namespace grid;
using Row = std::array<U, 8>;
using Block = std::array<U, 32>;
using Archive = std::array<Sample, cases>;
constexpr U packets = 96, profiles = 3, biases = 4, jobs = profiles * biases;
constexpr U controls = 6, passes = 2 * controls;
constexpr const char* names[] = {"direct", "again", "cached", "wide", "group", "burst"};
constexpr const char* workloads[] = {"plain", "mixed", "short"};
enum Arm : U { Direct, Again, Cached, Wide, Group, Burst };
enum State : U { Narrow, Padded, Lifted };
constexpr U viewWidth = 8, startPixel = 0, runPixel = 2, endPixel = 4;
using Image = std::array<U, viewWidth>;
static_assert(sizeof(Row) == 32 && sizeof(Block) == 128 && sizeof(Image) == 32);
static_assert(std::size(selections) == 12 && std::size(names) == controls);

// Each six-sweep block balances both slot and immediate predecessor at
// every (profile, bias). The next block reverses order within a row.
inline Arm order(U job, U pass, U slot) {
    constexpr U offsets[] = {0, 1, 5, 2, 4, 3};
    return Arm((job + pass + offsets[(pass / controls) & 1 ? controls - 1 - slot : slot]) % controls);
}

struct Packet {
    const Row* source[4];
    U rows;
};

// Inspect this symbol in the optimized listing. The call is in both
// grouped loops, including partial packets. Inactive lanes are defined.
extern "C" __declspec(noinline) void pack_grid32(U* dest, const Row* const* src) {
    std::memcpy(dest,      src[0]->data(), sizeof(Row));
    std::memcpy(dest + 8,  src[1]->data(), sizeof(Row));
    std::memcpy(dest + 16, src[2]->data(), sizeof(Row));
    std::memcpy(dest + 24, src[3]->data(), sizeof(Row));
}

struct Counts {
    U calls{}, setters{}, words{}, switches{}, gathered{};
    bool operator==(const Counts&) const = default;
};

// Original projected positions are integer in the 256x256 viewport.
// Their 1x1 projection is exact on the 1/256-pixel raster grid. Require
// its sole center to be strictly interior for every live triangle.
inline void center(const Sample& s) {
    const auto& geom = s.input[2];
    const auto& root = s.input[rootView];
    const U first = s.index + 4 * groups + 3;
    U covered = 0;
    for (U g = 0; g < groups; ++g) {
        const U n = counts[s.index][g][1];
        for (U i = 0; i < n; ++i) {
            const U tri = geom.at(first + 128 * g + i);
            Point p[3]{};
            for (U k = 0; k < 3; ++k) {
                const U v = (tri >> (7 * k)) & 127;
                const U j = (geom.at(first + 768 + v / 2) >> (16 * (v % 2))) & 65535;
                p[k] = {16 + int(root.at(65 + 3*j) >> 16), 240 - int(root.at(64 + 3*j) & 255)};
            }
            if (counts[s.index][g][0] < 3) {
                require(p[0] == p[1] || p[1] == p[2] || p[2] == p[0], "unexpected degeneracy");
                continue;
            }
            const auto edge = [](Point a, Point b) {
                return (b.x - a.x) * (128 - a.y) - (b.y - a.y) * (128 - a.x);
            };
            const int a = edge(p[0], p[1]), b = edge(p[1], p[2]), c = edge(p[2], p[0]);
            require((a > 0 && b > 0 && c > 0) || (a < 0 && b < 0 && c < 0), "tiny center");
            ++covered;
        }
    }
    require(covered == s.nondegenerate, "tiny center coverage");
}

struct Job {
    U index, kind, bias, heap;
    const Row* seed;
    std::array<Packet, packets> entries{};
    std::array<const GroupCase*, packets> proof{};
    U rows{}, changes{}, triangles{}, active{}, terminal{}, terminalActive{};
    Image image{};

    Job(U i, const Archive& archive, const std::vector<GroupCase>& inputs)
        : index(i), kind(i / biases), bias(i % biases), heap(bias + (kind ? biases : 0)),
          seed(&archive.at(bias).b0) {
        require(i < jobs, "invalid workload");
        bool prior = false;
        for (U p = 0; p < packets; ++p) {
            const U selection = kind == 0 ? 0 : kind == 1 ? 1 + p % 8 : 9 + p % 3;
            const auto spec = selections[selection];
            proof[p] = &inputs.at(bias * 12 + selection);
            auto& entry = entries[p];
            entry.rows = spec.rows;
            require(proof[p]->rows == entry.rows && spec.redirect == (kind != 0), "plan shape");
            for (U j = 0; j < 4; ++j) {
                const bool typed = (spec.mask & (1u << j)) != 0;
                entry.source[j] = &archive.at(bias + (typed ? biases : 0)).b0;
                if (j < entry.rows) {
                    changes += U(prior != typed);
                    prior = typed;
                }
            }
            rows += entry.rows;
            triangles += proof[p]->triangles;
            active += proof[p]->nondegenerate;
        }
        // Every stream ends in the typed path. For the redirected streams
        // this also distinguishes stale narrow constants in the last draw.
        require(prior && rows == packets * (kind == 2 ? 2u : 4u), "terminal selection");
        terminal = kind ? groups * counts[bias][3][1] : archive.at(bias).triangles;
        terminalActive = kind ? terminal : archive.at(bias).nondegenerate;
        require(active && active < (1u << 24) && terminalActive <= 512, "count precision");
        image[startPixel] = std::bit_cast<U>(float(archive.at(bias).nondegenerate));
        image[runPixel] = std::bit_cast<U>(float(active));
        image[endPixel] = std::bit_cast<U>(float(terminalActive));
    }

    Counts costs(Arm arm) const {
        // Terminal follows each stream without a b0 write. The initial
        // common seed dispatch is outside both measurement clocks.
        switch (arm) {
        case Cached: return {rows + 1, changes, changes * 8, 0, 0};
        case Wide:   return {rows + 1, rows + 2, rows * 8 + 32, 2, 0};
        case Group:  return {packets + 1, packets + 1, packets * 32 + 8, 2, packets * 32};
        case Burst:  return {packets + 1, 2 * packets, packets * 40, 2 * packets, packets * 32};
        default:     return {rows + 1, rows, rows * 8, 0, 0};
        }
    }
};

// Same code path for a command oracle and D3D12. Freshly pack all four
// records for each grouped call; nothing is pre-flattened in Job.
template<class Sink>
inline void emit(Sink& out, const Job& job, Arm arm) {
    const auto restore = [&](const Packet& p) {
        out.bind(Narrow);
        out.set(0, 8, p.source[p.rows - 1]->data());
    };
    if (arm == Group || arm == Burst) {
        if (arm == Group) out.bind(Lifted);
        for (const auto& p : job.entries) {
            if (arm == Burst) out.bind(Lifted);
            Block block;
            pack_grid32(block.data(), p.source);
            out.set(0, 32, block.data());
            out.dispatch(p.rows);
            if (arm == Burst) restore(p);
        }
        if (arm == Group) restore(job.entries.back());
    } else if (arm == Cached) {
        Row last = *job.seed;
        for (const auto& p : job.entries) {
            for (U y = 0; y < p.rows; ++y) {
                const auto& row = *p.source[y];
                if (row != last) {
                    out.set(0, 8, row.data());
                    last = row;
                }
                out.dispatch(1);
            }
        }
    } else {
        if (arm == Wide) {
            constexpr std::array<U, 24> empty{};
            out.bind(Padded);
            out.set(8, 24, empty.data());
        }
        for (const auto& p : job.entries) {
            for (U y = 0; y < p.rows; ++y) {
                out.set(0, 8, p.source[y]->data());
                out.dispatch(1);
            }
        }
        if (arm == Wide) restore(job.entries.back());
    }
    out.terminal();
}

// Track the root state, including undefined words on every signature
// change. Compare against the independently authenticated 32-word arrays.
struct Trace {
    const Job& job;
    Counts countsNow{};
    State state = Narrow;
    Block words{};
    U defined = 8, packet = 0, row = 0;
    explicit Trace(const Job& j) : job(j) {
        std::copy(j.seed->begin(), j.seed->end(), words.begin());
    }
    void bind(State next) {
        require(state != next, "redundant bind");
        state = next;
        defined = 0;
        ++countsNow.switches;
    }
    void set(U at, U count, const U* src) {
        require((at == 0 && count == 8 && state != Lifted) ||
                (at == 0 && count == 32 && state == Lifted) ||
                (at == 8 && count == 24 && state == Padded && !defined), "invalid update");
        std::copy_n(src, count, words.begin() + at);
        if (at || defined < 32) defined = count == 8 && defined == 8 ? 8 : defined + count;
        ++countsNow.setters;
        countsNow.words += count;
        if (count == 32) countsNow.gathered += count;
    }
    void dispatch(U y) {
        require(defined == (state == Narrow ? 8u : 32u) && packet < packets, "uninitialized root");
        const auto& want = *job.proof.at(packet);
        if (state == Lifted) {
            require(!row && y == want.rows && words == want.records, "group row, tail or dispatch");
            ++packet;
        } else {
            require(y == 1 && std::equal(words.begin(), words.begin() + 8,
                    want.records.begin() + row * 8), "ordinary row or dispatch");
            if (++row == want.rows) { ++packet; row = 0; }
        }
        ++countsNow.calls;
    }
    void terminal() {
        const auto& want = *job.proof.back();
        require(state == Narrow && packet == packets && !row && defined == 8 &&
                std::equal(words.begin(), words.begin() + 8, want.records.begin() + (want.rows - 1) * 8),
                "missing terminal restore");
        ++countsNow.calls;
    }
};

template<class Test> inline void reject(Test test) {
    try { test(); } catch (const std::runtime_error&) { return; }
    throw std::runtime_error("negative control was accepted");
}

inline void audit(const Job& job) {
    for (U arm = 0; arm < controls; ++arm) {
        Trace trace(job);
        emit(trace, job, Arm(arm));
        require(trace.countsNow == job.costs(Arm(arm)), "command totals differ");
    }
    if (job.kind != 2) return;
    require(job.entries.front().rows == 1, "partial negative fixture");
    for (U i : {3u, 31u}) {
        Trace trace(job);
        trace.bind(Lifted);
        auto data = job.proof.front()->records;
        data[i] ^= 1;
        trace.set(0, 32, data.data());
        reject([&] { trace.dispatch(1); });
    }
    Trace trace(job);
    trace.bind(Lifted);
    trace.set(0, 32, job.proof.front()->records.data());
    reject([&] { trace.dispatch(4); });
    Trace complete(job);
    emit(complete, job, Group);
    complete.words[3] ^= 1u << 28;
    reject([&] { complete.terminal(); });
    complete.bind(Lifted);
    reject([&] { complete.terminal(); });
}

inline void checkGather() {
    // Distinguish every lane even though only one word differs between
    // the two admitted records. Exercise aliasing and permutations.
    std::array<Row, 4> src{};
    for (U row = 0; row < 4; ++row)
        for (U j = 0; j < 8; ++j) src[row][j] = 0xded00000u + row * 8 + j;
    for (U pattern = 0; pattern < 256; ++pattern) {
        const Row* table[4]{};
        for (U r = 0; r < 4; ++r) table[r] = &src[(pattern >> (r * 2)) & 3];
        Block dest{};
        pack_grid32(dest.data(), table);
        for (U j = 0; j < 32; ++j)
            require(dest[j] == 0xded00000u + ((pattern >> ((j / 8) * 2)) & 3) * 8 + j % 8,
                    "gather lane");
    }
}
} // namespace timing
