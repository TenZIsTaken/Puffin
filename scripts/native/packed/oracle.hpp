#pragma once

#include <algorithm>
#include <array>
#include <bit>
#include <cstdint>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

namespace packed {
using U = std::uint32_t;
using Words = std::vector<U>;
constexpr U lanes = 128, visits = 256, traceWords = lanes * visits * 16;
constexpr U prefix = 4, indexStride = 68, indexWords = lanes * indexStride;
constexpr U recordWords = 256 * 15 + 3, jobWords = lanes * 4;
constexpr U sentinel = 0xbad0cafeu;
static_assert(std::endian::native == std::endian::little);

inline void check(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}

struct Inputs {
    // Every SRV starts beyond a poison prefix and can end before its backing
    // allocation. Only the declared descriptor lengths enter the oracle.
    Words ids, records, jobs;

    explicit Inputs(U seed)
        : ids(indexWords + 2 * prefix, ~0u), records(recordWords + 2 * prefix, ~0u),
          jobs(jobWords + 2 * prefix, ~0u) {
        std::mt19937 rng(seed);
        const U odd = rng() | 1u;
        constexpr U stops[] = {1, 2, 3, 4, 5, 17, 127, 128, 254, 255, 256, 257, 0, ~0u};
        for (U lane = 0; lane < lanes; ++lane) {
            const U at = lane * indexStride + (lane & 3);
            const U row = prefix + lane * 4;
            jobs[row] = at * 4;
            jobs[row + 1] = lane & 12;
            // First 32 lanes cover every shift pair and both selection paths.
            // The next 32 include partial packed words and watchdog exits.
            jobs[row + 2] = lane < 32 ? 256 : lane < 64 ? stops[(lane - 32) % std::size(stops)]
                : lane < 96 ? 0 : rng() % 270;
            jobs[row + 3] = U(lane < 96 || lane % 5 != 0) | ((lane >> 3) & 2u);
            for (U i = 0; i < visits; ++i) {
                const U id = lane < 32 ? (i * odd + lane + seed) & 255u : rng() & 255u;
                auto& word = ids[prefix + at + i / 4];
                if (i % 4 == 0) word = 0;
                word |= id << ((i % 4) * 8);
            }
        }
        for (U i = 0; i < recordWords; ++i) {
            // All four flag patterns and nontrivial payloads at the truncated end.
            U bits = (rng() & ~3u) | (i & 3u);
            records[prefix + i] = bits == sentinel || bits == 0 ? bits ^ 0x80000000u : bits;
        }
        constexpr U special[] = {0, ~0u, 0x80000000u, 0x7fc00001u, 0xff800000u, 1u};
        std::copy(std::begin(special), std::end(special), records.begin() + prefix);
    }
};

struct View {
    std::string name;
    U idCount, recordCount;  // DWORDs, zero means a null SRV.
    bool mutate = false;
};

inline std::vector<View> views() {
    std::vector<View> all = {{"full", indexWords, recordWords}};
    // Last record, including every component boundary under all four shifts.
    for (U n = 0; n < 18; ++n)
        all.push_back({"record-tail-" + std::to_string(n), indexWords, 255 * 15 + n});
    for (U n : {1u, 63u, 64 * indexStride + 1})
        all.push_back({"index-tail-" + std::to_string(n), n, recordWords});
    all.push_back({"null-index", 0, recordWords});
    all.push_back({"null-record", indexWords, 0});
    all.push_back({"changed-byte", indexWords, recordWords, true});
    return all;
}

// Direct byte indexing and field sets, independent of either shader's
// extraction, addressing, branch scheduling and packed loop implementation.
inline Words reference(const Inputs& input, const View& view) {
    check(view.idCount <= indexWords && view.recordCount <= recordWords, "view length");
    const auto* bytes = reinterpret_cast<const unsigned char*>(input.ids.data() + prefix);
    Words expected(traceWords, sentinel);
    for (U lane = 0; lane < lanes; ++lane) {
        auto* job = input.jobs.data() + prefix + lane * 4;
        if (!(job[3] & 1)) continue;
        for (U step = 0; step < visits; ++step) {
            const U byte = job[0] + step;
            const U id = byte < view.idCount * 4 ? bytes[byte] : 0;
            const U base = job[1] / 4 + id * 15;
            auto read = [&](U f) {
                return base + f < view.recordCount ? input.records[prefix + base + f] : 0u;
            };
            auto* out = expected.data() + (lane * visits + step) * 16;
            out[0] = id;
            const U flags = read(14);
            out[15] = flags;
            if (job[3] & 2) {
                if (!(flags & 2)) {
                    for (U f = 0; f < 10; ++f) out[1 + f] = read(f);
                    out[14] = read(13);
                }
            } else {
                for (U f = 0; f < 3; ++f) out[1 + f] = read(f);
                if ((flags & 3) != 2) {
                    for (U f : {3u, 4u, 5u, 6u, 11u, 12u}) out[1 + f] = read(f);
                    if (flags & 1) out[8] = read(7);
                }
            }
            if (step + 1 == job[2]) break;
        }
    }
    return expected;
}

inline void checkCoverage(const Inputs& input, const Words& full) {
    std::array<U, 256> positions{};
    U shifts = 0, partial = 0, inactive = 0, watchdog = 0;
    for (U lane = 0; lane < lanes; ++lane) {
        auto* job = input.jobs.data() + prefix + lane * 4;
        if (lane < 32) {
            const U pair = ((job[0] & 15) >> 2) | job[1] | ((job[3] & 2) << 3);
            shifts |= 1u << pair;
        }
        const U active = !(job[3] & 1) ? 0 : job[2] == 0 ? visits : std::min(job[2], visits);
        if (!active) ++inactive;
        if (active % 4) partial |= 1u << (active % 4);
        if (active == visits && job[2] != visits) ++watchdog;
        for (U i = 0; i < visits; ++i) {
            const U id = full[(lane * visits + i) * 16];
            if (i < active) {
                check(id < 256, "expected a selected byte");
                positions[id] |= 1u << (i % 4);
            } else check(id == sentinel, "unexpected traversal beyond exit");
        }
    }
    check(shifts == ~0u && inactive && watchdog && partial == 14, "incomplete shift or tail coverage");
    for (U pos : positions) check(pos == 15, "byte position coverage");
}
} // namespace packed
