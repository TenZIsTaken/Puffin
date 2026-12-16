// Private DXIL slice differential. Run in the trusted fixture directory.
// The caller supplies the expected SHA-256 of both archived programs.
// No shader compiler, game process, window or title inputs.
#include "../select-raw/context.hpp"
#include "vs.hpp"

#include <algorithm>
#include <bit>
#include <set>

namespace twin_filter {
using namespace select_raw;

using Pixel = std::array<U, 4>;
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS;
constexpr U width = 256, height = 128, pixels = width * height;
constexpr U arms = 2, modes = 4, samples = arms * modes;
constexpr U frame = pixels * sizeof(Pixel), bufferBytes = 65536;
constexpr auto asTarget = D3D12_RESOURCE_STATE_RENDER_TARGET;
constexpr auto dest = D3D12_RESOURCE_STATE_COPY_DEST;
constexpr auto source = D3D12_RESOURCE_STATE_COPY_SOURCE;
constexpr auto asTexture = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
constexpr auto srv = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
constexpr auto color = DXGI_FORMAT_R32G32B32A32_UINT;
constexpr auto inputFormat = DXGI_FORMAT_R32G32B32A32_FLOAT;
static_assert(sizeof(Pixel) == 16 && frame % D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT == 0);
static_assert(sizeof(Stats) >= 2 * sizeof(UINT64));

Bytes pinned(const wchar_t* file, const wchar_t* expected) {
    auto data = read(file, 1u << 20);
    const auto actual = digest(data);
    auto hex = std::wstring(expected);
    for (auto& c : hex)
        if (c >= L'A' && c <= L'F') c = wchar_t(c + L'a' - L'A');
    require(hex == std::wstring(actual.begin(), actual.end()), "DXIL digest");
    return data;
}

U bits(float x) { return std::bit_cast<U>(x); }

// Four broad constant-mask tiles, fine A/B alternation, then a smaller
// four-way checker. The mask after GatherRed includes neighboring texels.
U mask(U x, U y) {
    const U tile = ((x >> 5) + 3 * (y >> 5)) % 6;
    if (tile < 4) return tile;
    if (tile == 4) return 1 + (((x >> 2) ^ (y >> 2)) & 1);
    return ((x >> 1) + (y >> 1)) & 3;
}

U mix(U x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}

std::vector<Pixel> texture(U reg) {
    const U half = bits(0.5f);
    std::vector<Pixel> out(pixels, Pixel{half, half, half, half});
    for (U i = 0; i < pixels; ++i) {
        if (reg == 39) {
            const U flags = mask(i % width, i / width);
            out[i][0] = 0x3f000000u | (1u + mix(i) % 63)
                      | ((flags & 1) ? (31u << 6) : 0u)
                      | ((flags & 2) ? (31u << 11) : 0u);
        } else if (reg == 15 || reg == 16) {
            for (U c = 0; c < 4; ++c) {
                const U seed = (reg << 24) | (i << 2) | c;
                out[i][c] = bits(0.1f + 0.8f * float(mix(seed) & 255) / 256.0f);
            }
        }
    }
    return out;
}

// Derive masks from the actual words uploaded to t39. At the supplied
// integer texel boundary the four neighboring centers start at (x,y).
// OR is independent of the component permutation of GatherRed.
std::vector<U> reference(const std::vector<Pixel>& words) {
    std::vector<U> result(pixels);
    for (U i = 0; i < pixels; ++i) {
        const U x = i % width, y = i / width;
        U packed = 0;
        for (U dy = 0; dy < 2; ++dy)
            for (U dx = 0; dx < 2; ++dx)
                packed |= words[std::min(y + dy, height - 1) * width + std::min(x + dx, width - 1)][0];
        result[i] = U((packed & 0x07c0u) != 0) | (U((packed & 0xf800u) != 0) << 1);
    }
    return result;
}

template<class T>
std::span<const unsigned char> bytes(const std::vector<T>& v) {
    return {reinterpret_cast<const unsigned char*>(v.data()), v.size() * sizeof(T)};
}

template<class T>
std::vector<T> download(Resource& r, size_t n) {
    std::vector<T> result(n);
    D3D12_RANGE range{0, n * sizeof(T)}, none{};
    require(range.End <= r->GetDesc().Width, "readback bounds");
    void* ptr = nullptr;
    ok(r->Map(0, &range, &ptr), "readback");
    std::memcpy(result.data(), ptr, range.End);
    r->Unmap(0, &none);
    return result;
}

struct Trial : Context {
    Resource constants[2], raw[2], inputs[4], output, results, counters;
    Heap views, target;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pso[arms];
    ComPtr<ID3D12QueryHeap> stats, times;
    std::vector<U> flags;

