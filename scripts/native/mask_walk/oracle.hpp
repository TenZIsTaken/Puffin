#pragma once
#include "../select-raw/context.hpp"
#include <algorithm>
#include <bit>

namespace mask_walk {
using namespace select_raw;
using Words = std::vector<U>;
constexpr U lanes = 32, arms = 3, jobs = 32, firstTimed = 24, batch = 4;
constexpr U side = 16, groups = side * side, depth = 9, ids = (depth - 1) * lanes;
constexpr U guard = 4, poison = 0xbad0cafe, traceGroups = 8, fields = 28;
constexpr U recordWords = 512 * 34, directoryWords = ids * 128;
constexpr U traceSize = 2 * guard + traceGroups * (lanes * 4 + ids * fields);
constexpr U summarySize = 2 * guard + groups * lanes * 4;
using Traces = std::array<Words, jobs>;
static_assert(std::endian::native == std::endian::little);

inline std::span<const unsigned char> bytes(const Words& w) {
    return {reinterpret_cast<const unsigned char*>(w.data()), w.size() * sizeof(U)};
}
inline U scramble(U x) {
    x = (x ^ (x >> 16)) * 0x7feb352du;
    x = (x ^ (x >> 15)) * 0x846ca68bu;
    return x ^ (x >> 16);
}
inline U start(U size, U bias) { return guard + (size + 12) * bias; }

// The bases are aligned. Each duplicate has the same logical bytes at a
// different byte bias, with nonzero poison around its actual view.
struct Inputs {
    Words records, directory, mapping;
    std::array<Words, 3> masks;
    Inputs() : records(4 * (recordWords + 12), 0x451cbadc),
               directory(4 * (directoryWords + 12), 0x4600cafe), mapping(128, 0) {
        for (U bias = 0; bias < 4; ++bias) {
            auto* dst = records.data() + start(recordWords, bias) + bias;
            for (U i = 0; i < recordWords; ++i)
                dst[i] = 0x3f000000u | (scramble(i + 1) & 0x7fffffu);
            dst = directory.data() + start(directoryWords, bias) + bias;
            for (U i = 0; i < directoryWords; ++i)
                dst[i] = 0x3f000000u | (scramble(i ^ 0xc3b2a153u) & 0x7fffffu);
            for (U i = 0; i < ids; ++i) {
                const U key = i % 19 == 3 ? 511u : i % 13 == 1 ? 7u :
                              i % 13 == 2 ? 19u : (i * 73 + 17) % 511;
                dst[i * 128 + 21] = 0x3f000000u | (i % 17 == 0 ? 511u : i);
                dst[i * 128 + 4] = 0x3f000000u | (key << 9) | i;
            }
        }
        for (U b = 0; b < 2; ++b) {
            U* table = mapping.data() + b * 64;
            table[36] = 7;
            table[37] = 401;
            table[40] = b ? 7u : 19u;
            table[41] = 433;
        }
        for (U variant = 0; variant < masks.size(); ++variant) {
            auto& m = masks[variant];
            m.assign(depth * groups * 4, 0xadc53769);
            for (U g = 0; g < groups; ++g) {
                const U lo = variant == 1 ? g % 7 : g % 5;
                const U hi = lo + (variant == 1 ? 1u : 3u);
                m[4 * g] = lo | (hi << 16);
                for (U w = 0; w < depth - 1; ++w) {
                    const U x = scramble(0x87889443u + w * groups + g);
                    const U single = 1u << (x & 31);
                    m[4 * ((w + 1) * groups + g)] = variant == 1
                        ? single | (g % 3 ? 0u : (1u << ((x >> 8) & 31)))
                        : x | (x >> 13);
                }
            }
        }
        auto& edge = masks[0];
        constexpr U headers[traceGroups] = {7u << 16, 0x00010005u, ~0u, 0x00070007u,
                                          0, 0, 0x00030002u, 0x00070000u};
        for (U i = 0; i < traceGroups; ++i) edge[4 * i] = headers[i];
        for (U z = 1; z < depth; ++z) {
            auto* row = edge.data() + 4 * z * groups;
            row[0] = ~0u;
            row[12] = 1u << 31;
            row[16] = 0;
            row[20] = 1;
            row[28] = 0x80000001u;
        }
    }
};

struct Job {
    U index, domain, salt, rb, db, rStart, dStart, rCount, dCount;
    explicit Job(U n) : index(n), domain(n < firstTimed ? 0u : 1 + (n - firstTimed) / batch),
        salt(n < firstTimed ? U(n != 16) : (n << 8) | (n & 1)),
        rb(n < 16 || n >= firstTimed ? n % 4 : 0u),
        db(n < 16 ? n / 4 : n >= firstTimed ? (n + 1) % 4 : 0u),
        rStart(start(recordWords, rb) + (n == 23 ? 4u : 0u)), dStart(start(directoryWords, db)),
        rCount(n == 20 ? 0u : n == 18 ? 64 * 34 + 8 : recordWords + rb),
        dCount(n == 21 ? 0u : n == 19 ? 64 * 128 : directoryWords + db) {
        require(n < jobs, "job index");
    }
    U table() const { return index == 17 ? 64u : 0u; }
    U groupCount() const { return domain ? groups : traceGroups; }
    U words() const { return domain ? summarySize : traceSize; }
    U slot(U logical) const { return index * 8 + 1 + 3 * logical; }
    std::array<U, 24> args(U arm) const {
        std::array<U, 24> a{};
        a[0] = salt;
        a[1] = (rb << 30) | (db << 28);
        if (arm == 0) {
            a[2] = slot(0); a[3] = slot(1); a[10] = slot(2);
        } else if (arm == 1) a[8] = slot(2);
        else a[2] = rCount * 4;
        return a;
    }
};

struct Counts {
    U visits = 0, skip84 = 0, skip511 = 0, match9 = 0, match10 = 0, used = 0;
    U arm231 = 0, arm260 = 0;
    bool operator==(const Counts&) const = default;
};

inline Words predict(const Inputs& data, const Job& j, Counts& c) {
    require(j.rStart + j.rCount <= data.records.size() &&
            j.dStart + j.dCount <= data.directory.size(), "view overflow");
    Words answer(j.words(), poison);
    const U* mapping = data.mapping.data() + j.table();
    for (U g = 0; g < j.groupCount(); ++g) {
        auto fetch = [&](U z) {
            return j.index == 22 ? 0u : data.masks[j.domain].at(4 * (g + z * groups));
        };
        const U h = fetch(0), lo = h & 65535, hi = h >> 16;
        require(h == ~0u || (lo < depth - 1 && hi < depth - 1), "texture z");
        U codes[ids]{};
        U count = 0;
        // Independent flat enumeration, no shader bit walk or lane exchange.
        for (U id = 0; id < ids; ++id) {
            const U word = id / 32, bit = id % 32;
            if (h == ~0u || word < lo || word > hi || ((fetch(word + 1) >> bit) & 1) == 0) continue;
            auto directory = [&](U byte) {
                const U at = id * 128 + byte / 4 + j.db;
                return at < j.dCount ? data.directory[j.dStart + at] : 0u;
            };
            U v[fields]{};
            ++c.visits;
            v[0] = id;
            v[1] = directory(84);
            if (v[1] % 512 == 511) {
                ++c.skip84;
            } else {
                v[2] = directory(16);
                v[3] = v[2] / 512 % 512;
                if (v[3] == 511) {
                    ++c.skip511;
                } else {
                    U key = v[3];
                    for (U n : {36u, 40u}) {
                        if (mapping[n] != key) continue;
                        ++(n == 36 ? c.match9 : c.match10);
                        if (j.salt & 1) {
                            key = mapping[n + 1];
                            ++c.used;
                        }
                        break;
                    }
                    require(key < 512, "record bound");
                    auto record = [&](U byte) {
                        const U at = key * 34 + byte / 4 + j.rb;
                        return at < j.rCount ? data.records[j.rStart + at] : 0u;
                    };
                    v[4] = key;
                    v[5] = record(0); v[6] = record(96); v[7] = record(112);
                    v[8] = directory(20); v[9] = directory(24);
                    v[10] = (v[5] % 4 == 3) ? 260u : 231u;
                    ++(v[10] == 231 ? c.arm231 : c.arm260);
                    v[11] = 1;
                    for (U w = 0; w < 12; ++w) v[12 + w] = record(16 + w * 4);
                    v[24] = record(92); v[25] = record(100); v[26] = record(4);
                }
            }
            U a[4]{};
            for (U w = 0; w < 4; ++w) {
                const U p = v[w] * 0x85ebca6bu + v[4+w];
                const U q = v[8+w] * 0x9e3779b9u + v[12+w];
                a[w] = ((p ^ q) + v[16+w] * 0xc2b2ae35u + v[20+w]) ^ (v[24+w] * 0x27d4eb2du);
            }
            codes[count++] = v[27] = (a[0] + 3 * a[1]) ^ (17 * a[2] + 67 * a[3]);
            if (!j.domain) {
                auto* out = answer.data() + guard + traceGroups * lanes * 4 + (g * ids + id) * fields;
                std::copy_n(v, fields, out);
            }
        }
        for (U lane = 0; lane < lanes; ++lane) {
            const U seed = (0x9e3779b9u * (lane + 1)) ^ g ^ j.salt;
            U a = seed, b = ~seed;
            for (U k = 0; k < count; ++k) {
                a = (a ^ codes[k]) * 16777619u;
                b += (codes[k] ^ seed) * (k + 1);
            }
            auto* out = answer.data() + guard + (g * lanes + lane) * 4;
            out[0] = a; out[1] = b; out[2] = count; out[3] = h;
        }
    }
    return answer;
}

inline Traces preflight(const Inputs& data) {
    auto dump = [](const char* name, const Words& words) {
        std::cout << "buffer=" << name << " bytes=" << bytes(words).size()
                  << " sha256=" << digest(bytes(words)) << "\n";
    };
    dump("records", data.records); dump("directory", data.directory);
    dump("mapping", data.mapping); dump("edge", data.masks[0]);
    dump("sparse", data.masks[1]); dump("dense", data.masks[2]);
    Traces answers;
    std::array<Counts, jobs> counts{};
    for (U i = 0; i < jobs; ++i) {
        const Job j(i);
        auto& c = counts[i];
        answers[i] = predict(data, j, c);
        require(c.visits == c.skip84 + c.skip511 + c.arm231 + c.arm260 &&
                c.used == ((j.salt & 1) ? c.match9 + c.match10 : 0), "coverage accounting");
        if (i < 16) {
            require(c == counts[0] && answers[i] == answers[0] && c.skip84 && c.skip511 &&
                    c.match9 && c.match10 && c.arm231 && c.arm260, "bias or control coverage");
        } else if (!j.domain) require(answers[i] != answers[0], "insensitive negative control");
        std::cout << "case=" << i << " trace=" << !j.domain << " groups=" << j.groupCount()
                  << " words=" << j.words() << " visits=" << c.visits << " skip84=" << c.skip84
                  << " skip511=" << c.skip511 << " match9=" << c.match9 << " match10=" << c.match10
                  << " used=" << c.used << " arm231=" << c.arm231 << " arm260=" << c.arm260
                  << " sha256=" << digest(bytes(answers[i])) << "\n";
    }
    require(!counts[16].used && counts[17].match9 && !counts[17].match10 &&
            !counts[20].arm260 && !counts[21].skip84 && !counts[22].visits &&
            counts[24].visits * 8 < counts[28].visits, "domains or negative controls");
    std::cout << "cpu_complete=1 jobs=" << jobs << "\n" << std::flush;
    return answers;
}
} // namespace mask_walk
