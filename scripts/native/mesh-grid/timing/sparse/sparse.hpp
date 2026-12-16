// Body-only translation of the 1x1 viewport. Retain centered full-count
// seed and terminal checks. No shader, resource or dispatch changes.
#pragma once

namespace timing::low {
using namespace grid;
using Hits = std::array<U, groups>;
constexpr Point centers[] = {{128,128}, {136,32}, {146,32}, {152,44}};
constexpr Hits footprints[] = {{0,0,1,2}, {0,0,0,3}, {0,0,0,5}, {0,0,0,1}};

inline D3D12_VIEWPORT region(U x, U bias) {
    const auto p = centers[bias];
    return {float(x) + 0.5f - float(p.x) / 256.f, 0.5f - float(p.y) / 256.f, 1, 1, 0, 1};
}

inline void bind(ID3D12GraphicsCommandList6* list, U x, U bias) {
    const auto viewport = region(x, bias);
    list->RSSetViewports(1, &viewport);
}

inline Hits coverage(const Sample& s, U destination) {
    require(s.index < 4, "sparse bias");
    const auto& geom = s.input[2];
    const auto& root = s.input[rootView];
    const auto vp = region(destination, s.index);
    const Point center{int(256 * destination) + 128 - int(vp.TopLeftX * 256.f),
                       128 - int(vp.TopLeftY * 256.f)};
    require(center == centers[s.index] && center.x > 0 && center.x < 256 &&
            center.y > 0 && center.y < 256 && vp.Width == 1 && vp.Height == 1,
            "viewport or neighboring sample");
    Hits hits{};
    const U first = s.index + 4 * groups + 3;
    const auto edge = [&](Point a, Point b) {
        return (b.x - a.x) * (center.y - a.y) - (b.y - a.y) * (center.x - a.x);
    };
    for (U g = 0; g < groups; ++g) {
        const U header = s.index + g * 4 + 3;
        const U start = geom.at(header + 1) >> 16;
        const U n = 1 + ((geom.at(header) >> 7) & 127);
        for (U i = 0; i < n; ++i) {
            const U ix = geom.at(first + start + i);
            Point p[3]{};
            for (U lane = 0; lane < 3; ++lane) {
                const U v = (ix >> (7 * lane)) & 127;
                const U j = (geom.at(first + 768 + v / 2) >> (16 * (v % 2))) & 65535;
                p[lane] = {16 + int(root.at(65 + 3*j) >> 16), 240 - int(root.at(64 + 3*j) & 255)};
            }
            if (p[0] == p[1] || p[1] == p[2] || p[2] == p[0]) continue;
            const int a = edge(p[0], p[1]), b = edge(p[1], p[2]), c = edge(p[2], p[0]);
            require(a && b && c, "unexpected sample on edge");
            hits[g] += U((a > 0 && b > 0 && c > 0) || (a < 0 && b < 0 && c < 0));
        }
    }
    require(hits == footprints[s.index] && hits.back(), "unverified sparse coverage");
    return hits;
}

inline U covered(const Hits& hits, bool redirected) {
    return redirected ? groups * hits.back() : hits[0] + hits[1] + hits[2] + hits[3];
}
} // namespace timing::low
