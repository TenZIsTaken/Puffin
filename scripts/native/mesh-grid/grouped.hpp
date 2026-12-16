#pragma once
// Test-only y-indexed eight-DWORD records. The original MS, grouped MS
// and fixed input archive must all be authenticated before device creation.
#include "oracle.hpp"
#include <iostream>
#include <string>
#include <utility>

namespace grid {
constexpr const char* groupedDigest =
    "0226023747d6622ac0083cf4d8f99efefd0adb5aa09d4c744f83c54ae31c614c";
// SHA-256 over the concatenated lowercase hex triples (typed lookup,
// four b0 records, coverage image), in grouped.py output order.
constexpr const char* groupedReceipts =
    "66c4e2238a854eb9d46416236aeffa2c52b5df7e5cfcd46b388a4654d4f3174b";

struct GridSelection {
    U rows, mask;
    bool redirect;
};
constexpr GridSelection selections[] = {
    {4, 10, false}, // unmodified direct and typed paths, same coverage
    {4, 0, true}, {4, 15, true}, {4, 5, true}, {4, 10, true},
    {4, 1, true}, {4, 2, true}, {4, 4, true}, {4, 8, true},
    // Distinguish permutations invisible in a commutative full sum.
    {1, 1, true}, {2, 2, true}, {3, 4, true},
};
struct GroupCase : Sample {
    U rows;
    std::array<U, 32> records;
};

// Re-read the actual fourth header and triangles. Sample::verify has
// already checked all four group extents, vertex remaps, stream locations,
// clip coordinates, counts and mesh load selectors in the pinned input.
inline Words lastGroup(const Sample& source) {
    const U k = source.index;
    const auto& root = source.input[rootView];
    const auto& geometry = source.input[2];
    constexpr U selected = groups - 1;
    const U at = k + 4 * selected + 3;
    const U header = geometry.at(at);
    const U vertices = (header & 127) + 1, primitives = ((header >> 7) & 127) + 1;
    const U start = geometry.at(at + 1) >> 16;
    require(vertices == counts[k][selected][0] && vertices >= 3 &&
            primitives == counts[k][selected][1] && start == selected * 128, "last group header");
    const U first = k + 4 * groups + 3;
    std::array<Point, 128> xy{};
    for (U i = 0; i < vertices; ++i) {
        const U vertex = (geometry.at(first + 768 + i / 2) >> ((i & 1) * 16)) & 65535;
        require(vertex == i, "last group vertex lookup");
        const U x = root.at(65 + 3 * vertex) >> 16, y = root.at(64 + 3 * vertex) & 255;
        xy.at(i) = {16 + int(x), 240 - int(y)};
    }
    Words image(pixels);
    for (U i = 0; i < primitives; ++i) {
        const U packed = geometry.at(first + start + i);
        const U a = packed & 127, b = (packed >> 7) & 127, c = (packed >> 14) & 127;
        require(a < vertices && b < vertices && c < vertices && draw(image, xy[a], xy[b], xy[c]),
                "last group primitive");
    }
    require(*std::max_element(image.begin(), image.end()) == primitives, "last group coverage");
    return image;
}

template<class Hash>
inline std::vector<GroupCase> groupedCases(const std::array<Sample, cases>& input, Hash hash) {
    static_assert(groups == 4 && cases == 8 && sizeof(U) == 4);
    std::vector<GroupCase> output;
    output.reserve(48);
    std::string receipts;
    U rows = 0, total = 0, active = 0;
    for (U k = 0; k < 4; ++k) {
        const auto& direct = input[k];
        const auto& typed = input[k + 4];
        auto flipped = direct.b0;
        flipped[3] ^= (1u << 28);
        require(direct.index == k && typed.index == k + 4 && direct.input == typed.input &&
                direct.expected == typed.expected && typed.b0 == flipped, "non-b0 inputs differ");
        const auto plane = lastGroup(direct);
        const U last = counts[k][groups - 1][1];
        require(groups * last > direct.nondegenerate, "unobservable repeated group");
        for (const auto& test : selections) {
            GroupCase sample{direct, test.rows, {}};
            sample.index = U(output.size());
            require(sample.rows && sample.rows <= 4 && test.mask < (1u << sample.rows), "row mask");
            auto& lookup = sample.input[1];
            require(lookup.size() == 64, "typed input size");
            for (U g = 0; g < groups; ++g) {
                // The only resource change. No b0 patches. Typed fetches
                // read float4[g].x for g=0..3. Copy the already interpreted
                // header index bits (3) without any floating conversion.
                require(lookup.at(4 * g) == g, "original typed group");
                if (test.redirect) lookup[4 * g] = groups - 1;
            }
            for (U y = 0; y < 4; ++y) {
                const auto& row = ((test.mask >> y) & 1) ? typed.b0 : direct.b0;
                std::copy(row.begin(), row.end(), sample.records.begin() + 8 * y);
            }
            const U redirected = test.redirect ? U(std::popcount(test.mask)) : 0;
            const U ordinary = sample.rows - redirected;
            sample.triangles = ordinary * direct.triangles + redirected * groups * last;
            sample.nondegenerate = ordinary * direct.nondegenerate + redirected * groups * last;
            U peak = 0;
            for (U i = 0; i < pixels; ++i) {
                const float f = std::bit_cast<float>(direct.expected[i]);
                require(f >= 0 && f <= 512 && float(U(f)) == f, "noninteger CPU plane");
                const U hits = U(f) * ordinary + plane[i] * groups * redirected;
                peak = std::max(peak, hits);
                sample.expected[i] = std::bit_cast<U>(float(hits));
            }
            require(peak == sample.nondegenerate && peak <= 2048, "grid overlap or precision");
            const auto digest = [&](const auto& data) {
                return hash(reinterpret_cast<const unsigned char*>(data.data()), U(data.size() * sizeof(U)));
            };
            const auto one = digest(lookup), two = digest(sample.records), three = digest(sample.expected);
            receipts += one + two + three;
            std::cout << "grid=" << sample.index << " rows=" << sample.rows << " mask=" << test.mask
                      << " remap=" << test.redirect << " triangles=" << sample.triangles
                      << " nondegenerate=" << sample.nondegenerate << " lookup=" << one
                      << " b0=" << two << " image=" << three << '\n';
            rows += sample.rows;
            total += sample.triangles;
            active += sample.nondegenerate;
            output.push_back(std::move(sample));
        }
    }
    require(output.size() == 48 && rows == 168 && total == 43587 && active == 43533, "grouped totals");
    require(hash(reinterpret_cast<const unsigned char*>(receipts.data()), U(receipts.size())) == groupedReceipts,
            "grouped Python scanline receipt mismatch");
    return output;
}

// The MS-visible b0 has room for all four rows. The original shader reads
// only the first eight DWORDs. Initialize its unused tail once so neither
// arm can inherit undefined words. All resources remain bound throughout.
template<class List>
inline void groupedDispatch(List* list, U arm, const GroupCase& sample) {
    if (arm == 0) {
        list->SetGraphicsRoot32BitConstants(0, 24, sample.records.data() + 8, 8);
        for (U row = 0; row < sample.rows; ++row) {
            list->SetGraphicsRoot32BitConstants(0, 8, sample.records.data() + 8 * row, 0);
            list->DispatchMesh(groups, 1, 1);
        }
    } else {
        list->SetGraphicsRoot32BitConstants(0, 32, sample.records.data(), 0);
        list->DispatchMesh(groups, sample.rows, 1);
    }
}
} // namespace grid
