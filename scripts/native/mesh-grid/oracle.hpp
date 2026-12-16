// CPU preflight for exactly the interpreted synthetic data. No GPU calls.
#pragma once
#include <algorithm>
#include <array>
#include <bit>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <vector>

namespace grid {
using U = std::uint32_t;
using Words = std::vector<U>;
using Bytes = std::vector<unsigned char>;
constexpr U side = 256, pixels = side * side, pitch = 4 * side, bytes = pixels * 4;
constexpr U arms = 2, cases = 8, groups = 4, slots = 13;
constexpr U rootView = 11, tableView = 12;
constexpr U kinds[slots] = {1, 10, 11, 11, 11, 11, 11, 11, 11, 11, 1, 11, 11};
constexpr U sizes[slots] = {16384, 64, 2048, 512, 64, 16, 128, 128, 128, 64, 16384, 4096, 128};
constexpr U counts[4][groups][2] = {
    {{1,1}, {2,1}, {3,1}, {4,2}},
    {{31,33}, {32,32}, {33,31}, {65,63}},
    {{63,65}, {64,64}, {65,64}, {127,128}},
    {{95,97}, {96,96}, {97,95}, {128,128}},
};

inline void require(bool b, const char* message) {
    if (!b) throw std::runtime_error(message);
}

struct Point {
    int x, y;
    bool operator==(const Point&) const = default;
};

// Normalize to positive signed area in y-down screen space. Test pixel
// centers in doubled coordinates to avoid roundoff on a shared edge.
inline bool inside(Point a, Point b, int x, int y) {
    const int dx = b.x - a.x, dy = b.y - a.y;
    const int d = dx * (2 * (y - a.y) + 1) - dy * (2 * (x - a.x) + 1);
    return d > 0 || (d == 0 && (dy < 0 || (dy == 0 && dx > 0)));
}

inline bool draw(Words& image, Point a, Point b, Point c) {
    const int area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if (!area) return false;
    if (area < 0) std::swap(b, c);
    const int minX = std::min({a.x, b.x, c.x}), maxX = std::max({a.x, b.x, c.x});
    const int minY = std::min({a.y, b.y, c.y}), maxY = std::max({a.y, b.y, c.y});
    require(minX >= 0 && minY >= 0 && maxX <= int(side) && maxY <= int(side), "bounds");
    for (int y = minY; y < maxY; ++y) {
        for (int x = minX; x < maxX; ++x) {
            if (inside(a, b, x, y) && inside(b, c, x, y) && inside(c, a, x, y))
                ++image.at(U(y) * side + U(x));
        }
    }
    return true;
}

inline void edges() {
    Words square(pixels);
    const Point a{4, 4}, b{4, 8}, c{8, 8}, d{8, 4};
    require(draw(square, a, b, c) && draw(square, a, d, c) && !draw(square, d, a, a),
            "orientation control");
    for (U i = 0; i < pixels; ++i) {
        const U x = i % side, y = i / side;
        require(square[i] == U(x >= 4 && x < 8 && y >= 4 && y < 8), "top-left control");
    }
}

struct Sample {
    U index{};
    std::array<U, 8> b0{};
    std::array<Words, slots> input;
    Words expected = Words(pixels);
    U triangles{}, nondegenerate{};

