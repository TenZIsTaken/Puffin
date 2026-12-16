// Offscreen root-order transition differential. No game data or timing.
#include "../select-raw/context.hpp"
#include "vs.hpp"
#include "ps0.hpp"
#include "ps1.hpp"
#include "ps2.hpp"
#include <algorithm>
#include <cstdlib>

namespace root_order {
using namespace select_raw;
using Root = ComPtr<ID3D12RootSignature>;
using Pso = ComPtr<ID3D12PipelineState>;
using Words = std::array<U, 4>;
using Row = std::array<Words, 5>;
constexpr U draws = 32, arms = 3, width = 5 * draws, pitch = draws * sizeof(Row);
constexpr U stride = 256, page = stride * 10;
constexpr auto color = DXGI_FORMAT_R32G32B32A32_UINT;
constexpr auto pool = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
constexpr auto dest = D3D12_RESOURCE_STATE_COPY_DEST;
static_assert(sizeof(Row) == 80 && pitch % 256 == 0);

// Parameter IDs double as indices in the sorted signature. PS t255 is
// an additional logical reference to Common, not a separate parameter.
enum Key : U { VC, Left, Right, VX, VY, Table, Common, PC, PX, PY, Count };
using Order = std::array<Key, Count>;
constexpr Order orders[] = {
    {VC,Right,Left, Common,Table,VY,VX, PC,PY,PX},
    {VC,Left,Right, VX,Common,Table,VY, PC,PY,PX},
    {VC,Left,Right, VX,VY,Table,Common, PC,PX,PY}
};
constexpr U route[] = {0,0,1,1,2,2,0,1};
U program(U i) { return route[i % 8]; }
bool edge(U i) { return !i || program(i) != program(i - 1); }
U tableSlot(U i) { return (i / 3) & 1; }
U sharedSlot(U i) { return (i / 5) & 1; }

Root signature(ID3D12Device* device, const Order& order) {
    D3D12_DESCRIPTOR_RANGE1 range{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 252, 1,
        D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, 0};
    D3D12_ROOT_PARAMETER1 params[Count]{};
    constexpr U registers[Count] = {0,128,129,3,4,252,255,0,3,4};
    for (U j = 0; j < Count; ++j) {
        auto& p = params[j];
        const auto k = order[j];
        p.ShaderVisibility = k == Common ? D3D12_SHADER_VISIBILITY_ALL :
            k < PC ? D3D12_SHADER_VISIBILITY_VERTEX : D3D12_SHADER_VISIBILITY_PIXEL;
        if (k == VC || k == PC) {
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            p.Constants = {0, 0, 4};
        } else if (k == Table) {
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            p.DescriptorTable = {1, &range};
        } else {
            p.ParameterType = k == Left || k == Right ? D3D12_ROOT_PARAMETER_TYPE_CBV
                                                     : D3D12_ROOT_PARAMETER_TYPE_SRV;
            p.Descriptor = {registers[k], 1, k == Common ? D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
                : D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE};
        }
    }
    D3D12_VERSIONED_ROOT_SIGNATURE_DESC d{};
    d.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
    d.Desc_1_1 = {Count, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
    ComPtr<ID3DBlob> blob, error;
    auto hr = D3D12SerializeVersionedRootSignature(&d, &blob, &error);
    if (FAILED(hr) && error) std::cerr << static_cast<const char*>(error->GetBufferPointer()) << '\n';
    ok(hr, "root serialization");
    Root r;
    ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                   IID_PPV_ARGS(&r)), "root");
    return r;
}

Pso pipeline(ID3D12Device* device, ID3D12RootSignature* root, U p) {
    const D3D12_SHADER_BYTECODE pixel[] = {{ps0, sizeof(ps0)}, {ps1, sizeof(ps1)}, {ps2, sizeof(ps2)}};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d{};
    d.pRootSignature = root;
    d.VS = {vs_blob, sizeof(vs_blob)};
    d.PS = pixel[p];
    d.SampleMask = UINT_MAX;
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.SampleDesc.Count = d.NumRenderTargets = 1;
    d.RTVFormats[0] = color;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.RasterizerState.DepthClipEnable = TRUE;
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    Pso state;
    ok(device->CreateGraphicsPipelineState(&d, IID_PPV_ARGS(&state)), "PSO");
    return state;
}

U word(U epoch, U slot, U lane = 0) { return 0x18000000u + (epoch << 16) + (slot << 8) + lane; }
Words constants(Key k, U i) {
    const U x = k == VC ? 0x46000000u : 0x89000000u;
    return {x + i/7, x + 100 + i/3, x + 200, x + 300 + i/4};
}

