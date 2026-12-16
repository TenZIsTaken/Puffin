#pragma once
#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <vector>

namespace tiles {
using U = std::uint32_t;
using U64 = std::uint64_t;
using Byte = unsigned char;
using Pixel = std::array<U, 4>;
using Row = std::array<U, 24>;
using Image = std::vector<Pixel>;
using Rows = std::vector<Row>;
static_assert(sizeof(Pixel) == 16 && sizeof(Row) == 96);
constexpr U side = 512, draws = 4096, sources = 4, stride = 256;
constexpr U imageBytes = side * side * sizeof(Pixel);
constexpr U bankBytes = draws * sizeof(Pixel);
constexpr U rawBytes = sources * bankBytes;
constexpr U instanceBytes = draws * sizeof(Row);
constexpr U recordBytes = draws * stride;
constexpr U covered = draws * 6 * 6;
enum Arm : U { Split, Combined, Cbv, Indexed, Native, Count };
constexpr const char* names[] = {"split", "combined", "cbv", "indexed", "native"};

inline void check(bool condition, const char* reason) {
    if (!condition) throw std::runtime_error(reason);
}

// Odd multiplies and xor-shifts form a permutation of 32-bit words.
inline U mix(U x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}

inline U permute(U index, U key) {
    return (index * (mix(key) | 1u) + mix(~key)) & (draws - 1);
}

inline Image materials(U seed) {
    Image data(draws * sources);
    for (U i = 0; i < draws * sources; ++i)
        for (U lane = 0; lane < 4; ++lane)
            data[i][lane] = mix(seed + i + 0x6a09e667u * lane);
    return data;
}

inline Rows inputs(U seed, U pass) {
    const U key = mix(seed ^ (0x9e3779b9u * (pass + 1)));
    Rows rows(draws);
    for (U i = 0; i < draws; ++i) {
        Row& row = rows[i];
        for (U j = 0; j < 20; ++j) row[j] = mix(key + 20 * i + j);
        row[0] = (row[0] & ~4095u) | permute(i, key);
        const U rotation = mix(i ^ key) & 3u;
        for (U j = 0; j < sources; ++j) {
            const U bank = (j + rotation) & 3u;
            const U element = permute(i, key + bank + 1);
            row[20 + j] = bank * bankBytes + element * 16;
        }
    }
    return rows;
}

inline Pixel combine(const Pixel& h, const U* block) {
    Pixel result{};
    for (U i = 0; i < 4; ++i) {
        U v = h[(i + 1) % 4] * 0x9e3779b1u + block[(i + 3) % 4];
        result[i] = (v ^ (v >> 16)) * 0x85ebca6bu;
    }
    return result;
}

inline Pixel material(const Row& row, const Image& data) {
    Pixel h{row[0], row[1], row[2], row[3]};
    for (U at = 4; at < 20; at += 4) h = combine(h, row.data() + at);
    for (U at = 20; at < 24; ++at) {
        const U offset = row[at];
        check(offset % 16 == 0 && offset <= rawBytes - 16, "raw offset outside banks");
        h = combine(h, data.at(offset / 16).data());
    }
    return h;
}

// Derive the image from the ownership of each pixel, without simulating
// the shader's strip generation, descriptor numbering or record packing.
inline Image reference(const Rows& rows, const Image& data) {
    check(rows.size() == draws && data.size() == draws * sources, "wrong scene size");
    std::vector<Byte> seen(draws), used(draws * sources);
    Image colors(draws);
    for (const Row& row : rows) {
        const U tile = row[0] & 4095u;
        check(!seen[tile]++, "overlapping tiles");
        U banks = 0;
        for (U slot = 20; slot < 24; ++slot) {
            const U offset = row[slot];
            check(offset < rawBytes && offset % 16 == 0 && !used[offset / 16]++, "overlapping raw views");
            banks |= 1u << (offset / bankBytes);
        }
        check(banks == 15, "missing bank");
        colors[tile] = material(row, data);
    }
    // Every changed word or address must be observable by the comparison.
    for (U i = 0; i < 24; ++i) {
        Row other = rows.front();
        other[i] ^= i < 20 ? 0x40000000u : 16u;
        check(material(other, data) != material(rows.front(), data), "unobserved input");
    }
    Image pixels(side * side);
    U painted = 0;
    for (U y = 0; y < side; ++y) {
        for (U x = 0; x < side; ++x) {
            if (x % 8 == 0 || x % 8 == 7 || y % 8 == 0 || y % 8 == 7) continue;
            const U i = y * side + x;
            const Pixel xy{x, y, x ^ y, i};
            pixels[i] = combine(colors[(y / 8) * 64 + x / 8], xy.data());
            check(pixels[i] != Pixel{}, "covered pixel indistinguishable from clear");
            ++painted;
        }
    }
    check(painted == covered, "coverage count");
    return pixels;
}

// Each record upload uses only sequential writes. Never read mapped WC memory.
inline U publish(Arm arm, const Rows& rows, Byte* target) {
    if (arm == Native) {
        std::memcpy(target, rows.data(), instanceBytes);
        return instanceBytes;
    }
    check(arm == Cbv || arm == Indexed, "unexpected upload");
    for (const auto& row : rows) {
        std::memcpy(target, row.data(), 80);
        if (arm == Indexed) {
            std::array<U, 8> pairs{};
            for (U i = 0; i < sources; ++i) {
                pairs[2 * i] = row[20 + i] / bankBytes;
                pairs[2 * i + 1] = row[20 + i] % bankBytes;
            }
            std::memcpy(target + 80, pairs.data(), 32);
        }
        target += stride;
    }
    return draws * (arm == Cbv ? 80 : 112);
}

inline void verifyPacking(const Rows& rows) {
    check(rows.size() == draws, "record count");
    std::vector<Byte> memory(recordBytes + 256);
    for (const Arm arm : {Cbv, Indexed, Native}) {
        std::fill(memory.begin(), memory.end(), Byte(0xa7));
        const U bytes = publish(arm, rows, memory.data());
        const U size = arm == Indexed ? 112u : arm == Native ? 96u : 80u;
        const U pitch = arm == Native ? 96u : stride;
        check(bytes == draws * size, "publication size");
        for (U i = 0; i < draws; ++i) {
            Row recovered = rows[i];
            const Byte* src = memory.data() + pitch * i;
            std::memcpy(recovered.data(), src, arm == Native ? 96 : 80);
            if (arm == Indexed) {
                for (U j = 0; j < sources; ++j) {
                    U parts[2]{};
                    std::memcpy(parts, src + 80 + j * 8, 8);
                    check(parts[0] < sources && parts[1] < bankBytes, "invalid heap selection");
                    recovered[20 + j] = (parts[0] << 16) | parts[1];
                }
            }
            check(recovered == rows[i], "wrong record words or addresses");
            for (U at = size; at < pitch; ++at) check(src[at] == 0xa7, "write to padding");
        }
        for (size_t at = draws * pitch; at < memory.size(); ++at)
            check(memory[at] == 0xa7, "write past arena");
    }
}

inline Arm order(U pass, U position) {
    // Williams design for an odd arm count. Rotate a balanced sequence and
    // include its reverse. Pass zero is a single unmeasured verification.
    constexpr U first[] = {0, 1, 4, 2, 3};
    if (!pass) return Arm(position);
    U index = (pass - 1) % 10;
    return Arm((first[index < Count ? position : Count - 1 - position] + index) % Count);
}

inline void verifyOrder() {
    U positions[Count][Count]{}, adjacent[Count][Count]{};
    for (U pass = 1; pass <= 10; ++pass) {
        U mask = 0;
        for (U p = 0; p < Count; ++p) {
            const Arm a = order(pass, p);
            mask |= 1u << a;
            ++positions[p][a];
            if (p) ++adjacent[order(pass, p - 1)][a];
        }
        check(mask == 31, "incomplete order");
    }
    for (U i = 0; i < Count; ++i)
        for (U j = 0; j < Count; ++j)
            check(positions[i][j] == 2 && adjacent[i][j] == (i == j ? 0u : 2u), "unbalanced order");
}
} // namespace tiles
