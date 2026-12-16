#pragma once
#include "../select-raw/context.hpp"
#include <algorithm>
#include <bit>
#include <set>

namespace mesh_bind {
using namespace select_raw;
using Words = std::vector<U>;
using Triple = std::array<U, 3>;
constexpr U lanes = 128, rows = 2048, arms = 3, timedGroups = 48, batch = 4;
constexpr U padding = 4, sentinel = 0xbad0cafe, traceWords = lanes * 4 * 256 * 20;
constexpr Triple sizeWords = {256 * 15 + 3, 256 * 15 + 3, rows * 228};
static_assert(std::endian::native == std::endian::little);

inline std::span<const unsigned char> bytes(const Words& w) {
    return {reinterpret_cast<const unsigned char*>(w.data()), w.size() * sizeof(U)};
}

struct Inputs {
    std::array<Words, 3> buffers;

    Inputs() {
        // A second legal 16-byte aligned view of each allocation starts
        // four words later. Both have room for the complete declared range.
        for (U k = 0; k < 3; ++k) {
            auto& v = buffers[k];
            v.resize(sizeWords[k] + 3 * padding, 0xdecafbad);
            for (U i = 0; i < sizeWords[k] + padding; ++i) {
                U x = (k + 1) * 0x41c64e6du + i;
                x ^= x >> 16;
                x *= 0x7feb352du;
                x ^= x >> 15;
                x *= 0x846ca68bu;
                x ^= x >> 16;
                v[i + padding] = x;
            }
        }
        constexpr U special[] = {0, ~0u, 0x80000000u, 0x7fc00001u, 0xff800000u, 1u};
        std::copy(std::begin(special), std::end(special), buffers[0].begin() + padding);
        // The first 128 rows include a byte permutation. Every 256-byte
        // sequence within a row contains every index once at any origin.
        auto* ids = reinterpret_cast<unsigned char*>(buffers[2].data() + padding);
        for (U row = 0; row < lanes; ++row)
            for (U j = 0; j < 912; ++j)
                ids[row * 912 + j] = static_cast<unsigned char>(j * 151 + row * 73);
    }
};

struct Job {
    U mode = 0, shifts = 0, groupCount = 1;
    U origin = 0, mask = rows - 1, stride = 1;
    Triple order{0, 1, 2};
    Triple starts{padding, padding, padding};
    Triple sizes = sizeWords; // Zero creates a shaped null.
    bool trace = false;