// Independent logical result in shader register order. No root ordinals,
// history or command state enter the reference.
Row reference(U i, U epoch, bool swap) {
    auto at = [epoch](U slot, U lane = 0) { return word(epoch, slot, lane); };
    return {{
        {at(0), at(1), at(swap ? 3 : 2), at(swap ? 2 : 3)},
        {at(6 + tableSlot(i)), at(8 + sharedSlot(i)), at(8 + sharedSlot(i), 1), 0xcab10000u + program(i)},
        constants(VC, i), constants(PC, i),
        {at(4), at(4, 1), at(5), at(5, 1)}
    }};
}

struct Sent {
    ID3D12RootSignature* current = nullptr;
    ID3D12PipelineState* pipeline = nullptr;
    U history = 0, valid = 0, roots = 0, switches = 0;
    UINT64 last[Count]{};
    Words prior[Count]{};
    U cbvs = 0, srvs = 0, tables = 0, shared = 0, terms = 0, writes = 0;

    void bind(ID3D12GraphicsCommandList* list, ID3D12RootSignature* root, ID3D12PipelineState* pso,
              U arm, U i, UINT64 base, UINT64 handle) {
        const U p = program(i);
        const auto& physical = orders[arm ? 2 : p];
        U index[Count]{};
        for (U j = 0; j < Count; ++j) index[physical[j]] = j;
        // Metadata-only negative control. Both parameters are live static
        // VS SRVs. Both always receive valid, fully synchronized addresses.
        if (arm == 2 && p == 0) std::swap(index[VX], index[VY]);

        const U order = p == 2 ? 0 : p + 1;
        const bool changed = current != root;
        if (changed) {
            list->SetGraphicsRootSignature(root);
            ++roots;
            current = root;
            valid = 0;
        } else if (history != order) {
            // draw.rs Sent::transition: retain constants and volatile
            // direct SRV only. Neither the table nor a CBV can survive.
            valid &= (1u << index[VC]) | (1u << index[PC]) | (1u << index[Common]);
        }
        history = order;
        if (pipeline != pso) {
            list->SetPipelineState(pso);
            ++switches;
            pipeline = pso;
        }
        const UINT64 values[Count] = {0, base, base + stride, base + 2*stride, base + 3*stride,
            handle, base + (8 + sharedSlot(i))*stride, 0, base + 4*stride, base + 5*stride};
        U issued = 0;
        auto attempt = [&](Key k) {
            const U j = index[k], bit = 1u << j;
            const bool held = (valid & bit) != 0;
            valid |= bit;
            if (k == VC || k == PC) {
                auto next = constants(k, i);
                U lo = 0, hi = 4;
                if (held) {
                    while (lo < hi && next[lo] == prior[j][lo]) ++lo;
                    if (lo == hi) return;
                    while (next[hi-1] == prior[j][hi-1]) --hi;
                }
                list->SetGraphicsRoot32BitConstants(j, hi-lo, next.data()+lo, lo);
                prior[j] = next;
                ++writes;
                terms += hi-lo;
                return;
            }
            const auto value = values[k];
            if (held && value == last[j]) return;
            last[j] = value;
            require(!(issued & (1u << k)), "duplicate setter");
            issued |= 1u << k;
            if (k == Table) {
                list->SetGraphicsRootDescriptorTable(j, {value});
                ++tables;
            } else if (k == Left || k == Right) {
                list->SetGraphicsRootConstantBufferView(j, value);
                ++cbvs;
            } else {
                list->SetGraphicsRootShaderResourceView(j, value);
                ++srvs;
                shared += U(k == Common);
            }
        };
        for (auto k : orders[p]) attempt(k);
        attempt(Common); // PS alias
        constexpr U fixed = (1u<<Left)|(1u<<Right)|(1u<<VX)|(1u<<VY)|(1u<<PX)|(1u<<PY);
        U need = edge(i) ? fixed : 0u;
        if (edge(i) || tableSlot(i) != tableSlot(i-1)) need |= 1u << Table;
        if (!i || (!arm && edge(i)) || sharedSlot(i) != sharedSlot(i-1)) need |= 1u << Common;
        require(issued == need && valid == (1u << Count)-1, "root transition mask");
    }
};

