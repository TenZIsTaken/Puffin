#pragma once
#include "context.hpp"
#include <algorithm>
#include <cmath>

namespace select_raw {
constexpr U width = 256, height = 128, pixels = width * height;
constexpr U cases = 16, arms = 3, words = 4096;
using Pixel = std::array<U, 4>;
static_assert(sizeof(Pixel) == 16);
constexpr U frame = pixels * sizeof(Pixel);

inline Bytes pinned(const std::filesystem::path& directory, const char* name,
                    size_t length, const char* hash) {
    auto b = read(directory / name, length);
    require(b.size() == length && digest(b) == hash, name);
    return b;
}
template<class T>
T get(const unsigned char* data, size_t i) {
    T value{};
    std::memcpy(&value, data + i * sizeof(T), sizeof(T));
    return value;
}

// Pin shader bytes as well as inputs. No arbitrary user DXIL is submitted to the driver.
struct Fixture {
    Bytes control, candidate, raw, texture, constants, expected;
    explicit Fixture(const std::filesystem::path& dir) :
        control(pinned(dir, "control.dxil", 13998,
            "2e8a2ff4ff64d0f06d32dfd6e72514e43333fe12710532c66fc09fa2c4dd7676")),
        candidate(pinned(dir, "candidate.dxil", 5222,
            "dda33279e106295ac3a41d1b405e2228c143bcaf55992cffcd54ec40d7810a04")),
        raw(pinned(dir, "raw.u32", words * sizeof(U),
            "e4d095e21ea9ff7b6ff32fc49cc2c52484d4ca164dd3478aa0f71b28e0b03c32")),
        texture(pinned(dir, "selector.f32", pixels * sizeof(float),
            "62dd629094758a881f649b8f7e7bac12ef43fccc3435c3ca11eb2f06b2548575")),
        constants(pinned(dir, "cases.u32", cases * sizeof(Pixel),
            "e31dee441269793c14dc5fcd3126bb4bce5bb25150252f94f6336e832e1ee08d")),
        expected(pinned(dir, "expected.u32", cases * frame,
            "2ca1b83db447a46a68ae515b70617f2649e7917ce48913a5814a59b5361a5f9d")) {
        for (U n = 0; n < cases; ++n) {
            const auto c = get<Pixel>(constants.data(), n);
            require(!(c[0] & 3) && c[1] == (c[1] & 12) && !c[2] && !c[3], "bad constants");
            U seen = 0;
            for (U i = 0; i < pixels; ++i) {
                const auto f = get<float>(texture.data(), i);
                require(f >= 0 && f <= 2 && std::isfinite(f), "bad texture");
                const U k = std::min(U(f * 8), 7u);
                seen |= 1u << k;
                // Index DWORDs instead of bytes, wrapping inside the 30-bit word address.
                const auto fetch = [&](U displacement) {
                    const U index = ((c[0] >> 2) + 4 * k + displacement) & 0x3fffffffu;
                    const U biased = index + (c[1] >> 2);
                    return biased < words ? get<U>(raw.data(), biased) : 0u;
                };
                Pixel ref = {fetch(0), 0, 0, 0};
                for (U lane = 0; lane < 4; ++lane)
                    for (U r = 0; r < 6; ++r)
                        ref[lane] ^= fetch(16 + 32 * lane + 128 * r);
                require(ref == get<Pixel>(expected.data(), n * pixels + i), "CPU mismatch");
            }
            require(seen == 255, "missing selection");
        }
        std::cout << "cpu_pixels=" << pixels * cases << " exact_uint4=1\n";
    }
};
} // namespace select_raw
