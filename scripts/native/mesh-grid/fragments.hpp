// Bitwise, per-pixel multisets. Atomics determine where to put records,
// never the expected order. No hashing of interpolated values.
#pragma once
namespace grid {
constexpr U extent = 16, sites = extent * extent, maxHits = groups * 128;
using Fragment = std::array<U, 24>;
constexpr U slab = 1 + maxHits * 24;
constexpr U captureBytes = sites * slab * sizeof(U);

inline bool equalFragments(const U* a, const U* b, U count) {
    if (count > maxHits || a[0] != count || b[0] != count) return false;
    std::vector<Fragment> left(count), right(count);
    if (count) {
        std::memcpy(left.data(), a + 1, sizeof(Fragment) * count);
        std::memcpy(right.data(), b + 1, sizeof(Fragment) * count);
        std::sort(left.begin(), left.end());
        std::sort(right.begin(), right.end());
        for (const auto& row : left) if (row.back() != 0x7ca2beef) return false;
    }
    // An extra write beyond the actual hit count also fails.
    for (U i = 1 + 24 * count; i < slab; ++i) if (a[i] || b[i]) return false;
    return left == right;
}

inline void checkFragments(const Sample& sample, const Words& data) {
    static_assert(sizeof(Fragment) == 96 && maxHits == 512);
    require(data.size() == size_t(arms) * sites * slab && sample.triangles <= maxHits, "fragment layout");
    U visits = 0;
    for (U cell = 0; cell < sites; ++cell) {
        const U x = (cell % extent) * 16 + 8, y = (cell / extent) * 16 + 8;
        const U count = U(std::bit_cast<float>(sample.expected[y * side + x]));
        const U* p = data.data() + cell * slab;
        if (!equalFragments(p, p + sites * slab, count)) {
            std::cerr << "case=" << sample.index << " xy=" << x << "," << y
                      << " expected=" << count << " actual=" << p[0] << "," << p[sites * slab] << "\n";
            throw std::runtime_error("stored interpolants differ");
        }
        visits += count;
    }
    require(visits != 0, "empty attribute grid");
    std::cout << "case=" << sample.index << " fragments_per_arm=" << visits
              << " retained_varying_words_per_arm=" << visits * 19 << "\n";
}

inline void testFragments() {
    Words a(slab, 0);
    a[0] = 2;
    a[24] = a[48] = 0x7ca2beef;
    a[23] = 0x80000000;
    Words b = a;
    std::swap(b[23], b[47]);
    require(equalFragments(a.data(), b.data(), 2), "atomic order");
    b[47] = 0;
    require(!equalFragments(a.data(), b.data(), 2), "lost last varying sign bit");
    a[23] = 0;
    b[49] = 1;
    require(!equalFragments(a.data(), b.data(), 2), "tail write");
    b[49] = 0;
    a[24] = b[24] = 0;
    require(!equalFragments(a.data(), b.data(), 2), "both missed a record");
    require(!equalFragments(a.data(), b.data(), maxHits + 1), "overflow");
}
}
