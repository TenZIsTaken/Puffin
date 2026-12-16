// Standalone synthetic D3D12 draw submission comparison. No window or guest.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <realtimeapiset.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <chrono>
#include <climits>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include <string_view>
#include "oracle.hpp"
#include "pipelines.hpp"

using namespace tiles;
using Resource = ComPtr<ID3D12Resource>;
using Clock = std::chrono::steady_clock;
using Statistics = D3D12_QUERY_DATA_PIPELINE_STATISTICS;

static std::string sha(const void* data, U bytes) {
    Byte hash[32]{};
    check(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<PUCHAR>(
        static_cast<const Byte*>(data)), bytes, hash, sizeof(hash)) == 0, "SHA-256");
    std::string text;
    constexpr char hex[] = "0123456789abcdef";
    for (Byte b : hash) {
        text.push_back(hex[b >> 4]);
        text.push_back(hex[b & 15]);
    }
    return text;
}

struct Sample {
    U64 ns = 0, uploadNs = 0, cycles = 0, ticks = 0;
    U bytes = 0, calls = 0, constants = 0, cbvs = 0, srvs = 0, words = 0;

    void validate(Arm a) const {
        constexpr U writes[] = {0, 0, 327680, 458752, 393216};
        constexpr U blocks[] = {2 * draws, draws, 0, 0, 0};
        check(bytes == writes[a] && calls == (a == Native ? 1u : draws)
              && constants == blocks[a] && words == (a <= Combined ? 20 * draws : 0)
              && cbvs == (a == Cbv || a == Indexed ? draws : 0)
              && srvs == (a == Native ? 2u : a == Indexed ? 0u : 4 * draws), "command accounting");
    }
};

struct Upload {
    Resource resource;
    Byte* mapped = nullptr;
    U64 gpu = 0;
    ~Upload() { if (mapped) resource->Unmap(0, nullptr); }
};

class Device {
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    U64 signal = 0, hz = 0;
    ComPtr<ID3D12DescriptorHeap> heap, rtvs;
    ComPtr<ID3D12QueryHeap> queries;
    Resource answers, target, readback, raw;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    D3D12_CPU_DESCRIPTOR_HANDLE rtv{};
    Pipeline pipelines[Count];
    Upload uploads[Count];
    U64 rawBase = 0;
    bool measuring;

    template<typename T> void feature(D3D12_FEATURE type, T& value) {
        ok(device->CheckFeatureSupport(type, &value, UINT(sizeof(T))), "device feature");
    }

