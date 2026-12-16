// Standalone D3D12 correctness fixture. Use only locally compiled record shaders.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <optional>
#include <sstream>
#include <string_view>
#include "oracle.hpp"

using namespace packed;
using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;

static void ok(HRESULT hr, const char* what) {
    if (FAILED(hr)) {
        std::ostringstream error;
        error << what << " (0x" << std::hex << U(hr) << ")";
        throw std::runtime_error(error.str());
    }
}

static D3D12_RESOURCE_BARRIER transition(ID3D12Resource* buffer,
    D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b{};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition = {buffer, 0, before, after};
    return b;
}

class Fixture {
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> alloc;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12DescriptorHeap> heap;
    std::array<ComPtr<ID3D12PipelineState>, 2> pipelines;
    Resource ids, records, jobs, clear, target, readback;
    UINT64 signal = 0;
    static constexpr UINT64 bytes = traceWords * sizeof(U);

    Resource make(D3D12_HEAP_TYPE type, UINT64 size, D3D12_RESOURCE_STATES state,
                  D3D12_RESOURCE_FLAGS flags = D3D12_RESOURCE_FLAG_NONE) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = type;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        desc.Width = size;
        desc.Height = desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.SampleDesc.Count = 1;
        desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        desc.Flags = flags;
        Resource r;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state,
            nullptr, IID_PPV_ARGS(&r)), "buffer");
        return r;
    }

    Resource upload(const Words& data) {
        const size_t size = data.size() * sizeof(U);
        auto buffer = make(D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ);
        void* mapped = nullptr;
        const D3D12_RANGE empty{};
        ok(buffer->Map(0, &empty, &mapped), "upload map");
        std::memcpy(mapped, data.data(), size);
        buffer->Unmap(0, nullptr);
        return buffer;
    }

    void signatures(bool compiler) {
        // Version 1.0 keeps descriptor bounds checks. Root SRVs would have
        // no declared end and would make the shortened-view tests unsafe.
        D3D12_DESCRIPTOR_RANGE ranges[] = {
            // The compiler's table_srv_handle emits t0..2 space2 and
            // root_uav_handle emits u0 space1. Use the exact same raw
            // descriptors as HLSL. Only the register spaces change.
            {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 0, compiler ? 2u : 0u, 0},
            {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, compiler ? 1u : 0u, 3},
        };
        D3D12_ROOT_PARAMETER parameter{};
        parameter.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        parameter.DescriptorTable = {2, ranges};
        D3D12_ROOT_SIGNATURE_DESC desc{1, &parameter, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> blob;
        ok(D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &blob, nullptr),
            "serialize root signature");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
            IID_PPV_ARGS(&root)), "root signature");
        D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 4,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        ok(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)), "descriptor heap");
    }

    void pipeline(const wchar_t* path, U variant) {
        std::ifstream f(std::filesystem::path(path), std::ios::binary | std::ios::ate);
        const std::streamoff n = f.tellg();
        check(n > 32 && n <= (1 << 20), "missing or oversized shader");
        std::vector<char> code(static_cast<size_t>(n));
        f.seekg(0);
        check(f.read(code.data(), n).good() && std::memcmp(code.data(), "DXBC", 4) == 0,
            "invalid shader container");
        D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = root.Get();
        desc.CS = {code.data(), code.size()};
        ok(device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&pipelines[variant])), "compute PSO");
    }

    void dispatch(U variant) {
        ok(alloc->Reset(), "allocator reset");
        ok(list->Reset(alloc.Get(), pipelines[variant].Get()), "list reset");
        auto barrier = [&](D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
            const auto b = transition(target.Get(), before, after);
            list->ResourceBarrier(1, &b);
        };
        list->CopyBufferRegion(target.Get(), 0, clear.Get(), 0, bytes);
        barrier(D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        ID3D12DescriptorHeap* heaps[] = {heap.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->SetComputeRootSignature(root.Get());
        list->SetComputeRootDescriptorTable(0, heap->GetGPUDescriptorHandleForHeapStart());
        list->Dispatch(1, 1, 1);
        barrier(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(readback.Get(), 0, target.Get(), 0, bytes);
        // All buffers decay to COMMON when this execution completes.
        barrier(D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        ok(list->Close(), "close");
        ID3D12CommandList* lists[] = {list.Get()};
        queue->ExecuteCommandLists(1, lists);
        ok(queue->Signal(fence.Get(), ++signal), "signal");
        // A null event requests synchronous completion. No descriptors,
        // uploads or allocators are recycled until this fence succeeds.
        ok(fence->SetEventOnCompletion(signal, nullptr), "wait");
        ok(device->GetDeviceRemovedReason(), "device removed");
        check(fence->GetCompletedValue() == signal, "unexpected fence");
    }

public:
    Fixture(const Inputs& input, const wchar_t* control, const wchar_t* trial, bool compiler) {
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> adapter;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(adapter->GetDesc1(&info), "adapter description");
        check(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software device refused");
        std::wcerr << L"adapter=" << info.Description << L"\n";
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&alloc)), "allocator");
        ok(device->CreateCommandList(0, q.Type, alloc.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(list->Close(), "initial close");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        signatures(compiler);
        pipeline(control, 0);
        pipeline(trial, 1);
        ids = upload(input.ids);
        records = upload(input.records);
        jobs = upload(input.jobs);
        clear = upload(Words(traceWords, sentinel));
        target = make(D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_STATE_COMMON,
                      D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        readback = make(D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_STATE_COPY_DEST);
    }

    void run(const Inputs& input, const View& view, const Words& expected) {
        if (view.mutate) ids = upload(input.ids);
        auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
        const auto step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        auto srv = [&](const Resource& r, U words) {
            check((prefix + UINT64(words)) * 4 <= r->GetDesc().Width, "invalid view");
            D3D12_SHADER_RESOURCE_VIEW_DESC desc{};
            desc.Format = DXGI_FORMAT_R32_TYPELESS;
            desc.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            desc.Buffer.FirstElement = words ? prefix : 0;
            desc.Buffer.NumElements = std::max(1u, words);
            desc.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
            device->CreateShaderResourceView(words ? r.Get() : nullptr, &desc, cpu);
            cpu.ptr += step;
        };
        srv(ids, view.idCount);
        srv(records, view.recordCount);
        srv(jobs, jobWords);
        D3D12_UNORDERED_ACCESS_VIEW_DESC desc{};
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
        desc.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        desc.Buffer.NumElements = traceWords;
        desc.Buffer.Flags = D3D12_BUFFER_UAV_FLAG_RAW;
        device->CreateUnorderedAccessView(target.Get(), nullptr, &desc, cpu);
        for (U variant = 0; variant < 2; ++variant) {
            dispatch(variant);
            void* mapped = nullptr;
            const D3D12_RANGE read{0, bytes}, empty{};
            ok(readback->Map(0, &read, &mapped), "readback map");
            const auto* words = static_cast<const U*>(mapped);
            const auto match = std::mismatch(expected.begin(), expected.end(), words);
            const auto i = static_cast<size_t>(match.first - expected.begin());
            const U value = i < expected.size() ? words[i] : 0;
            readback->Unmap(0, &empty);
            if (i != expected.size()) {
                std::cerr << "case=" << view.name << " variant=" << (variant ? "trial" : "control")
                    << " lane=" << i / (16 * visits) << " iteration=" << i / 16 % visits
                    << " column=" << i % 16 << " expected=" << expected[i] << " actual=" << value << "\n";
                throw std::runtime_error("GPU result differs from oracle");
            }
        }
    }
};

int wmain(int argc, wchar_t** argv) try {
    const bool compiler = argc == 5 && std::wstring_view(argv[1]) == L"--compiler";
    const bool gpu = compiler || (argc == 5 && std::wstring_view(argv[1]) == L"--gpu");
    check(gpu || (argc == 3 && std::wstring_view(argv[1]) == L"--cpu"),
          "usage: packed --cpu seed | --gpu seed scalar.dxil native.dxil | --compiler seed base.dxil packed.dxil");
    const std::wstring seedText(argv[2]);
    check(!seedText.empty() && seedText.find_first_not_of(L"0123456789") == std::wstring::npos,
          "expected decimal seed");
    const auto n = std::stoull(seedText);
    check(n <= UINT32_MAX, "seed must fit one DWORD");
    Inputs input{U(n)};
    const auto cases = views();
    const auto full = reference(input, cases.front());
    checkCoverage(input, full);
    std::optional<Fixture> fixture;
    if (gpu) fixture.emplace(input, argv[3], argv[4], compiler);
    UINT64 active = 0;
    for (const View& view : cases) {
        if (view.mutate) input.ids[prefix] ^= 1;
        const auto expected = reference(input, view);
        if (view.mutate) {
            check(expected[0] == (full[0] ^ 1) && std::equal(full.begin() + 16, full.end(),
                expected.begin() + 16), "single-byte substitution control");
        }
        for (U i = 0; i < traceWords; i += 16) active += expected[i] != sentinel;
        if (fixture) fixture->run(input, view, expected);
    }
    std::cout << "pass mode=" << (compiler ? "compiler" : gpu ? "hlsl" : "cpu")
              << " seed=" << n << " cases=" << cases.size() << " active_visits=" << active
              << " checked_words_per_arm=" << cases.size() * traceWords
              << " gpu_arms=" << (gpu ? 2 : 0) << " substitution=detected\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << "fixture failed: " << e.what() << "\n";
    return 1;
}
