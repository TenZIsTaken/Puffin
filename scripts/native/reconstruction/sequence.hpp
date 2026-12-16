// Two synthetic evaluations of the packed-guide, HDR RR + RCAS profile.
// Input generation and admission only. No NGX result or exposure is fabricated.
#pragma once

#include <array>
#include <bit>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <stdexcept>
#include <vector>

namespace rrseq {

static_assert(std::endian::native == std::endian::little);
static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);

enum class Control : std::uint32_t {
    Reference, PriorChange, WrongReset, PriorChangeReset
};

struct Frame {
    // Tight rows, from top to bottom. t1 and t2 both point at normal.
    std::vector<std::uint8_t> albedo, normal, specular, hit, color, depth, motion;
    std::array<std::uint32_t, 16> guide{}, world_to_view{}, view_to_clip{};
    std::array<std::uint32_t, 4> sharpen{};
    std::array<float, 2> jitter{}, motion_scale{};
    float pre_exposure{}, exposure_scale{}, frame_ms{};
    bool reset{};
    // Fixture provenance only. Never a shader/NGX parameter.
    std::uint32_t seed{}, index{};
    bool changed_light{};
};

using Clip = std::array<Frame, 2>;

namespace scene {
using Byte = std::uint8_t;
using Word = std::uint32_t;
constexpr Word columns = 1712, rows = 960;
constexpr std::size_t pixels = columns * rows;
constexpr std::size_t frame_bytes = pixels * 28 + pixels / 4 * 2;
static_assert(frame_bytes == 46'840'320);

inline void require(bool valid, const char* problem) {
    if (!valid) throw std::runtime_error(problem);
}

constexpr Word bits(float value) { return std::bit_cast<Word>(value); }

// All half samples are multiples of 1/64 with at most eleven significant
// bits. No rounding, architecture-specific intrinsics or FP modes involved.
inline Word q6(Word units) {
    require(units < 2048, "RR fixture half range");
    if (units == 0) return 0;
    const Word top = static_cast<Word>(std::bit_width(units)) - 1;
    return ((top + 9) << 10) | ((units << (10 - top)) & 1023);
}

constexpr Word mix(Word h) {
    h ^= h >> 16;
    h *= 0x7feb352du;
    h ^= h >> 15;
    h *= 0x846ca68bu;
    return h ^ (h >> 16);
}

inline void put16(std::vector<Byte>& bytes, std::size_t at, Word value) {
    bytes[at] = static_cast<Byte>(value);
    bytes[at + 1] = static_cast<Byte>(value >> 8);
}
inline void put32(std::vector<Byte>& bytes, std::size_t at, Word value) {
    put16(bytes, at, value);
    put16(bytes, at + 2, value >> 16);
}

// Row-vector right-handed view, reversed Z, near = 1/8, far = 128 + 1/8.
// The focal lengths satisfy fy/fx = 1712/960. Constant camera, no roll.
constexpr float fx = 15.f / 16.f, fy = 107.f / 64.f;
constexpr float a = 1.f / 1024.f, b = 1025.f / 8192.f;

inline Frame parameters(Word seed, Word index, bool change, bool reset) {
    require(index < 2 && (index == 0 ? reset : !change), "RR fixture history");
    Frame f;
    f.seed = seed;
    f.index = index;
    f.changed_light = change;
    f.reset = reset;
    f.guide = {columns, rows, bits(.5f), 1,
               bits(1.f), 0, 0, bits(fx),
               0, bits(1.f), 0, bits(fy),
               0, 0, bits(1.f), 15};
    f.world_to_view = {bits(1.f), 0, 0, 0,
                       0, bits(1.f), 0, 0,
                       0, 0, bits(1.f), 0,
                       0, 0, 0, bits(1.f)};
    f.view_to_clip = {bits(fx), 0, 0, 0,
                      0, bits(fy), 0, 0,
                      0, 0, bits(a), bits(-1.f),
                      0, 0, bits(b), 0};
    f.sharpen = {2560, 1440, bits(.2f), 0};
    f.jitter = index == 0 ? std::array<float, 2>{-.25f, .125f}
                          : std::array<float, 2>{.25f, -.125f};
    f.motion_scale = {1.f, 1.f};
    f.pre_exposure = 1.f;
    f.exposure_scale = 1.f;
    f.frame_ms = 1000.f / 60.f;
    return f;
}

inline void shade(Frame& f, Word x, Word y) {
    // Integer-aligned edges and cell-constant materials. Both subpixel
    // jitter offsets hit the same cell; flow excludes the jitter.
    const Word left = 544 + 8 * f.index, top = 336 - 4 * f.index;
    const bool front = x >= left && x < left + 624 && y >= top && y < top + 320;
    const bool sky = y < 144;
    const Word u = front ? x - left : x;
    const Word v = front ? y - top : y;
    // Each 64-pixel region of this moving panel consists of two copies of
    // the same material. Exchanging their light leaves the HDR histogram
    // exactly unchanged. No changed sample can contribute to the bias mask.
    const bool panel = front && u >= 64 && u < 576 && v >= 32 && v < 288;
    const Word s = panel ? u & ~32u : u;
    const Word tile = mix(f.seed ^ ((s >> 4) + (v >> 4) * 257u) ^ (front ? 0x9357acbdu : 0u));
    const Word grain = mix(tile ^ ((s & 15) + 16 * (v & 15)));
    const Word checker = ((s >> 3) ^ (v >> 3)) & 1;
    const std::size_t p = y * columns + x;
    Word red{}, green{}, blue{};
    if (sky) {
        // The control's unwritten G-buffer branch uses RGB zero on all
        // three inputs. The actual color is still an HDR sky gradient.
        red = 70 + y / 4;
        green = 110 + y / 3;
        blue = 200 + y / 4;
    } else {
        const Word r = 32 + (tile & 127) + 32 * checker;
        const Word g = 48 + ((tile >> 8) & 127) + (grain & 7);
        const Word bl = 36 + ((tile >> 16) & 127) + 32 * (1 - checker);
        put32(f.albedo, 4 * p, r | (g << 8) | (bl << 16) | 0xff000000u);
        // R = gloss. GBA = two little-endian 12-bit oct coordinates.
        const Word oct_u = 1536 + ((tile >> 8) & 1023);
        const Word oct_v = 1536 + ((tile >> 19) & 1023);
        const Word gloss = 18 + (tile % 217);
        put32(f.normal, 4 * p, gloss | (oct_u << 8) | (oct_v << 20));
        // Encoded inputs to the squared-F0 path, before the shader remap.
        const Word spec = 20 + ((tile >> 24) & 127);
        put32(f.specular, 4 * p, spec | ((spec + 8) << 8) | ((spec + 16) << 16) | 0xff000000u);
        const Word extra = panel && (((u & 32) != 0) != f.changed_light) ? 8u : 0u;
        red = r / 2 + extra;
        green = g / 2 + extra;
        blue = bl / 2 + extra;
        // A row of emissive windows covers both intermediate and saturated
        // reactive values. All three channels are equal in every window.
        if (y >= 176 && y < 296 && x % 128 >= 24 && x % 128 < 92) {
            constexpr Word levels[] = {8 * 64, 12 * 64, 20 * 64};
            red = green = blue = levels[(x / 128 + f.seed % 3) % 3];
        }
        put32(f.depth, 4 * p, bits(b / (front ? 2.f : 16.f) - a));
        if (front && f.index == 1) {
            // Current pixel to prior pixel (render units), (-8,+4).
            put32(f.motion, 4 * p, 0x8000u | q6(8 * 64) | (q6(4 * 64) << 16));
        }
        if (((x | y) & 1) == 0) {
            const std::size_t i = (y / 2) * (columns / 2) + x / 2;
            put16(f.hit, 2 * i, q6((front ? 128u : 512u) + (tile & 255)));
        }
    }
    put32(f.color, 8 * p, q6(red) | (q6(green) << 16));
    put32(f.color, 8 * p + 4, q6(blue) | (q6(64) << 16));
}

inline Frame render(Frame f) {
    f.albedo.resize(pixels * 4);
    f.normal.resize(pixels * 4);
    f.specular.resize(pixels * 4);
    f.hit.resize(pixels / 4 * 2);
    f.color.resize(pixels * 8);
    f.depth.resize(pixels * 4);
    f.motion.resize(pixels * 4);
    for (Word y = 0; y < rows; ++y)
        for (Word x = 0; x < columns; ++x) shade(f, x, y);
    return f;
}

inline void known(Control control) {
    require(control == Control::Reference || control == Control::PriorChange ||
            control == Control::WrongReset || control == Control::PriorChangeReset,
            "RR fixture control");
}
inline bool changed(Control c) { return c == Control::PriorChange || c == Control::PriorChangeReset; }
inline bool reset_second(Control c) { return c == Control::WrongReset || c == Control::PriorChangeReset; }
} // namespace scene