    void initialize() {
        check(!GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version"), "native Windows required");
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> gpu;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&gpu)), "preferred adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(gpu->GetDesc1(&info), "adapter identity");
        check(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software device refused");
        std::wcerr << L"adapter=" << info.Description << L"\n";
        ok(D3D12CreateDevice(gpu.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        D3D12_FEATURE_DATA_ROOT_SIGNATURE version{D3D_ROOT_SIGNATURE_VERSION_1_1};
        D3D12_FEATURE_DATA_FORMAT_SUPPORT format{DXGI_FORMAT_R32G32B32A32_UINT};
        feature(D3D12_FEATURE_D3D12_OPTIONS, opts);
        feature(D3D12_FEATURE_SHADER_MODEL, model);
        feature(D3D12_FEATURE_ROOT_SIGNATURE, version);
        feature(D3D12_FEATURE_FORMAT_SUPPORT, format);
        check(opts.ResourceBindingTier >= D3D12_RESOURCE_BINDING_TIER_3 &&
              model.HighestShaderModel >= D3D_SHADER_MODEL_6_6 &&
              version.HighestVersion >= D3D_ROOT_SIGNATURE_VERSION_1_1 &&
              (format.Support1 & D3D12_FORMAT_SUPPORT1_RENDER_TARGET), "binding or output support");
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(list->Close(), "initial close");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        check(event != nullptr, "event");
        ok(queue->GetTimestampFrequency(&hz), "clock");
        check(hz && hz <= UINT64_MAX / 30, "invalid direct queue clock");
        std::cout << "device vendor=" << info.VendorId << " device=" << info.DeviceId
                  << " luid_high=" << info.AdapterLuid.HighPart << " luid_low=" << info.AdapterLuid.LowPart
                  << " queue=direct timestamp_hz=" << hz << '\n';
    }

    Resource make(D3D12_HEAP_TYPE heapType, D3D12_RESOURCE_STATES state, U bytes, bool texture = false) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = heapType;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension = texture ? D3D12_RESOURCE_DIMENSION_TEXTURE2D : D3D12_RESOURCE_DIMENSION_BUFFER;
        desc.Width = texture ? side : bytes;
        desc.Height = texture ? side : 1;
        desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.SampleDesc.Count = 1;
        desc.Layout = texture ? D3D12_TEXTURE_LAYOUT_UNKNOWN : D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (texture) {
            desc.Format = DXGI_FORMAT_R32G32B32A32_UINT;
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        }
        Resource result;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state,
            nullptr, IID_PPV_ARGS(&result)), "committed resource");
        return result;
    }

    U64 allocation(const Resource& r) const {
        if (!r) return 0;
        const auto desc = r->GetDesc();
        const auto bytes = device->GetResourceAllocationInfo(0, 1, &desc).SizeInBytes;
        check(bytes && bytes != UINT64_MAX, "allocation info");
        return bytes;
    }

    void upload(Upload& u, U bytes) {
        u.resource = make(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, bytes);
        const D3D12_RANGE empty{};
        void* data = nullptr;
        ok(u.resource->Map(0, &empty, &data), "map upload");
        u.gpu = u.resource->GetGPUVirtualAddress();
        check(data && u.gpu && u.gpu % 256 == 0, "invalid mapping or GPU address");
        u.mapped = static_cast<Byte*>(data);
        std::memset(u.mapped, 0, bytes);
    }

    void begin() {
        ok(allocator->Reset(), "reset allocator");
        ok(list->Reset(allocator.Get(), nullptr), "reset list");
    }

    void submit() {
        ok(list->Close(), "close");
        ID3D12CommandList* lists[] = {list.Get()};
        queue->ExecuteCommandLists(1, lists);
        ok(queue->Signal(fence.Get(), ++signal), "signal");
    }

    void wait() {
        ok(fence->SetEventOnCompletion(signal, event.get()), "arm fence");
        check(WaitForSingleObject(event.get(), 30000) == WAIT_OBJECT_0, "direct queue timeout");
        ok(device->GetDeviceRemovedReason(), "removed device");
        check(fence->GetCompletedValue() == signal, "unexpected fence value");
    }

    void transition(ID3D12Resource* resource, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
        list->ResourceBarrier(1, &barrier);
    }

    void banks(const Image& data) {
        Upload staging;
        upload(staging, rawBytes);
        std::memcpy(staging.mapped, data.data(), rawBytes);
        raw = make(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, rawBytes);
        rawBase = raw->GetGPUVirtualAddress();
        check(rawBase && rawBase % 16 == 0 && rawBase <= UINT64_MAX - rawBytes, "bank alignment");
        begin();
        list->CopyBufferRegion(raw.Get(), 0, staging.resource.Get(), 0, rawBytes);
        transition(raw.Get(), D3D12_RESOURCE_STATE_COPY_DEST,
                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        submit();
        wait();
        const D3D12_DESCRIPTOR_HEAP_DESC desc{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, sources,
                                             D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        ok(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&heap)), "bank descriptors");
        const U step = device->GetDescriptorHandleIncrementSize(desc.Type);
        auto handle = heap->GetCPUDescriptorHandleForHeapStart();
        for (U i = 0; i < sources; ++i) {
            D3D12_SHADER_RESOURCE_VIEW_DESC srv{};
            srv.Format = DXGI_FORMAT_R32_TYPELESS;
            srv.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            srv.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            srv.Buffer.FirstElement = i * bankBytes / 4;
            srv.Buffer.NumElements = bankBytes / 4;
            srv.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
            device->CreateShaderResourceView(raw.Get(), &srv, handle);
            handle.ptr += step;
        }
        std::cout << "banks allocation_bytes=" << allocation(raw) << " staging_setup_bytes="
                  << allocation(staging.resource) << " heap_slots=" << sources << " descriptor_step=" << step << '\n';
    }

    void output() {
        target = make(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_RENDER_TARGET, imageBytes, true);
        const D3D12_DESCRIPTOR_HEAP_DESC desc{D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1,
                                             D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
        ok(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&rtvs)), "RTV heap");
        rtv = rtvs->GetCPUDescriptorHandleForHeapStart();
        device->CreateRenderTargetView(target.Get(), nullptr, rtv);
        const auto texture = target->GetDesc();
        U height = 0;
        U64 pitch = 0, total = 0;
        device->GetCopyableFootprints(&texture, 0, 1, 0, &footprint, &height, &pitch, &total);
        check(height == side && footprint.Offset == 0 && pitch == side * sizeof(Pixel)
              && footprint.Footprint.RowPitch == pitch && total == imageBytes, "unexpected target footprint");
        readback = make(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, imageBytes);
        D3D12_QUERY_HEAP_DESC q{};
        q.Type = measuring ? D3D12_QUERY_HEAP_TYPE_TIMESTAMP : D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS;
        q.Count = measuring ? 2 : 1;
        ok(device->CreateQueryHeap(&q, IID_PPV_ARGS(&queries)), "query heap");
        answers = make(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, sizeof(Statistics));
        std::cout << "output target_allocation=" << allocation(target) << " readback_allocation=" << allocation(readback)
                  << " query_readback_allocation=" << allocation(answers) << '\n';
    }

    // Auxiliary lists and complete readbacks stay outside both clocks.
    void compare(const Image* expected) {
        begin();
        if (!expected) {
            constexpr float clear[4]{};
            list->ClearRenderTargetView(rtv, clear, 0, nullptr);
        }
        transition(target.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
        src.pResource = target.Get();
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.pResource = readback.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = footprint;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        transition(target.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
        submit();
        wait();
        void* ptr = nullptr;
        const D3D12_RANGE read{0, imageBytes}, empty{};
        ok(readback->Map(0, &read, &ptr), "map target");
        check(ptr != nullptr, "missing readback");
        const auto data = static_cast<const Byte*>(ptr);
        for (U i = 0; i < side * side; ++i) {
            Pixel actual{};
            std::memcpy(actual.data(), data + i * sizeof(Pixel), sizeof(Pixel));
            const Pixel wanted = expected ? (*expected)[i] : Pixel{};
            if (actual != wanted) {
                readback->Unmap(0, &empty);
                const auto lane = std::mismatch(actual.begin(), actual.end(), wanted.begin()).first - actual.begin();
                std::cerr << "phase=" << (expected ? "render" : "clear") << " x=" << i % side << " y=" << i / side
                          << " channel=" << lane << " expected=" << wanted[lane] << " actual=" << actual[lane] << '\n';
                throw std::runtime_error("output mismatch");
            }
        }
        readback->Unmap(0, &empty);
    }

    template<typename T> T query() const {
        void* ptr = nullptr;
        const D3D12_RANGE read{0, sizeof(T)}, empty{};
        ok(answers->Map(0, &read, &ptr), "map results");
        check(ptr != nullptr, "missing query answers");
        T result{};
        std::memcpy(&result, ptr, sizeof(T));
        answers->Unmap(0, &empty);
        return result;
    }

    template<Arm A> void commands(const Rows& rows, Sample& s) {
        if constexpr (A == Indexed) {
            ID3D12DescriptorHeap* heaps[] = {heap.Get()};
            list->SetDescriptorHeaps(1, heaps);
        }
        list->SetGraphicsRootSignature(pipelines[A].root.Get());
        list->SetPipelineState(pipelines[A].state.Get());
        const D3D12_VIEWPORT viewport{0, 0, float(side), float(side), 0, 1};
        const D3D12_RECT scissor{0, 0, LONG(side), LONG(side)};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &scissor);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        if constexpr (A == Native) {
            list->SetGraphicsRootShaderResourceView(0, uploads[A].gpu);
            list->SetGraphicsRootShaderResourceView(1, rawBase);
            s.srvs += 2;
            list->DrawInstanced(4, draws, 0, 0);
            ++s.calls;
        } else {
            for (U i = 0; i < draws; ++i) {
                if constexpr (A == Split) {
                    list->SetGraphicsRoot32BitConstants(0, 8, rows[i].data(), 0);
                    list->SetGraphicsRoot32BitConstants(1, 12, rows[i].data() + 8, 0);
                    s.constants += 2;
                    s.words += 20;
                } else if constexpr (A == Combined) {
                    list->SetGraphicsRoot32BitConstants(0, 20, rows[i].data(), 0);
                    ++s.constants;
                    s.words += 20;
                } else {
                    list->SetGraphicsRootConstantBufferView(0, uploads[A].gpu + i * stride);
                    ++s.cbvs;
                }
                if constexpr (A != Indexed) {
                    for (U slot = 0; slot < sources; ++slot) {
                        list->SetGraphicsRootShaderResourceView((A == Split ? 2u : 1u) + slot,
                                                               rawBase + rows[i][20 + slot]);
                        ++s.srvs;
                    }
                }
                list->DrawInstanced(4, 1, 0, 0);
                ++s.calls;
            }
        }
    }

    static U64 cycles() {
        ULONG64 value = 0;
        check(QueryThreadCycleTime(GetCurrentThread(), &value) != 0, "thread cycles");
        return value;
    }

public:
    Device(const Image& data, bool measure) : measuring(measure) {
        initialize();
        banks(data);
        output();
        for (U i = 0; i < Count; ++i) {
            pipelines[i].build(device.Get(), Arm(i));
            const U bytes = i < Cbv ? 0 : i == Native ? instanceBytes : recordBytes;
            if (bytes) upload(uploads[i], bytes);
            std::cout << "arm=" << names[i] << " root_dwords=" << pipelines[i].dwords
                      << " upload_capacity=" << bytes << " upload_allocation=" << allocation(uploads[i].resource) << '\n';
        }
    }

    Sample run(Arm a, const Rows& rows, const Image& expected) {
        compare(nullptr);
        Sample s;
        const U64 first = measuring ? cycles() : 0;
        const auto start = Clock::now();
        auto staged = start;
        if (a >= Cbv) {
            s.bytes = publish(a, rows, uploads[a].mapped);
            staged = Clock::now();
        }
        begin();
        if (measuring) list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
        else list->BeginQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0);
        switch (a) {
            case Split: commands<Split>(rows, s); break;
            case Combined: commands<Combined>(rows, s); break;
            case Cbv: commands<Cbv>(rows, s); break;
            case Indexed: commands<Indexed>(rows, s); break;
            case Native: commands<Native>(rows, s); break;
            default: throw std::runtime_error("unknown arm");
        }
        if (measuring) {
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, answers.Get(), 0);
        } else {
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0);
            list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0, 1, answers.Get(), 0);
        }
        submit();
        const auto end = Clock::now();
        const U64 last = measuring ? cycles() : 0;
        wait();
        s.validate(a);
        if (measuring) {
            const auto pair = query<std::array<U64, 2>>();
            check(pair[1] > pair[0] && pair[1] - pair[0] <= 30 * hz, "invalid GPU timestamps");
            check(last > first && end > staged && (s.bytes == 0 || staged > start), "invalid CPU clocks");
            s.ticks = pair[1] - pair[0];
            s.ns = U64(std::chrono::duration_cast<std::chrono::nanoseconds>(end - start).count());
            s.uploadNs = U64(std::chrono::duration_cast<std::chrono::nanoseconds>(staged - start).count());
            s.cycles = last - first;
        } else {
            const auto stats = query<Statistics>();
            std::cout << "statistics arm=" << names[a] << " vertices=" << stats.IAVertices
                      << " primitives=" << stats.IAPrimitives << " vs=" << stats.VSInvocations
                      << " ps=" << stats.PSInvocations << '\n';
            check(stats.IAVertices == draws * 4 && stats.IAPrimitives == draws * 2
                  && stats.VSInvocations && stats.PSInvocations >= covered, "missing raster work");
        }
        compare(&expected);
        return s;
    }
};