    U words() const { return 2 * padding + (trace ? traceWords : groupCount * lanes * 4); }
    std::array<U, 12> constants(Triple slots) const {
        require(shifts < 64 && mask < 65536 && origin < 65536 && groupCount &&
                groupCount <= timedGroups && (!trace || groupCount == 1), "root parameters");
        U packed = 0;
        for (U k = 0; k < 3; ++k)
            packed |= ((shifts >> (k * 2)) & 3) << (30 - k * 2);
        return {origin, mask, mode, stride, 0, packed, slots[0], slots[1], slots[2], 0, 0, 0};
    }
};

constexpr U firstTrace = 64, traces = 11, firstTimed = firstTrace + traces;
constexpr U jobs = firstTimed + batch * 2;

inline Job makeJob(U index) {
    require(index < jobs, "job number");
    Job j;
    if (index < firstTrace) {
        j.mode = index % 2;
        j.shifts = index;
        j.origin = index * 19;
        return j;
    }
    if (index < firstTimed) {
        j.trace = true;
        j.mode = 2;
        j.shifts = 57; // 4, 8, 12
        switch (index - firstTrace) {
        case 0: break;
        case 1: std::swap(j.order[0], j.order[1]); break;
        case 2: j.shifts ^= 1; break;
        case 3: j.shifts ^= 4; break;
        case 4: j.shifts ^= 16; break;
        case 5: j.starts[2] += padding; break;
        case 6: j.sizes = {255 * 15 + 3, 255 * 15 + 8, 915}; break;
        case 7: j.sizes[0] = 0; break;
        case 8: j.sizes[1] = 0; break;
        case 9: j.sizes[2] = 0; break;
        case 10: j.mask = j.origin = 65535; j.stride = 0; break;
        default: throw std::runtime_error("trace number");
        }
        return j;
    }
    const U n = index - firstTimed;
    j.mode = n / batch;
    j.shifts = (n * 17 + 57) & 63;
    j.groupCount = timedGroups;
    j.origin = 256 + 79 * n;
    j.stride = j.mode ? 37 : 1;
    for (U k = 0; k < 3; ++k)
        j.starts[k] += padding * ((n >> k) & 1);
    return j;
}

struct Coverage {
    std::array<std::array<U, 256>, 4> positions{};
    std::array<U, 4> slots{};
    U lanesSkipped = 0, watchdog = 0, partial = 0, outOfView = 0;
    void check() const {
        require(lanesSkipped && watchdog && partial == 14 && outOfView, "lane/exit/tail coverage");
        for (U k = 0; k < 4; ++k) {
            require(slots[k] == ((k % 2) ? 0x1fffu : 0x7ffffu), "missing field");
            for (auto m : positions[k]) require(m == 15, "missing byte position");
        }
    }
};

// Interpret each record using byte indexing, logical fields and direct
// traversal limits. No shifts extracted from the packed root word here.
inline Words expected(const Inputs& in, const Job& j, Coverage& coverage) {
    Words result(j.words(), sentinel);
    for (U k = 0; k < 3; ++k) {
        const auto& buffer = in.buffers.at(j.order[k]);
        require(j.starts[k] % padding == 0 && j.starts[k] + j.sizes[k] <= buffer.size(), "view extent");
    }
    constexpr U displacements[] = {24, 4, 64, 44};
    const auto* ids = reinterpret_cast<const unsigned char*>(in.buffers[2].data() + j.starts[2]);
    for (U lane = 0; lane < lanes * j.groupCount; ++lane) {
        if (j.mode != 0 && lane % 8 == 7) {
            ++coverage.lanesSkipped;
            continue;
        }
        const U row = (j.origin + lane * j.stride) & j.mask;
        for (U k = 0; k < 4; ++k) {
            const U view = k / 2 == 0 ? 1 : 0;
            const U bias = (j.shifts >> (view * 2)) & 3;
            const U firstByte = row * 912 + displacements[k] + (j.shifts >> 4) * 4;
            const U visits = j.mode == 0 ? 8 : j.mode == 1 ? (lane * 7 + k * 13) % 32 + 1
                : lane < 64 || lane >= 96 ? 256 : lane - 63;
            if (visits == 256) ++coverage.watchdog;
            if (visits % 4) coverage.partial |= 1u << (visits % 4);
            U score = 0x134df00du ^ (lane + 91u * k);
            for (U i = 0; i < visits; ++i) {
                const U address = firstByte + i;
                const U id = address < j.sizes[2] * 4 ? ids[address] : 0;
                if (address >= j.sizes[2] * 4) ++coverage.outOfView;
                const U base = id * 15 + bias;
                U sum = 0;
                auto save = [&](U at, U value) {
                    sum += (2 * at + 9) * value;
                    if (j.trace) {
                        coverage.slots[k] |= 1u << at;
                        result.at(padding + ((lane * 4 + k) * 256 + i) * 20 + at) = value;
                    }
                };
                auto field = [&](U at, U f) {
                    const U pos = base + f;
                    const U x = pos < j.sizes[view] ? in.buffers[j.order[view]][j.starts[view] + pos] : 0;
                    if (pos >= j.sizes[view]) ++coverage.outOfView;
                    save(at, x);
                    return x;
                };
                if (j.trace && lane < 64 && address < j.sizes[2] * 4)
                    coverage.positions[k][id] |= 1u << (i % 4);
                save(0, id);
                const U flags = field(1, 14);
                if (k % 2 == 1) {
                    if (!(flags & 2)) {
                        for (U f = 0; f < 10; ++f) field(f + 2, f);
                        field(12, 13);
                    }
                } else {
                    for (U f = 0; f < 3; ++f) field(f + 2, f);
                    for (U p = 0; p < 2; ++p) {
                        if (!(flags & (1u << p))) continue;
                        U dst = 5 + p * 7;
                        for (U f : {3u, 4u, 5u, 6u, 11u, 12u}) field(dst++, f);
                        if (flags & (4u << p)) field(dst, 7);
                    }
                }
                score = score * 16777619u + sum;
            }
            if (!j.trace) result[padding + lane * 4 + k] = score;
        }
    }
    return result;
}

inline std::array<Words, jobs> preflight(const Inputs& in) {
    std::array<Words, jobs> answers;
    for (U i = 0; i < 3; ++i)
        std::cout << "input=" << i << " sha256=" << digest(bytes(in.buffers[i])) << "\n";
    Coverage coverage{};
    std::set<std::string> unique;
    for (U n = 0; n < jobs; ++n) {
        const Job j = makeJob(n);
        const auto root = j.constants({1, 4, 7});
        for (U k = 0; k < 3; ++k)
            require(((root[5] >> (30 - 2 * k)) & 3) == ((j.shifts >> (2 * k)) & 3), "shift order");
        auto& answer = answers[n];
        answer = expected(in, j, coverage);
        const std::string sha = digest(bytes(answer));
        if (n != firstTrace + 10) require(unique.insert(sha).second, "unchanged control");
        else require(answer == answers[n - 1], "end-of-buffer and null differ");
        std::cout << "oracle=" << n << " words=" << j.words() << " sha256=" << sha << "\n";
        if (n > firstTrace && n < firstTrace + 10) {
            const U variant = n - firstTrace;
            const U wanted = variant == 2 || variant == 7 ? 12u : variant == 3 || variant == 8 ? 3u : 15u;
            U changed = 0;
            for (U lane = 0; lane < lanes; ++lane)
                for (U k = 0; k < 4; ++k) {
                    const U first = padding + (lane * 4 + k) * 256 * 20;
                    if (std::memcmp(&answer[first], &answers[firstTrace][first], 256 * 20 * sizeof(U)))
                        changed |= 1u << k;
                }
            require(changed == wanted, "mutation or dependent loop domain");
        }
    }
    coverage.check();
    std::cout << "coverage=all cases=" << jobs << " traces=" << traces << " shifts=64\n";
    return answers;
}
} // namespace mesh_bind
