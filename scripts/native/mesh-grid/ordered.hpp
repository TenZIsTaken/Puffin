#pragma once
// A second correctness gate using the first approved geometry only. Every
// active primitive has the same three screen-space corners. The fourth
// vertex duplicates the first position but carries a different normal.
#include "grouped.hpp"

namespace grid {
constexpr const char* orderedReceipt =
    "f3b4a0bffd5cca0747ecaa5d2360809d054b40a224e6c6189add8713198a3e55";

// Reconstruct the chronological symbol stream from the actual synthetic
// resources in y, x, triangle order. The least significant bit is oldest.
// Zero means first vertex 0. One means first vertex 1. ordered.py separately
// interprets the complete original MS and blends its exported attributes.
inline U orderBits(const GroupCase& sample) {
    const auto& mesh = sample.input[2];
    const auto& root = sample.input[rootView];
    constexpr U first = 4 * groups + 3;
    U bits = 0, emitted = 0, hits = 0;
    for (U row = 0; row < sample.rows; ++row) {
        const U* b0 = sample.records.data() + 8 * row;
        require(!b0[0] && !b0[1] && !b0[2] && !b0[4] && !b0[5] && !b0[6] && b0[7] == 2 &&
                (b0[3] == 1 || b0[3] == 0x10000001), "ordered b0");
        for (U x = 0; x < groups; ++x) {
            const U g = b0[3] == 1 ? x : sample.input[1].at(x * 4);
            require(g < groups, "ordered header");
            const U header = mesh.at(4 * g + 3), offset = mesh.at(4 * g + 4) >> 16;
            const U v = (header & 127) + 1, p = ((header >> 7) & 127) + 1;
            require(v == counts[0][g][0] && p == counts[0][g][1] && offset == 128 * g,
                    "ordered geometry");
            for (U n = 0; n < p; ++n) {
                const U packed = mesh.at(first + offset + n);
                ++emitted;
                if (v < 3) continue; // previously checked degenerate
                U corners = 0;
                for (U j = 0; j < 3; ++j) {
                    const U i = (packed >> (j * 7)) & 127;
                    require(i < v && i < 4, "ordered triangle vertex");
                    const U u = root.at(65 + 3 * i) >> 16, w = root.at(64 + 3 * i) & 255;
                    require(u == (i == 1 ? 210u : i == 2 ? 110u : 20u) &&
                            w == (i == 2 ? 210u : 20u), "ordered screen coordinate");
                    corners |= 1u << (i % 3);
                }
                const U leading = packed & 127;
                require(corners == 7 && leading <= 1 && hits < 22, "order or precision");
                bits |= leading << hits++;
            }
        }
    }
    require(emitted == sample.triangles && hits == sample.nondegenerate && hits > 0,
            "ordered primitive totals");
    return bits;
}

inline void colors(GroupCase& sample) {
    const U bits = orderBits(sample);
    const U hits = sample.nondegenerate;
    const U scale = 1u << hits, mask = scale - 1;
    // RGB result is sum_i color[i] * 2^(i+1-hits). Color components
    // are exact quarters. Even 3 * (2^22-1) fits in 24 significant bits.
    const U red = mask + 2 * bits;
    require(red < (1u << 24), "RGB numerator overflow");
    Words expected(4 * pixels);
    U covered = 0;
    for (U i = 0; i < pixels; ++i) {
        if (!sample.expected.at(i)) continue;
        require(sample.expected[i] == std::bit_cast<U>(float(hits)), "partial overlap");
        const U x = i % side, y = i / side;
        const U green = (x ^ y) & 1 ? mask ^ bits : bits;
        const U blue = ((x >> 2) ^ (y >> 3)) & 1 ? mask ^ bits : bits;
        expected[4 * i] = std::bit_cast<U>(float(red) / float(2 * scale));
        expected[4 * i + 1] = std::bit_cast<U>(float(green) / float(scale));
        expected[4 * i + 2] = std::bit_cast<U>(float(mask + blue) / float(scale));
        expected[4 * i + 3] = std::bit_cast<U>(float(hits));
        ++covered;
    }
    require(covered == 18055, "ordered coverage");
    sample.expected = std::move(expected);
}

inline void requireReverse(const GroupCase& a, const GroupCase& b) {
    require(a.rows == 4 && b.rows == 4 && a.input == b.input && a.triangles == b.triangles,
            "mismatched reversal");
    for (U row = 0; row < 4; ++row)
        require(std::equal(a.records.begin() + 8 * row, a.records.begin() + 8 * row + 8,
                           b.records.begin() + 8 * (3 - row)), "rows not reversed");
    U changed = 0;
    for (U i = 0; i < 4 * pixels; i += 4) {
        require(a.expected.at(i + 3) == b.expected.at(i + 3), "reversal changed alpha");
        if (!a.expected[i + 3]) continue;
        for (U c = 0; c < 3; ++c)
            require(a.expected[i + c] != b.expected[i + c], "reversal not distinguishable");
        ++changed;
    }
    require(changed == 18055, "wrong reversal coverage");
}

template<class Hash>
inline std::vector<GroupCase> orderedCases(const std::array<Sample, cases>& input, Hash hash) {
    auto original = groupedCases(input, hash);
    std::vector<GroupCase> result;
    std::string receipts;
    U rows = 0, total = 0, active = 0;
    for (auto& sample : original) {
        // Bias zero only. Exclude the all-typed 32-hit case here, while
        // retaining it in the original count-only GRID_GROUPED executable.
        if (sample.index >= 12 || sample.index == 2) continue;
        colors(sample);
        const auto digest = hash(reinterpret_cast<const unsigned char*>(sample.expected.data()), 4 * bytes);
        receipts += digest;
        std::cout << "ordered=" << sample.index << " rows=" << sample.rows
                  << " hits=" << sample.nondegenerate << " image=" << digest << '\n';
        rows += sample.rows;
        total += sample.triangles;
        active += sample.nondegenerate;
        result.push_back(std::move(sample));
    }
    require(result.size() == 11 && rows == 38 && total == 223 && active == 169, "ordered totals");
    require(result[0].expected == result[1].expected, "unmodified control");
    requireReverse(result[2], result[3]); // typed masks 5 and 10
    requireReverse(result[4], result[7]); // 1 and 8
    requireReverse(result[5], result[6]); // 2 and 4
    const auto digest = hash(reinterpret_cast<const unsigned char*>(receipts.data()), U(receipts.size()));
    require(digest == orderedReceipt, "independent ordered color receipt");
    std::cout << "ordered_sha256=" << digest << '\n';
    return result;
}
} // namespace grid