    explicit Trial(const std::array<Bytes, arms>& shaders) {
        initInputs();
        output = image(width, height, color, true);
        target = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
        device->CreateRenderTargetView(output.Get(), nullptr, target->GetCPUDescriptorHandleForHeapStart());
        results = buffer(samples * frame, D3D12_HEAP_TYPE_READBACK, dest);
        counters = buffer(samples * sizeof(Stats), D3D12_HEAP_TYPE_READBACK, dest);
        const D3D12_QUERY_HEAP_DESC counts{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, samples, 0};
        ok(device->CreateQueryHeap(&counts, IID_PPV_ARGS(&stats)), "pipeline statistics");
        initRoot();
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d{};
        d.pRootSignature = root.Get();
        d.VS = {vertex_shader, sizeof(vertex_shader)};
        d.SampleMask = UINT_MAX;
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        d.SampleDesc.Count = d.NumRenderTargets = 1;
        d.RTVFormats[0] = color;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.RasterizerState.DepthClipEnable = TRUE;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        for (U arm = 0; arm < arms; ++arm) {
            d.PS = {shaders[arm].data(), shaders[arm].size()};
            std::cout << "pipeline=" << arm << " bytes=" << shaders[arm].size()
                      << " sha256=" << digest(shaders[arm]) << "\n";
            ok(device->CreateGraphicsPipelineState(&d, IID_PPV_ARGS(&pso[arm])), "pixel pipeline");
        }
    }