static U decimal(std::wstring_view text) {
    check(!text.empty() && text.size() <= 10 && text.find_first_not_of(L"0123456789") == text.npos,
          "expected decimal integer");
    const auto number = std::stoull(std::wstring(text));
    check(number <= UINT32_MAX, "integer overflow");
    return U(number);
}

int wmain(int argc, wchar_t** argv) try {
    const bool cpu = argc == 3 && std::wstring_view(argv[1]) == L"--cpu";
    const bool gpu = argc == 3 && std::wstring_view(argv[1]) == L"--gpu";
    const bool measure = argc == 4 && std::wstring_view(argv[1]) == L"--measure";
    check(cpu || gpu || measure, "usage: replay --cpu seed | --gpu seed | --measure seed blocks");
    const U seed = decimal(argv[2]);
    const U blocks = measure ? decimal(argv[3]) : 0;
    check(!measure || (blocks >= 1 && blocks <= 3), "expected 1..3 blocks");
    verifyOrder();
    const auto data = materials(seed);
    std::cout << "synthetic seed=" << seed << " blocks=" << blocks << " tiles=" << draws
              << " covered=" << covered << " pixels=" << side * side << " bank_bytes=" << rawBytes
              << " bank_sha256=" << sha(data.data(), rawBytes) << '\n';
    std::unique_ptr<Device> device;
    U samples = 0, verified = 0, coarse = 0;
    for (U pass = 0; pass <= 10 * blocks; ++pass) {
        const auto rows = inputs(seed, pass);
        const auto expected = reference(rows, data);
        verifyPacking(rows);
        std::cout << "scene pass=" << pass << " rows_sha256=" << sha(rows.data(), instanceBytes)
                  << " expected_sha256=" << sha(expected.data(), imageBytes) << '\n';
        if (cpu) break;
        if (!device) device = std::make_unique<Device>(data, measure);
        for (U position = 0; position < Count; ++position) {
            const Arm a = order(pass, position);
            Sample s;
            try {
                s = device->run(a, rows, expected);
            } catch (...) {
                std::cerr << "failed pass=" << pass << " position=" << position << " arm=" << names[a] << '\n';
                throw;
            }
            ++verified;
            std::cout << (pass ? "sample" : measure ? "warm" : "verified")
                      << " pass=" << pass << " position=" << position << " arm=" << names[a]
                      << " draws=" << s.calls << " constants=" << s.constants << " inline_dwords=" << s.words
                      << " cbvs=" << s.cbvs << " srvs=" << s.srvs << " upload_bytes=" << s.bytes;
            if (pass) {
                ++samples;
                coarse += s.ticks < 32;
                std::cout << " cpu_ns=" << s.ns << " upload_ns=" << s.uploadNs
                          << " record_submit_ns=" << s.ns - s.uploadNs << " thread_cycles=" << s.cycles
                          << " direct_ticks=" << s.ticks << " coarse=" << (s.ticks < 32);
            }
            std::cout << '\n';
        }
    }
    check(verified == (cpu ? 0u : Count * (1 + 10 * blocks)) && samples == 10 * blocks * Count,
          "incomplete comparison");
    std::cout << "pass mode=" << (cpu ? "cpu" : gpu ? "gpu" : "measure") << " seed=" << seed
              << " verified=" << verified << " samples=" << samples << " coarse_samples=" << coarse << '\n';
    return 0;
} catch (const std::exception& error) {
    std::cerr << "draw record replay failed: " << error.what() << '\n';
    return 1;
}
