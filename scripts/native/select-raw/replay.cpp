// Independent bounded gather comparator. No window, swapchain or title data.
#if defined(PUFFIN_STRIDE)
#include "../guarded-stride/fixture.hpp"
#else
#include "fixture.hpp"
#endif
#include "vs.hpp"
#include "native.hpp"

namespace select_raw {
using Order = std::array<U, arms>;
constexpr std::array<Order, 6> orders{{
    {0,1,2}, {1,2,0}, {2,0,1}, {2,1,0}, {1,0,2}, {0,2,1}
}};
constexpr U samples = arms * cases;
constexpr DXGI_FORMAT outputFormat = DXGI_FORMAT_R32G32B32A32_UINT;
constexpr DXGI_FORMAT inputFormat = DXGI_FORMAT_R32_FLOAT;
constexpr auto pixelState = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
constexpr auto asTarget = D3D12_RESOURCE_STATE_RENDER_TARGET;
constexpr auto source = D3D12_RESOURCE_STATE_COPY_SOURCE;
constexpr auto dest = D3D12_RESOURCE_STATE_COPY_DEST;
constexpr auto srv = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS;

struct Trial : Context {
    const Fixture& inputs;
    Resource data, selection, output, check, counters;
    Heap views, targets;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pso[arms];
    ComPtr<ID3D12QueryHeap> stats, times;

    explicit Trial(const Fixture& files) : inputs(files) {
        data = buffer(inputs.raw.size(), D3D12_HEAP_TYPE_DEFAULT, dest);
        selection = direct ? buffer(inputs.selectionBytes().size(), D3D12_HEAP_TYPE_DEFAULT, dest)
                           : image(width, height, inputFormat, false);
        output = image(width, height, outputFormat, true);
        check = buffer(samples * frame, D3D12_HEAP_TYPE_READBACK, dest);
        counters = buffer(samples * sizeof(Stats), D3D12_HEAP_TYPE_READBACK, dest);
        static_assert(sizeof(Stats) >= 2 * sizeof(UINT64));
        const D3D12_QUERY_HEAP_DESC counts{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, samples, 0};
        const D3D12_QUERY_HEAP_DESC ticks{D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2 * samples, 0};
        ok(device->CreateQueryHeap(&counts, IID_PPV_ARGS(&stats)), "stats");
        ok(device->CreateQueryHeap(&ticks, IID_PPV_ARGS(&times)), "times");
        auto bytes = upload(inputs.raw);
        auto texels = upload(inputs.selectionBytes());
        list->CopyBufferRegion(data.Get(), 0, bytes.Get(), 0, inputs.raw.size());
        if constexpr (direct) {
            list->CopyBufferRegion(selection.Get(), 0, texels.Get(), 0, inputs.selectionBytes().size());
        } else {
            const auto to = texel(selection.Get());
            const auto from = linear(texels.Get(), layout(selection.Get(), width * sizeof(float)));
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        }
        transition(data.Get(), dest, pixelState);
        transition(selection.Get(), dest, pixelState);
        finish();
        bind();
        compile();
    }

