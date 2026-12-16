#pragma once
#include "../select-raw/common.hpp"

namespace select_raw {
constexpr bool direct = true;
struct Fixture;
void verify_fixture(const Fixture& f);

// Pin shader bytes as well as inputs. No arbitrary user DXIL is submitted to the driver.
struct Fixture {
    Bytes control, candidate, raw, indices, constants, expected;
    const Bytes& selectionBytes() const { return indices; }
    explicit Fixture(const std::filesystem::path& dir) :
        control(pinned(dir, "control.dxil", 4486,
            "b8a02295b5de47b29060cff4436543a8574fd7891bafdeeced5f138169e64f5a")),
        candidate(pinned(dir, "candidate.dxil", 4982,
            "80056be31e9f22f0edae82a24e9616e9fe11e9bdf00a88a82a83d841ed29fe5a")),
        raw(pinned(dir, "raw.u32", words * sizeof(U),
            "2ea3a9e1347e443b9c88285aa50ff602c5bb3cbc1e517484cc1f8f61b091ed93")),
        indices(pinned(dir, "index.u32", pixels * sizeof(U),
            "547b9a50f10b4818695c22e5b8cdd3ad1b0b2a4672425e18300490f16b7096ce")),
        constants(pinned(dir, "cases.u32", cases * sizeof(Pixel),
            "aeba49a6265221edbf738a0eef6df08577570c0000eb3057e72ac1a1802b2646")),
        expected(pinned(dir, "expected.u32", cases * frame,
            "36d9b800890de81613558445d4a0fff86db89c3c94a17d7deeb9c62517796ca6")) {
        verify_fixture(*this);
        std::cout << "cpu_pixels=" << pixels * cases << " exact_uint4=1\n";
    }
};

// Independent CPU implementation in word units. Masking 30 bits accounts
// for modular byte addresses, including the masked 84-byte product.
Pixel row(const Fixture& f, U x, U y, const Pixel& cb) {
    constexpr U lens[4] = {4096, 4095, 23, 22};
    const U length = lens[cb[1] - 2];
    const U bias = (cb[2] >> 16) & 3u;
    const U n = 1 + ((x ^ y) & 7u);
    Pixel accum{};
    for (U i = 0; i < n; ++i) {
        const U id = get<U>(f.indices.data(), (i * 16 + (y & 15)) * width + x);
        const U start = (id * 21) & 0x3fffffffu;
        // Bias is added after wrapping. The saturated address is outside
        // every view. The out-of-range value must therefore be zero.
        for (U lane = 0; lane < 4; ++lane) {
            U value = accum[lane];
            for (U k = 1 + lane; k <= 19; k += 4) {
                const U off = ((start + k) & 0x3fffffffu) + bias;
                value *= 0x01000193u;
                if (off < length) value ^= get<U>(f.raw.data(), off);
            }
            accum[lane] = value;
        }
        if (accum[0] & 1u) accum[3] ^= 0xa5a55a5au;
    }
    return accum;
}
void verify_fixture(const Fixture& f) {
    for (U n = 0; n < cases; ++n) {
        const auto cb = get<Pixel>(f.constants.data(), n);
        require(cb == Pixel{1u, 2u + n / 4, (n % 4) << 16, 0u}, "root parameters");
        for (U y = 0; y < height; ++y) {
            for (U x = 0; x < width; x += 2) {
                Pixel even = row(f, x, y, cb);
                Pixel odd = row(f, x + 1, y, cb);
                const U dx = 65536u + (odd[0] & 65535u) - (even[0] & 65535u);
                even[3] ^= dx;
                odd[3] ^= dx;
                if ((x & 7) == 6) odd = {};
                const auto off = n * pixels + y * width + x;
                require(get<Pixel>(f.expected.data(), off) == even &&
                        get<Pixel>(f.expected.data(), off + 1) == odd, "incorrect CPU image");
            }
        }
    }
}
} // namespace select_raw
