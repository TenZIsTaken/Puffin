// Device-free checks of the synthetic two-evaluation source contract.
#include "sequence.hpp"
#include <charconv>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include <string_view>
#include <utility>

namespace {
using rrseq::Clip;
using rrseq::Control;
using rrseq::Frame;
using Bytes = std::vector<std::uint8_t>;
using U32 = std::uint32_t;

void check(bool pass, const char* why) {
    if (!pass) throw std::runtime_error(why);
}

template<class Test> void rejects(Test run) {
    try {
        run();
    } catch (const std::runtime_error&) {
        return;
    }
    throw std::runtime_error("corrupt fixture admitted");
}

template<class T> T load(const Bytes& src, std::size_t offset) {
    check(offset <= src.size() && src.size() - offset >= sizeof(T), "out of range input");
    T value{};
    std::memcpy(&value, src.data() + offset, sizeof(T));
    return value;
}

// Independent decode of positive finite binary16 samples. Zero must be +0.
float real(std::uint16_t packed) {
    if (packed == 0) return 0.f;
    const U32 exponent = packed >> 10;
    check(exponent >= 1 && exponent <= 30, "negative, subnormal or nonfinite half");
    return std::bit_cast<float>(((exponent + 112) << 23) | ((packed & 1023u) << 13));
}

void metadata(const Frame& f, U32 t) {
    constexpr U32 one = 0x3f800000;
    constexpr U32 kx = 0x3f700000, ky = 0x3fd60000;
    const std::array<U32, 16> guide = {1712,960,0x3f000000,1, one,0,0,kx, 0,one,0,ky, 0,0,one,15};
    const std::array<U32, 16> projection = {kx,0,0,0, 0,ky,0,0, 0,0,0x3a800000,0xbf800000, 0,0,0x3e002000,0};
    const std::array<U32, 4> sharpen = {2560,1440,0x3e4ccccd,0};
    check(f.guide == guide && f.view_to_clip == projection && f.sharpen == sharpen, "matrix or root ABI");
    for (std::size_t i = 0; i < 16; ++i) {
        check(f.world_to_view[i] == (i % 5 == 0 ? one : 0u), "nonidentity view");
    }
    check(f.jitter[0] == (t == 0 ? -.25f : .25f) && f.jitter[1] == (t == 0 ? .125f : -.125f)
          && f.motion_scale[0] == 1.f && f.motion_scale[1] == 1.f
          && f.exposure_scale == 1.f && f.pre_exposure == 1.f
          && std::bit_cast<U32>(f.frame_ms) == 0x41855555, "sampling ABI");
    check(f.index == t && f.albedo.size() == 6'574'080 && f.normal.size() == f.albedo.size()
          && f.specular.size() == f.albedo.size() && f.depth.size() == f.albedo.size()
          && f.motion.size() == f.albedo.size() && f.hit.size() == 821'760
          && f.color.size() == 13'148'160, "non-tight image dimensions");
}

bool geometry(const Frame& lhs, std::size_t i, const Frame& rhs, std::size_t j) {
    const std::size_t a = (i / 3424) * 856 + (i % 1712) / 2;
    const std::size_t b = (j / 3424) * 856 + (j % 1712) / 2;
    return load<U32>(lhs.albedo, i * 4) == load<U32>(rhs.albedo, j * 4)
        && load<U32>(lhs.normal, i * 4) == load<U32>(rhs.normal, j * 4)
        && load<U32>(lhs.specular, i * 4) == load<U32>(rhs.specular, j * 4)
        && load<U32>(lhs.depth, i * 4) == load<U32>(rhs.depth, j * 4)
        && load<std::uint16_t>(lhs.hit, a * 2) == load<std::uint16_t>(rhs.hit, b * 2);
}

void inspect(const Clip& reference) {
    U32 hidden = 0, exposed = 0;
    for (U32 t = 0; t < 2; ++t) {
        const Frame& f = reference[t];
        metadata(f, t);
        U32 sky = 0, moving = 0, intermediate = 0, saturated = 0, glossy = 0, rough = 0;
        for (U32 y = 0; y < 960; ++y) {
            for (U32 x = 0; x < 1712; ++x) {
                const std::size_t i = 1712 * y + x;
                const bool foreground = t == 0 ? (x >= 544 && x < 1168 && y >= 336 && y < 656)
                                                : (x >= 552 && x < 1176 && y >= 332 && y < 652);
                const float z = load<float>(f.depth, 4 * i);
                const float expected = y < 144 ? 0.f : (foreground ? 1009.f / 16384.f : 897.f / 131072.f);
                check(z == expected, "depth plane");
                const float hit = real(load<std::uint16_t>(f.hit, (y / 2 * 856 + x / 2) * 2));
                const U32 diffuse = load<U32>(f.albedo, 4 * i);
                const U32 normal = load<U32>(f.normal, 4 * i);
                const U32 spec = load<U32>(f.specular, 4 * i);
                if (z == 0.f) {
                    ++sky;
                    check((diffuse | normal | spec) == 0 && hit == 0.f, "sky material");
                } else {
                    check((diffuse & 0xffffff) != 0 && (spec & 0xffffff) != 0, "missing surface material");
                    const U32 u = (normal >> 8) & 4095, v = normal >> 20;
                    check(u >= 1536 && u <= 2559 && v >= 1536 && v <= 2559, "oct24");
                    const U32 gloss = normal & 255;
                    check(gloss >= 18 && gloss <= 234, "roughness");
                    if (gloss > 192) ++glossy;
                    if (gloss < 64) ++rough;
                    check(foreground ? (hit >= 2 && hit < 6) : (hit >= 8 && hit < 12), "distance remap");
                }
                const float r = real(load<std::uint16_t>(f.color, i * 8));
                const float g = real(load<std::uint16_t>(f.color, i * 8 + 2));
                const float b = real(load<std::uint16_t>(f.color, i * 8 + 4));
                const float a = real(load<std::uint16_t>(f.color, i * 8 + 6));
                check(a == 1 && r > 0 && g > 0 && b > 0, "color domain");
                const double luminance = .2126 * r + .7152 * g + .0722 * b;
                if (luminance >= 16) ++saturated;
                else if (luminance > 4) ++intermediate;
                const bool shifted = t == 1 && foreground;
                const U32 motion = load<U32>(f.motion, i * 4);
                check(motion == (shifted ? 0x4400c800u : 0u), "motion encoding");
                if (t == 0) continue;
                if (shifted) ++moving;
                const bool old_front = load<float>(reference[0].depth, 4 * i) == 1009.f / 16384.f;
                if (!foreground && old_front) {
                    ++exposed;
                    continue;
                }
                if (foreground && !old_front) ++hidden;
                const std::size_t j = shifted ? i + 4 * 1712 - 8 : i;
                check(geometry(f, i, reference[0], j)
                      && load<std::uint64_t>(f.color, i * 8) == load<std::uint64_t>(reference[0].color, j * 8),
                      "back-projection material mismatch");
            }
        }
        check(sky == 246528 && moving == t * 199680 && glossy > 0 && rough > 0, "material coverage");
        check(intermediate > 0 && saturated > 0 && intermediate + saturated == 13 * 68 * 120 + 24 * 120,
              "mask coverage");
        std::printf("input=%u sky=%u moving=%u intermediate=%u saturated=%u glossy=%u rough=%u\n",
                    t, sky, moving, intermediate, saturated, glossy, rough);
    }
    check(hidden == 5024 && exposed == 5024, "occlusion coverage");
}

void controls(const Clip& reference, U32 seed, Control control, bool changed, bool reset) {
    const Clip other = rrseq::make(seed, control);
    rrseq::validate(other, seed, control);
    check(other[0].reset && other[1].reset == reset && other[0].changed_light == changed
          && !other[1].changed_light, "control flags");
    for (U32 t = 0; t < 2; ++t) {
        const Frame& a = reference[t];
        const Frame& b = other[t];
        metadata(b, t);
        check(a.albedo == b.albedo && a.normal == b.normal && a.specular == b.specular &&
              a.depth == b.depth && a.motion == b.motion && a.hit == b.hit, "control changed geometry");
        if (t == 1 || !changed) check(a.color == b.color, "control changed unintended color");
    }
    if (!changed) return;
    U32 count = 0;
    for (U32 y = 0; y < 960; ++y) {
        for (U32 x = 0; x < 1712; ++x) {
            const std::size_t i = y * 1712 + x;
            const bool patch = y >= 368 && y < 624 && x >= 608 && x < 1120;
            const auto before = load<std::uint64_t>(reference[0].color, i * 8);
            const auto after = load<std::uint64_t>(other[0].color, i * 8);
            check((before != after) == patch, "wrong illuminated region");
            if (!patch) continue;
            ++count;
            // This involution proves a bit-exact histogram permutation,
            // independent of floating-point luminance or bucket boundaries.
            const std::size_t j = y * 1712 + 608 + ((x - 608) ^ 32u);
            check(geometry(reference[0], i, reference[0], j) &&
                  load<std::uint64_t>(reference[0].color, j * 8) == after, "illumination pairing");
            for (U32 k = 0; k < 3; ++k) {
                const float l = real(static_cast<std::uint16_t>(before >> (k * 16)));
                const float r = real(static_cast<std::uint16_t>(after >> (k * 16)));
                check(l < 4.f && r < 4.f && (l - r == .125f || r - l == .125f), "mask changed");
            }
        }
    }
    check(count == 131072, "illuminated area");
}

void mutations(Clip& reference, U32 seed) {
    rejects([&] { rrseq::validate(reference, seed ^ 1); });
    rejects([&] { rrseq::validate(reference, seed, Control::PriorChange); });
    rejects([&] { rrseq::validate(reference, seed, Control::WrongReset); });
    rejects([&] { rrseq::validate(reference, seed, Control::PriorChangeReset); });
    rejects([&] { (void)rrseq::make(seed, static_cast<Control>(4)); });
    reference[1].changed_light = true;
    rejects([&] { rrseq::validate(reference[1]); });
    reference[1].changed_light = false;
    reference[1].index = 2;
    rejects([&] { rrseq::validate(reference[1]); });
    reference[1].index = 1;
    std::swap(reference[0], reference[1]);
    rejects([&] { rrseq::validate(reference, seed); });
    std::swap(reference[0], reference[1]);
    Frame& f = reference[0];
    const auto altered = [&] { rrseq::validate(f); };
    f.reset = false;
    rejects(altered);
    f.reset = true;
    for (U32* word : {&f.guide[15], &f.view_to_clip[11], &f.world_to_view[3], &f.sharpen[2]}) {
        *word ^= 1;
        rejects(altered);
        *word ^= 1;
    }
    for (float* scalar : {&f.frame_ms, &f.jitter[1], &f.motion_scale[0], &f.pre_exposure, &f.exposure_scale}) {
        const float original = *scalar;
        *scalar = std::numeric_limits<float>::quiet_NaN();
        rejects(altered);
        *scalar = original;
    }
    for (Bytes* input : {&f.albedo, &f.normal, &f.specular, &f.hit, &f.color, &f.depth, &f.motion}) {
        const auto last = input->back();
        input->pop_back();
        rejects(altered);
        input->push_back(static_cast<std::uint8_t>(last ^ 1));
        rejects(altered);
        input->back() = last;
    }
    rrseq::validate(reference, seed);
}
} // namespace

int main(int argc, char** argv) {
    try {
        check(argc == 3 && std::string_view(argv[1]) == "--cpu", "usage: sequence_cpu --cpu UINT32");
        U32 seed{};
        const char* end = argv[2] + std::strlen(argv[2]);
        const auto parsed = std::from_chars(argv[2], end, seed);
        check(parsed.ec == std::errc{} && parsed.ptr == end, "invalid seed");
        Clip reference = rrseq::make(seed);
        rrseq::validate(reference, seed);
        inspect(reference);
        controls(reference, seed, Control::PriorChange, true, false);
        controls(reference, seed, Control::WrongReset, false, true);
        controls(reference, seed, Control::PriorChangeReset, true, true);
        mutations(reference, seed);
        std::printf("sequence=1 seed=%u cpu=pass controls=4 bytes_per_frame=46840320 "
                    "prior_delta=131072 exposed=5024 hidden=5024\n", seed);
        return 0;
    } catch (const std::exception& e) {
        std::fprintf(stderr, "sequence refused: %s\n", e.what());
        return 1;
    }
}