    void bind() {
        views = heap(srv, direct ? 6u : 2u);
        targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
        device->CreateRenderTargetView(output.Get(), nullptr, targets->GetCPUDescriptorHandleForHeapStart());
        D3D12_SHADER_RESOURCE_VIEW_DESC desc{};
        desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
        desc.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        desc.Buffer.NumElements = words;
        desc.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
        auto h = views->GetCPUDescriptorHandleForHeapStart();
        if constexpr (direct) {
            const auto step = device->GetDescriptorHandleIncrementSize(srv);
            // Slot zero stays null. The four record views vary in length
            // on one allocation so physical ends cannot mask a bounds bug.
            device->CreateShaderResourceView(nullptr, &desc, h);
            h.ptr += step;
            desc.Buffer.NumElements = pixels;
            device->CreateShaderResourceView(selection.Get(), &desc, h);
            for (U size : {4096u, 4095u, 23u, 22u}) {
                h.ptr += step;
                desc.Buffer.NumElements = size;
                device->CreateShaderResourceView(data.Get(), &desc, h);
            }
            D3D12_ROOT_PARAMETER1 b{};
            b.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            b.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            b.Constants = {0, 0, 4};
            D3D12_VERSIONED_ROOT_SIGNATURE_DESC layoutDesc{};
            layoutDesc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
            layoutDesc.Desc_1_1 = {1, &b, 0, nullptr,
                D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
            ComPtr<ID3DBlob> binary, diagnostics;
            ok(D3D12SerializeVersionedRootSignature(&layoutDesc, &binary, &diagnostics), "indexed layout");
            ok(device->CreateRootSignature(0, binary->GetBufferPointer(), binary->GetBufferSize(),
                                           IID_PPV_ARGS(&root)), "indexed root");
            return;
        }
        device->CreateShaderResourceView(data.Get(), &desc, h);
        h.ptr += device->GetDescriptorHandleIncrementSize(srv);
        device->CreateShaderResourceView(selection.Get(), nullptr, h);

        // Version 1.0 table descriptors preserve bounded SRV behavior.
        D3D12_DESCRIPTOR_RANGE range{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 3, 2, 0};
        D3D12_ROOT_PARAMETER params[2]{};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        params[0].DescriptorTable = {1, &range};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        params[1].Constants = {0, 0, 4};
        D3D12_STATIC_SAMPLER_DESC sampler{};
        sampler.Filter = D3D12_FILTER_MIN_MAG_MIP_POINT;
        sampler.AddressU = sampler.AddressV = sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sampler.MaxAnisotropy = 1;
        sampler.ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        sampler.MaxLOD = D3D12_FLOAT32_MAX;
        sampler.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        sampler.RegisterSpace = 2;
        const D3D12_ROOT_SIGNATURE_DESC d{2, params, 1, &sampler, D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> serialized, error;
        ok(D3D12SerializeRootSignature(&d, D3D_ROOT_SIGNATURE_VERSION_1, &serialized, &error), "layout");
        ok(device->CreateRootSignature(0, serialized->GetBufferPointer(), serialized->GetBufferSize(),
                                       IID_PPV_ARGS(&root)), "root");
    }

    void compile() {
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d{};
        d.pRootSignature = root.Get();
        d.VS = {vertex_shader, sizeof(vertex_shader)};
        d.SampleMask = UINT32_MAX;
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        d.SampleDesc.Count = 1;
        d.NumRenderTargets = 1;
        d.RTVFormats[0] = outputFormat;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.RasterizerState.DepthClipEnable = TRUE;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        const D3D12_SHADER_BYTECODE shaders[] = {
            {inputs.control.data(), inputs.control.size()},
            {inputs.candidate.data(), inputs.candidate.size()},
            {native_shader, sizeof(native_shader)}
        };
        for (U i = 0; i < arms; ++i) {
            d.PS = shaders[i];
            std::cout << "pipeline=" << i << " bytes=" << d.PS.BytecodeLength << " sha256="
                      << digest({static_cast<const unsigned char*>(d.PS.pShaderBytecode), d.PS.BytecodeLength})
                      << "\n";
            ok(device->CreateGraphicsPipelineState(&d, IID_PPV_ARGS(&pso[i])), "pixel pipeline");
        }
    }

    void start() {
        const D3D12_VIEWPORT view{0, 0, float(width), float(height), 0, 1};
        const D3D12_RECT scissor{0, 0, width, height};
        list->RSSetViewports(1, &view);
        list->RSSetScissorRects(1, &scissor);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D12DescriptorHeap* heaps[] = {views.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->SetGraphicsRootSignature(root.Get());
        if constexpr (!direct)
            list->SetGraphicsRootDescriptorTable(0, views->GetGPUDescriptorHandleForHeapStart());
        const auto h = targets->GetCPUDescriptorHandleForHeapStart();
        list->OMSetRenderTargets(1, &h, FALSE, nullptr);
    }
    void select(U n, U arm) {
        list->SetPipelineState(pso[arm].Get());
        list->SetGraphicsRoot32BitConstants(direct ? 0u : 1u, 4, inputs.constants.data() + n * sizeof(Pixel), 0);
    }
    Bytes copy(Resource& r, size_t count) {
        Bytes out(count);
        void* src = nullptr;
        D3D12_RANGE range{0, count}, none{};
        ok(r->Map(0, &range, &src), "download");
        std::memcpy(out.data(), src, count);
        r->Unmap(0, &none);
        return out;
    }

    void verify() {
        start();
        auto f = layout(output.Get(), width * sizeof(Pixel));
        const auto src = texel(output.Get());
        for (U i = 0; i < samples; ++i) {
            select(i / arms, i % arms);
            const float poison[4] = {123, 213, 39, 28};
            const float clear[4]{};
            list->ClearRenderTargetView(targets->GetCPUDescriptorHandleForHeapStart(), direct ? clear : poison, 0, nullptr);
            list->BeginQuery(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            list->DrawInstanced(3, 1, 0, 0);
            list->EndQuery(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, i);
            transition(output.Get(), asTarget, source);
            f.Offset = UINT64(i) * frame;
            const auto dst = linear(check.Get(), f);
            list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
            transition(output.Get(), source, asTarget);
        }
        list->ResolveQueryData(stats.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0, samples, counters.Get(), 0);
        finish();
        const auto confirmations = copy(counters, samples * sizeof(Stats));
        const auto results = copy(check, samples * frame);
        for (U i = 0; i < samples; ++i) {
            const auto count = get<Stats>(confirmations.data(), i);
            const auto expected = inputs.expected.data() + (i / arms) * frame;
            const auto got = results.data() + i * frame;
            if (std::memcmp(expected, got, frame)) {
                const auto difference = std::mismatch(expected, expected + frame, got);
                const auto offset = (difference.first - expected) / sizeof(U);
                std::cerr << "case=" << i / arms << " arm=" << i % arms << " word=" << offset
                          << " want=" << get<U>(expected, offset) << " got=" << get<U>(got, offset) << "\n";
                throw std::runtime_error("pixel mismatch");
            }
            if (count.PSInvocations != pixels || count.IAPrimitives != 1 || count.IAVertices != 3) {
                std::cerr << "case=" << i / arms << " arm=" << i % arms << " ps=" << count.PSInvocations
                          << " prim=" << count.IAPrimitives << " verts=" << count.IAVertices << "\n";
                throw std::runtime_error("pipeline statistics");
            }
        }
        std::cout << "exact_frames=" << samples << " pixels_each=" << pixels
                  << " sha256=" << digest(results) << "\n" << std::flush;
    }

    void measure() {
        constexpr U draws = 32;
        // No copies, clears, pipeline statistics or CPU waits between timed draws.
        // Rotate case start to avoid associating a particular input with queue wakeup.
        for (U block = 0; block < orders.size(); ++block) {
            const auto index = [block](U i) { return ((i / arms) + 5 * block) % cases; };
            start();
            for (U i = 0; i < samples; ++i) {
                select(index(i), orders[block][i % arms]);
                list->EndQuery(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, i * 2);
                for (U j = 0; j < draws; ++j) list->DrawInstanced(3, 1, 0, 0);
                list->EndQuery(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, i * 2 + 1);
            }
            list->ResolveQueryData(times.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2 * samples, counters.Get(), 0);
            finish();
            const auto readback = copy(counters, samples * 2 * sizeof(UINT64));
            UINT64 last = 0;
            for (U i = 0; i < samples; ++i) {
                const auto t0 = get<UINT64>(readback.data(), 2 * i);
                const auto t1 = get<UINT64>(readback.data(), 2 * i + 1);
                require(t0 >= last && t1 > t0, "timestamps");
                last = t1;
                std::cout << "block=" << block << " slot=" << i << " case=" << index(i)
                          << " arm=" << orders[block][i % arms] << " draws=" << draws
                          << " from=" << t0 << " to=" << t1 << "\n";
            }
        }
    }
};
} // namespace select_raw

int wmain(int argc, wchar_t** argv) try {
    using namespace select_raw;
    require(argc == 3, "usage: replay --cpu|--gpu|--measure FIXTURE_DIR");
    const std::wstring mode = argv[1];
    require(mode == L"--cpu" || mode == L"--gpu" || mode == L"--measure", "mode");
    Fixture files(argv[2]);
    if (mode != L"--cpu") {
        Trial t(files);
        t.verify();
        if (mode == L"--measure") {
            t.measure();
            t.verify();
        }
    }
    std::cout << "complete\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << "refused: " << e.what() << "\n";
    return 1;
}
