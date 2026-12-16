// Exactly the diagnostic's fixed 16x16 margin mode. No runtime choice
// of center, scale, or scissor. Each row hits the same body sample as
// the scalar oracle, at least two pixels from the viewport boundaries.
#pragma once

namespace timing::margin {
constexpr int span = 16;
constexpr int px = int(runPixel)*256 + 128, py = 128;
constexpr D3D12_RECT bodyClip{LONG(runPixel), 0, LONG(runPixel + 1), 1};
constexpr D3D12_RECT fullClip{0, 0, LONG(viewWidth), 1};
static_assert(runPixel == 2 && viewWidth == 8 && packets == 384 && biases == 4);

constexpr D3D12_VIEWPORT region(U bias) {
    const auto point = low::centers[bias];
    return {float(px - span * point.x) / 256.f, float(py - span * point.y) / 256.f,
            float(span), float(span), 0, 1};
}

inline void check() {
    for (U i = 0; i < biases; ++i) {
        const auto p = low::centers[i];
        const auto v = region(i);
        const int left = int(v.TopLeftX * 256.f), top = int(v.TopLeftY * 256.f);
        require(v.Width == span && v.Height == span && v.MinDepth == 0 && v.MaxDepth == 1 &&
                left + span * p.x == px && top + span * p.y == py &&
                left <= px - 512 && left + 256*span >= px + 512 &&
                top <= py - 512 && top + 256*span >= py + 512, "sparse interior or viewport");
        std::cout << "viewport=margin bias=" << i << " x256=" << left << " y256=" << top
                  << " width=16 height=16 scissor=body\n";
    }
}

inline void body(ID3D12GraphicsCommandList6* dst, U bias) {
    const auto v = region(bias);
    dst->RSSetViewports(1, &v);
    dst->RSSetScissorRects(1, &bodyClip);
}

inline void restore(ID3D12GraphicsCommandList6* dst) {
    dst->RSSetScissorRects(1, &fullClip);
}

inline void print(const Image& image) {
    std::cout << " bits=";
    for (U x = 0; x < viewWidth; ++x) std::cout << (x ? "," : "") << image[x];
    std::cout << '\n';
}
} // namespace timing::margin