    void initInputs() {
        views = heap(srv, 6);
        auto h = views->GetCPUDescriptorHandleForHeapStart();
        const auto step = device->GetDescriptorHandleIncrementSize(srv);
        std::vector<Resource> staging;
        const std::vector<U> half(bufferBytes / sizeof(U), bits(0.5f));
        staging.push_back(upload(bytes(half)));
        for (U i = 0; i < 2; ++i) {
            constants[i] = buffer(bufferBytes, D3D12_HEAP_TYPE_DEFAULT, dest);
            raw[i] = buffer(bufferBytes, D3D12_HEAP_TYPE_DEFAULT, dest);
            list->CopyBufferRegion(constants[i].Get(), 0, staging[0].Get(), 0, bufferBytes);
            list->CopyBufferRegion(raw[i].Get(), 0, staging[0].Get(), 0, bufferBytes);
            transition(constants[i].Get(), dest, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
            transition(raw[i].Get(), dest, asTexture);
            D3D12_SHADER_RESOURCE_VIEW_DESC desc{};
            desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            desc.Format = DXGI_FORMAT_R32_TYPELESS;
            desc.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            desc.Buffer.NumElements = bufferBytes / sizeof(U);
            desc.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
            device->CreateShaderResourceView(raw[i].Get(), &desc, h);
            h.ptr += step;
        }
        constexpr U registers[] = {11, 15, 16, 39};
        for (U i = 0; i < 4; ++i) {
            const auto data = texture(registers[i]);
            std::cout << "t=" << registers[i] << " sha256=" << digest(bytes(data)) << "\n";
            if (registers[i] == 39) flags = reference(data);
            staging.push_back(upload(bytes(data)));
            inputs[i] = image(width, height, inputFormat, false);
            const auto from = linear(staging.back().Get(), layout(inputs[i].Get(), width * sizeof(Pixel)));
            const auto to = texel(inputs[i].Get());
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
            transition(inputs[i].Get(), dest, asTexture);
            device->CreateShaderResourceView(inputs[i].Get(), nullptr, h);
            h.ptr += step;
        }
        finish(); // All copy sources remain live through fence completion.
    }

    void initRoot() {
        // Version 1.0 ranges keep bounds on both 64 KiB raw SRVs.
        const D3D12_DESCRIPTOR_RANGE ranges[] = {
            {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 128, 1, 0},
            {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 11, 2, 2},
            {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 15, 2, 3},
            {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 39, 2, 5},
        };
        D3D12_ROOT_PARAMETER p[4]{};
        for (auto& param : p) param.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        p[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        p[0].Constants = {0, 0, 4};
        p[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        p[1].DescriptorTable = {4, ranges};
        for (U i = 0; i < 2; ++i) {
            p[i + 2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
            p[i + 2].Descriptor = {128 + i, 1};
        }
        D3D12_STATIC_SAMPLER_DESC samplers[2]{};
        for (U i = 0; i < 2; ++i) {
            auto& s = samplers[i];
            s.Filter = D3D12_FILTER_MIN_MAG_MIP_POINT;
            s.AddressU = s.AddressV = s.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            s.MaxAnisotropy = 1;
            s.ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS;
            s.MaxLOD = D3D12_FLOAT32_MAX;
            s.ShaderRegister = 2 * i;
            s.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        }
        const D3D12_ROOT_SIGNATURE_DESC d{4, p, 2, samplers, D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> blob, errors;
        ok(D3D12SerializeRootSignature(&d, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &errors), "root layout");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                       IID_PPV_ARGS(&root)), "root");
    }

    void start() {
        constexpr D3D12_VIEWPORT viewport{0, 0, float(width), float(height), 0, 1};
        constexpr D3D12_RECT rect{0, 0, width, height};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D12DescriptorHeap* heaps[] = {views.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->SetGraphicsRootSignature(root.Get());
        list->SetGraphicsRootDescriptorTable(1, views->GetGPUDescriptorHandleForHeapStart());
        for (U i = 0; i < 2; ++i)
            list->SetGraphicsRootConstantBufferView(i + 2, constants[i]->GetGPUVirtualAddress());
        const auto rtv = target->GetCPUDescriptorHandleForHeapStart();
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
    }

    void select(U mode, U arm) {
        const Pixel b0{mode, 0, 0, 0};
        list->SetPipelineState(pso[arm].Get());
        list->SetGraphicsRoot32BitConstants(0, 4, b0.data(), 0);
    }

    std::string verify() {
        start();
        auto footprint = layout(output.Get(), width * sizeof(Pixel));
        const auto src = texel(output.Get());
        const auto rtv = target->GetCPUDescriptorHandleForHeapStart();
        for (U i = 0; i < samples; ++i) {
            select(i / arms, i % arms);
            const float poison[4] = {11, 13, 17, 19};
            list->ClearRenderTargetView(rtv, poison, 0, nullptr);
            list->BeginQuery(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            list->DrawInstanced(3, 1, 0, 0);
            list->EndQuery(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            transition(output.Get(), asTarget, source);
            footprint.Offset = UINT64(i) * frame;
            const auto dst = linear(results.Get(), footprint);
            list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
            transition(output.Get(), source, asTarget);
        }
        list->ResolveQueryData(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0, samples, counters.Get(), 0);
        finish();
        const auto draws = download<Stats>(counters, samples);
        const auto outputWords = download<Pixel>(results, samples * pixels);
        bool valid = true;
        for (U arm = 0; arm < arms; ++arm) {
            std::set<UINT64> allPairs;
            U coverage = 0;
            for (U mode = 0; mode < modes; ++mode) {
                const auto& count = draws[mode * arms + arm];
                const auto* control = outputWords.data() + mode * arms * pixels;
                const auto* got = control + arm * pixels;
                U routes[3]{}, seen[4]{}, invalid = 0, mismatches = 0, neighbors = 0;
                std::set<U> first, second;
                std::set<UINT64> pairs;
                for (U i = 0; i < pixels; ++i) {
                    const auto& v = got[i];
                    if (v[2] < 4) ++seen[v[2]];
                    if (v[3] < 3) {
                        ++routes[v[3]];
                        coverage |= 1u << v[3];
                    }
                    const bool finite = (v[0] & 0x7f800000u) != 0x7f800000u
                                     && (v[1] & 0x7f800000u) != 0x7f800000u;
                    const bool fallback = !v[0] && !v[1] && !v[3];
                    const bool active = v[3] == 1 || v[3] == 2;
                    const bool correct = v[2] == flags[i] && (flags[i] ? active && finite : fallback);
                    const bool same = v == control[i];
                    if ((!correct || !same) && !invalid && !mismatches) {
                        std::cerr << "first_error mode=" << mode << " arm=" << arm << " x=" << i % width
                                  << " y=" << i / width << " expected_flags=" << flags[i] << " got=";
                        for (U x : v) std::cerr << x << ",";
                        std::cerr << " control=";
                        for (U x : control[i]) std::cerr << x << ",";
                        std::cerr << "\n";
                    }
                    invalid += !correct;
                    mismatches += !same;
                    if (!flags[i]) continue;
                    const auto key = (UINT64(v[0]) << 32) | v[1];
                    pairs.insert(key);
                    allPairs.insert(key);
                    first.insert(v[0]);
                    second.insert(v[1]);
                    if (i % width && flags[i - 1] == flags[i] &&
                            (v[0] != got[i - 1][0] || v[1] != got[i - 1][1])) ++neighbors;
                }
                std::cout << "mode=" << mode << " arm=" << arm
                          << " skip=" << routes[0] << " short=" << routes[1] << " long=" << routes[2]
                          << " neither=" << seen[0] << " a=" << seen[1] << " b=" << seen[2]
                          << " both=" << seen[3] << " distinct_0=" << first.size()
                          << " distinct_1=" << second.size() << " pairs=" << pairs.size()
                          << " varying_neighbors=" << neighbors << " invalid=" << invalid
                          << " mismatches=" << mismatches << " ia=" << count.IAVertices
                          << " prim=" << count.IAPrimitives << " vs=" << count.VSInvocations
                          << " ps=" << count.PSInvocations << "\n";
                valid &= !invalid && !mismatches && seen[0] && seen[1] && seen[2] && seen[3]
                      && count.IAVertices == 3 && count.IAPrimitives == 1
                      && count.VSInvocations == 3 && count.PSInvocations == pixels;
            }
            std::cout << "arm=" << arm << " active_pairs=" << allPairs.size()
                      << " route_coverage=" << coverage << "\n";
            valid &= allPairs.size() >= 128 && coverage == 7;
        }
        std::cout << std::flush;
        require(valid, "slice differential, mask, branch, variation or draw counts");
        const auto sha = digest(bytes(outputWords));
        std::cout << "exact_frames=" << samples << " pixels_each=" << pixels
                  << " sha256=" << sha << "\n" << std::flush;
        return sha;
    }

    void measure() {
        // Alternate AB/BA for each of four rotations. Every mode occupies
        // every pair position once in each order. Never drop an outlier.
        constexpr U repeats = 32;
        const D3D12_QUERY_HEAP_DESC desc{D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2 * samples, 0};
        ok(device->CreateQueryHeap(&desc, IID_PPV_ARGS(&times)), "timestamps");
        UINT64 last = 0;
        for (U block = 0; block < 2 * modes; ++block) {
            auto mode = [block](U slot) { return (slot / arms + block / 2) % modes; };
            auto arm = [block](U slot) { return (slot % arms) ^ (block & 1); };
            start();
            for (U i = 0; i < samples; ++i) {
                select(mode(i), arm(i));
                list->EndQuery(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2 * i);
                for (U draw = 0; draw < repeats; ++draw)
                    list->DrawInstanced(3, 1, 0, 0);
                list->EndQuery(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2 * i + 1);
            }
            list->ResolveQueryData(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2 * samples, counters.Get(), 0);
            finish();
            const auto ticks = download<UINT64>(counters, 2 * samples);
            for (U i = 0; i < samples; ++i) {
                const auto from = ticks[2 * i], to = ticks[2 * i + 1];
                require(from >= last && to > from, "timestamp sequence");
                last = to;
                std::cout << "block=" << block << " slot=" << i << " mode=" << mode(i)
                          << " arm=" << arm(i) << " draws=" << repeats
                          << " from=" << from << " to=" << to << "\n";
            }
        }
    }
};
} // namespace twin_filter

int wmain(int argc, wchar_t** argv) try {
    using namespace twin_filter;
    require(argc == 3 || (argc == 4 && std::wstring(argv[3]) == L"--time"),
            "usage: replay CONTROL_SHA256 FOLDED_SHA256 [--time]");
    const std::array<Bytes, arms> programs = {
        pinned(L"control.dxil", argv[1]), pinned(L"folded.dxil", argv[2])
    };
    require(programs[0] != programs[1], "identical programs");
    Trial trial(programs);
    const auto before = trial.verify();
    if (argc == 4) {
        trial.measure();
        require(trial.verify() == before, "output changed after timing");
    }
    std::cout << "complete\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << "refused: " << e.what() << "\n";
    return 1;
}