    // All data come from a SHA-256 pinned pack. Check the resource contract
    // again, including dynamic descriptor selections and packed vertex indices.
    void verify() {
        const U shift = index % 4;
        const U typed = index / 4;
        require(b0 == std::array<U, 8>{32 * shift, 256 * shift, 512 * shift,
            1u | (typed << 28), 0, 0, shift << 30, 2}, "unexpected b0");
        const auto& table = input[tableView];
        for (const U word : table) require(word >= 3 && word <= 9 && kinds[word] == 11, "invalid table slot");
        require(table.at(shift + 86) == 4 && table.at(shift + 89) == 6 &&
                table.at(shift + 73) == 9 && table.at(shift + 48) == 3 &&
                table.at(8 * shift + 1) == 5 && table.at(8 * shift + 4) == 7 &&
                table.at(8 * shift + 5) == 8 && table.at(8 * shift + 3) == 3 &&
                table.at(16 * shift) == 3, "table placement");
        require(input[4].at(2) == ((shift & 1) ? 0u : 10u) && input[5].at(5) == 0 &&
                input[6].at(0) == shift && input[6].at(1) == shift << 16, "heap selectors");
        require(std::all_of(input[3].begin(), input[3].end(), [](U x) { return x == 0; }),
                "float-dependent offset");
        const auto& root = input[rootView];
        for (U i = 0; i < 4; ++i) {
            const U base = 256 + i * 3072;
            require(root.at(i) == ((base << 7) | (12u << 3)) &&
                    base + 12 * 128 <= root.size() * 4, "vertex stream span");
        }
        const auto& geom = input[2];
        require(geom.at(shift) == groups && geom.at(shift + 1) == 768, "mesh table");
        const U first = shift + 4 * groups + 3;
        for (U g = 0; g < groups; ++g) {
            const U v = counts[shift][g][0], p = counts[shift][g][1];
            require(input[1].at(4 * g) == g, "typed lookup");
            require(geom.at(shift + 4 * g + 3) == ((v - 1) | ((p - 1) << 7)) &&
                    geom.at(shift + 4 * g + 4) == (128 * g) << 16, "group header");
            std::array<Point, 128> positions{};
            for (U n = 0; n < v; ++n) {
                const U vertex = (geom.at(first + 768 + n / 2) >> (16 * (n % 2))) & 65535;
                require(vertex == n, "vertex indirection");
                // The CPU model independently verified exact clip coordinates
                // (x/128 - 7/8, y/128 - 7/8, 1/2, 1). Transform into this viewport.
                const U x = root.at(65 + 3 * n) >> 16, y = root.at(64 + 3 * n) & 255;
                constexpr U x0[] = {20, 210, 110}, y0[] = {20, 20, 210};
                require(x == x0[n % 3] + n / 6 - shift && y == y0[n % 3] + shift,
                        "packed position");
                positions[n] = {16 + int(x), 240 - int(y)};
            }
            for (U n = 0; n < p; ++n) {
                const U packed = geom.at(first + 128 * g + n);
                std::array<U, 3> tri{};
                for (U c = 0; c < 3; ++c) {
                    tri[c] = (packed >> (7 * c)) & 127;
                    const U start = v < 3 ? 0 : n % (v - 2);
                    require(tri[c] == (start + c) % v, "index or destination");
                }
                const bool active = draw(expected, positions[tri[0]], positions[tri[1]], positions[tri[2]]);
                require(active == (v >= 3), "triangle degeneracy");
                nondegenerate += U(active);
                ++triangles;
            }
        }
        require(*std::max_element(expected.begin(), expected.end()) == nondegenerate,
                "missing overlap in CPU oracle");
        for (auto& n : expected) n = std::bit_cast<U>(float(n));
    }
};

inline std::array<Sample, cases> parse(const Bytes& pack) {
    require(pack.size() == 1286024 && std::memcmp(pack.data(), "MSGRID01", 8) == 0, "input header");
    size_t pos = 8;
    auto word = [&]() {
        require(pos + 4 <= pack.size(), "truncated pack");
        U result;
        std::memcpy(&result, pack.data() + pos, 4);
        pos += 4;
        return result;
    };
    std::array<Sample, cases> samples;
    for (U i = 0; i < cases; ++i) {
        auto& s = samples[i];
        s.index = i;
        require(word() == i / 4 && word() == (i % 4) * 4, "case order");
        for (auto& value : s.b0) value = word();
        for (const auto& pair : counts[i % 4])
            require(word() == pair[0] && word() == pair[1], "group counts");
        for (U k = 0; k < slots; ++k) {
            require(word() == kinds[k] && word() == sizes[k], "resource format or span");
            s.input[k].resize(sizes[k]);
            for (auto& value : s.input[k]) value = word();
        }
        s.verify();
    }
    require(pos == pack.size(), "trailing bytes");
    return samples;
}
} // namespace grid
