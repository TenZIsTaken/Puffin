// Diagnostic only. Test the same geometric point at several viewport
// scales. Never use a probe result to admit or select a timing run.
#pragma once

namespace timing::probe {
enum Mode : U { Center, Fraction, Crop, Wider, Taller, Margin, Integral, Full, Count };
constexpr const char* labels[] = {"center", "fraction", "crop", "wider", "taller",
                                  "margin", "integral", "full"};
static_assert(std::size(labels) == Count);
inline Mode mode = Center;
inline U failures[Count]{};

// Preselected integer widths and heights whose product with the
// normalized probe coordinate is half-integral. Both origins then lie
// on integer pixel boundaries without moving the sample in the mesh.
constexpr int widths[] = {5, 16, 64, 16};
constexpr int heights[] = {5, 12, 12, 32};
constexpr int px = int(runPixel)*256 + 128;
constexpr D3D12_RECT crop{LONG(runPixel), 0, LONG(runPixel + 1), 1};
constexpr D3D12_RECT all{0, 0, LONG(viewWidth), 1};

inline D3D12_VIEWPORT viewportFor(Mode m, U bias, bool print) {
    require(bias < biases, "bias");
    const auto p = m == Center ? Point{128,128} : low::centers[bias];
    const int w = m == Full ? 256 : m == Margin ? 16 :
        (m == Wider || m == Integral) ? widths[bias] : 1;
    const int h = m == Full ? 256 : m == Margin ? 16 :
        (m == Taller || m == Integral) ? heights[bias] : 1;
    const int x = px - p.x*w, y = 128 - p.y*h;
    const D3D12_VIEWPORT vp{float(x)/256.f, float(y)/256.f, float(w), float(h), 0, 1};
    require(int(vp.TopLeftX*256.f) == x && int(vp.TopLeftY*256.f) == y &&
            x >= -256*256 && y >= -256*256 && x + 256*w <= 256*257 && y + 256*h <= 256*257,
            "viewport bounds");
    if (m == Fraction || m == Crop) {
        const auto old = low::region(runPixel, bias);
        require(old.TopLeftX == vp.TopLeftX && old.TopLeftY == vp.TopLeftY &&
                old.Width == vp.Width && old.Height == vp.Height, "fractional reproduction");
    }
    if (m == Integral) require(x % 256 == 0 && y % 256 == 0, "integer origin");
    if (m == Margin || m == Integral || m == Full)
        require(x <= px-128 && x+256*w >= px+128 && y <= 0 && y+256*h >= 256,
                "target cell not fully contained");
    if (print)
        std::cout << "viewport=" << labels[m] << " bias=" << bias << " x256=" << x
                  << " y256=" << y << " width=" << w << " height=" << h
                  << " scissor=" << (m >= Crop ? "body" : "full") << '\n';
    return vp;
}

inline void preflight() {
    for (U m = 0; m < Count; ++m)
        for (U i = 0; i < biases; ++i)
            viewportFor(Mode(m), i, true);
}

inline void body(ID3D12GraphicsCommandList6* dst, U bias) {
    const auto vp = viewportFor(mode, bias, false);
    dst->RSSetViewports(1, &vp);
    if (mode >= Crop) dst->RSSetScissorRects(1, &crop);
}

inline void terminal(ID3D12GraphicsCommandList6* dst) {
    if (mode >= Crop) dst->RSSetScissorRects(1, &all);
}

inline void observe(const Job& job, const Image& actual, const Stats& stat) {
    U bodyHits = job.active;
    if (mode == Center) {
        bodyHits = 0;
        for (const GroupCase* oracle : job.proof) bodyHits += oracle->nondegenerate;
    }
    Image expected = job.image;
    expected[runPixel] = std::bit_cast<U>(float(bodyHits));
    const bool valid = actual == expected && stat.MSInvocations == 128*groups*(job.rows+1) &&
        stat.MSPrimitives == job.triangles + job.terminal && stat.PSInvocations == bodyHits + job.terminalActive;
    failures[mode] += U(!valid);
    std::cout << " probe=" << labels[mode] << " ms=" << stat.MSInvocations
              << " primitives=" << stat.MSPrimitives << " ps=" << stat.PSInvocations
              << " ps_expected=" << bodyHits + job.terminalActive
              << " observed=" << std::bit_cast<float>(actual[runPixel]) << " expected=" << bodyHits;
    const auto fields = [](const char* field, const Image& image) {
        std::cout << field;
        for (U x = 0; x < viewWidth; ++x) std::cout << (x ? "," : "") << image[x];
    };
    fields(" actual_bits=", actual);
    fields(" expected_bits=", expected);
    std::cout << " match=" << valid << '\n';
}
} // namespace timing::probe
