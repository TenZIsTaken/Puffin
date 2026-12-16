#pragma once
// Headless D3D12 command context for the bounded SRV selection fixture.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <array>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <memory>
#include <span>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

namespace select_raw {
using Microsoft::WRL::ComPtr;
using U = std::uint32_t;
using Bytes = std::vector<unsigned char>;
using Resource = ComPtr<ID3D12Resource>;
using Heap = ComPtr<ID3D12DescriptorHeap>;

inline void require(bool ok, const char* why) {
    if (!ok) throw std::runtime_error(why);
}
inline void ok(HRESULT hr, const char* action) {
    if (FAILED(hr)) {
        std::ostringstream out;
        out << action << " failed 0x" << std::hex << U(hr);
        throw std::runtime_error(out.str());
    }
}

inline std::string digest(std::span<const unsigned char> data) {
    unsigned char hash[32]{};
    require(data.size() <= UINT32_MAX &&
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<PUCHAR>(data.data()),
                   ULONG(data.size()), hash, sizeof(hash)) == 0, "SHA256");
    std::string result;
    for (auto value : hash) {
        constexpr char hex[] = "0123456789abcdef";
        result.push_back(hex[value >> 4]);
        result.push_back(hex[value & 15]);
    }
    return result;
}

inline Bytes read(const std::filesystem::path& path, size_t limit) {
    const auto size = std::filesystem::file_size(path);
    require(size && size <= limit, "payload size");
    Bytes data(size);
    std::ifstream f(path, std::ios::binary);
    require(bool(f.read(reinterpret_cast<char*>(data.data()), std::streamsize(size))) &&
            f.peek() == EOF, "payload read");
    return data;
}

struct Context {
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    UINT64 sent = 0, hz = 0;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};

    Context() {
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> adapter;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                              IID_PPV_ARGS(&adapter)), "hardware");
        DXGI_ADAPTER_DESC1 desc{};
        ok(adapter->GetDesc1(&desc), "adapter description");
        require(desc.VendorId == 0x10de && desc.DeviceId == 0x2c05 &&
                !(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "unexpected adapter");
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_1, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_D3D12_OPTIONS1 options{};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, &options, sizeof(options)), "waves");
        require(options.WaveLaneCountMin == 32 && options.WaveLaneCountMax == 32, "wave32 required");
        const D3D12_COMMAND_QUEUE_DESC q{};
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(queue->GetTimestampFrequency(&hz), "clock");
        require(hz != 0, "zero timestamp frequency");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        require(event != nullptr, "completion event");
        std::cout << "adapter=10de:2c05 wave=32 gpu_hz=" << hz << "\n";
    }

    void finish() {
        ok(list->Close(), "close");
        ID3D12CommandList* lists[] = {list.Get()};
        queue->ExecuteCommandLists(1, lists);
        ok(queue->Signal(fence.Get(), ++sent), "signal");
        ok(fence->SetEventOnCompletion(sent, event.get()), "completion");
        require(WaitForSingleObject(event.get(), 30000) == WAIT_OBJECT_0 &&
                fence->GetCompletedValue() == sent, "timeout or lost device");
        ok(device->GetDeviceRemovedReason(), "device lost");
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
    }

    Resource make(D3D12_HEAP_TYPE pool, D3D12_RESOURCE_DESC desc, D3D12_RESOURCE_STATES state) {
        D3D12_HEAP_PROPERTIES properties{};
        properties.Type = pool;
        properties.CreationNodeMask = properties.VisibleNodeMask = 1;
        Resource data;
        ok(device->CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, state,
                                            nullptr, IID_PPV_ARGS(&data)), "allocation");
        return data;
    }
    Resource buffer(size_t size, D3D12_HEAP_TYPE pool, D3D12_RESOURCE_STATES state) {
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = size;
        d.Height = d.SampleDesc.Count = 1;
        d.DepthOrArraySize = d.MipLevels = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        return make(pool, d, state);
    }
    Resource upload(std::span<const unsigned char> data) {
        auto r = buffer(data.size(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        D3D12_RANGE none{};
        void* address = nullptr;
        ok(r->Map(0, &none, &address), "upload map");
        std::memcpy(address, data.data(), data.size());
        r->Unmap(0, nullptr);
        return r;
    }
    Resource image(U w, U h, DXGI_FORMAT format, bool target) {
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = w;
        d.Height = h;
        d.SampleDesc.Count = 1;
        d.DepthOrArraySize = d.MipLevels = 1;
        d.Format = format;
        if (target) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        return make(D3D12_HEAP_TYPE_DEFAULT, d,
                    target ? D3D12_RESOURCE_STATE_RENDER_TARGET : D3D12_RESOURCE_STATE_COPY_DEST);
    }
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout(ID3D12Resource* texture, U pitch) {
        const auto desc = texture->GetDesc();
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT f{};
        UINT64 row = 0, total = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &f, nullptr, &row, &total);
        require(f.Offset == 0 && f.Footprint.RowPitch == pitch && row == pitch &&
                total == UINT64(pitch)*desc.Height, "unexpected padding");
        return f;
    }
    void transition(ID3D12Resource* r, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
        D3D12_RESOURCE_BARRIER b{};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition = {r, 0, before, after};
        list->ResourceBarrier(1, &b);
    }
    Heap heap(D3D12_DESCRIPTOR_HEAP_TYPE type, U count) {
        D3D12_DESCRIPTOR_HEAP_DESC d{};
        d.Type = type;
        d.NumDescriptors = count;
        if (type != D3D12_DESCRIPTOR_HEAP_TYPE_RTV) d.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        Heap h;
        ok(device->CreateDescriptorHeap(&d, IID_PPV_ARGS(&h)), "heap");
        return h;
    }
    static D3D12_TEXTURE_COPY_LOCATION texel(ID3D12Resource* texture) {
        D3D12_TEXTURE_COPY_LOCATION r{};
        r.pResource = texture;
        r.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        return r;
    }
    static D3D12_TEXTURE_COPY_LOCATION linear(ID3D12Resource* r, D3D12_PLACED_SUBRESOURCE_FOOTPRINT f) {
        D3D12_TEXTURE_COPY_LOCATION out{};
        out.pResource = r;
        out.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        out.PlacedFootprint = f;
        return out;
    }
};
} // namespace select_raw