struct Trial : Context {
    void run() {
        Root roots[3];
        Pso states[2][3];
        for (U p = 0; p < 3; ++p) roots[p] = signature(device.Get(), orders[p]);
        for (U p = 0; p < 3; ++p) {
            states[0][p] = pipeline(device.Get(), roots[p].Get(), p);
            states[1][p] = pipeline(device.Get(), roots[2].Get(), p);
        }
        Bytes seeds(draws * page);
        for (U n = 0; n < draws; ++n) for (U j = 0; j < 10; ++j) {
            const Words pair{word(n,j), word(n,j,1), 0, 0};
            std::memcpy(seeds.data()+n*page+j*stride, pair.data(), sizeof(pair));
        }
        auto staging = upload(seeds);
        auto store = buffer(page, D3D12_HEAP_TYPE_DEFAULT, dest);
        auto views = heap(pool, 2);
        const auto step = device->GetDescriptorHandleIncrementSize(pool);
        auto cpu = views->GetCPUDescriptorHandleForHeapStart();
        for (U j = 6; j < 8; ++j) {
            D3D12_SHADER_RESOURCE_VIEW_DESC d{};
            d.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            d.Format = DXGI_FORMAT_R32_TYPELESS;
            d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            d.Buffer.FirstElement = j * stride / 4;
            d.Buffer.NumElements = stride / 4;
            d.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
            device->CreateShaderResourceView(store.Get(), &d, cpu);
            cpu.ptr += step;
        }
        auto out = image(width, arms, color, true);
        auto target = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
        auto rtv = target->GetCPUDescriptorHandleForHeapStart();
        device->CreateRenderTargetView(out.Get(), nullptr, rtv);
        auto result = buffer(arms * pitch, D3D12_HEAP_TYPE_READBACK, dest);
        auto* l = list.Get();
        ID3D12DescriptorHeap* heaps[]{views.Get()};
        l->SetDescriptorHeaps(1, heaps);
        l->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        l->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        const float zero[4]{};
        l->ClearRenderTargetView(rtv, zero, 0, nullptr);
        const auto readable = D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER |
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        Sent sentByArm[arms]{};
        for (U a = 0; a < arms; ++a) {
            auto& s = sentByArm[a];
            U n = 0;
            for (U i = 0; i < draws; ++i) {
                if (edge(i)) {
                    // The last use precedes the write. Reassert every static
                    // binding after the write and before the next draw.
                    if (a || i) transition(store.Get(), readable, dest);
                    l->CopyBufferRegion(store.Get(), 0, staging.Get(), n++ * page, page);
                    transition(store.Get(), dest, readable);
                }
                const U p = program(i);
                const auto handle = views->GetGPUDescriptorHandleForHeapStart().ptr + tableSlot(i) * step;
                s.bind(l, roots[a ? 2 : p].Get(), states[U(a != 0)][p].Get(), a, i,
                       store->GetGPUVirtualAddress(), handle);
                const LONG x = LONG(5*i), y = LONG(a);
                const D3D12_VIEWPORT viewport{float(x), float(y), 5, 1, 0, 1};
                const D3D12_RECT scissor{x, y, x+5, y+1};
                l->RSSetViewports(1, &viewport);
                l->RSSetScissorRects(1, &scissor);
                l->DrawInstanced(3, 1, 0, 0);
            }
            require(n == 20 && s.switches == n && s.roots == (a ? 1u : n), "route coverage");
            std::cout << "arm=" << a << " copies=" << n << " roots=" << s.roots
                      << " pso_binds=" << s.switches << " cbv=" << s.cbvs << " srv=" << s.srvs
                      << " shared=" << s.shared << " tables=" << s.tables
                      << " constants=" << s.writes << " dwords=" << s.terms << "\n";
        }
        require(sentByArm[1].terms < sentByArm[0].terms && sentByArm[1].terms < 4*sentByArm[1].writes
                && sentByArm[1].writes < sentByArm[0].writes, "constant retention and subranges");
        transition(out.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        auto to = linear(result.Get(), layout(out.Get(), pitch));
        auto from = texel(out.Get());
        l->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        try { finish(); } catch (const std::exception& e) {
            std::cerr << e.what() << '\n';
            std::_Exit(2); // Never unwind resources while a submission could be pending.
        }

        Row actual[arms][draws];
        void* ptr = nullptr;
        D3D12_RANGE all{0, sizeof(actual)}, none{};
        ok(result->Map(0, &all, &ptr), "readback");
        std::memcpy(actual, ptr, sizeof(actual));
        result->Unmap(0, &none);
        U differences = 0;
        for (U a = 0; a < arms; ++a) {
            U n = 0;
            for (U i = 0; i < draws; ++i) {
                if (edge(i)) ++n;
                const auto wanted = reference(i, n-1, a == 2 && program(i) == 0);
                for (U j = 0; j < 5; ++j) for (U k = 0; k < 4; ++k) {
                    const auto got = actual[a][i][j][k];
                    if (got != wanted[j][k]) {
                        std::cerr << "arm=" << a << " draw=" << i << " pixel=" << j
                                  << " lane=" << k << " got=" << got << " wanted=" << wanted[j][k] << '\n';
                        throw std::runtime_error("root payload mismatch");
                    }
                    if (a == 2 && got != actual[0][i][j][k]) ++differences;
                }
            }
        }
        require(differences == 24, "mutation not detected");
        std::cout << "PASS arms=3 draws_per_arm=32 words=1920 sorted_differences=0 mutation_differences="
                  << differences << "\n";
    }
};
} // namespace root_order

int main(int argc, char** argv) try {
    select_raw::require(argc == 2 && std::string(argv[1]) == "--verify", "usage: replay.exe --verify");
    root_order::Trial trial;
    trial.run();
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