inline Clip make(std::uint32_t seed, Control control = Control::Reference) {
    scene::known(control);
    return {scene::render(scene::parameters(seed, 0, scene::changed(control), true)),
            scene::render(scene::parameters(seed, 1, false, scene::reset_second(control)))};
}

// Cold admission, before creating/uploading any resource. Re-derive actual
// bytes from the declared provenance. Always check the clip too, since one
// legal frame in isolation cannot prove its intended history or order.
inline void validate(const Frame& f) {
    using namespace scene;
    const Frame p = parameters(f.seed, f.index, f.changed_light, f.reset);
    require(f.guide == p.guide && f.sharpen == p.sharpen && f.world_to_view == p.world_to_view
            && f.view_to_clip == p.view_to_clip, "RR fixture roots or matrices");
    for (std::size_t i = 0; i < 2; ++i) {
        require(bits(f.jitter[i]) == bits(p.jitter[i]) && bits(f.motion_scale[i]) == bits(p.motion_scale[i]),
                "RR fixture sampling");
    }
    require(bits(f.pre_exposure) == bits(p.pre_exposure) && bits(f.exposure_scale) == bits(p.exposure_scale)
            && bits(f.frame_ms) == bits(p.frame_ms), "RR fixture exposure or time");
    require(f.albedo.size() == pixels * 4 && f.normal.size() == pixels * 4 && f.specular.size() == pixels * 4
            && f.hit.size() == pixels / 4 * 2 && f.color.size() == pixels * 8
            && f.depth.size() == pixels * 4 && f.motion.size() == pixels * 4, "RR fixture plane size");
    const Frame expected = render(p);
    require(f.albedo == expected.albedo, "RR fixture albedo");
    require(f.normal == expected.normal, "RR fixture normal");
    require(f.specular == expected.specular, "RR fixture specular");
    require(f.hit == expected.hit, "RR fixture hit");
    require(f.color == expected.color, "RR fixture HDR");
    require(f.depth == expected.depth, "RR fixture depth");
    require(f.motion == expected.motion, "RR fixture motion");
}

inline void validate(const Clip& clip, std::uint32_t seed, Control control = Control::Reference) {
    scene::known(control);
    scene::require(clip[0].seed == seed && clip[1].seed == seed &&
                   clip[0].index == 0 && clip[1].index == 1 && clip[0].reset &&
                   clip[0].changed_light == scene::changed(control) &&
                   !clip[1].changed_light && clip[1].reset == scene::reset_second(control),
                   "RR fixture clip declaration");
    validate(clip[0]);
    validate(clip[1]);
}
} // namespace rrseq
