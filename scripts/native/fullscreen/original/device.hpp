#pragma once
// One private, serial, headless replay queue. Every run returns with its
// fence completed and the list open again. No shared submission or WARP.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <span>
#include <sstream>
#include <stdexcept>

#pragma comment(lib, "d3d12.lib")
#pragma comment(lib, "dxgi.lib")

namespace original {
namespace device_detail {
inline void success(HRESULT hr, const char* where) {
    if (hr != S_OK) {
        std::ostringstream out;
        out << where << " failed 0x" << std::hex << static_cast<std::uint32_t>(hr);
        throw std::runtime_error(out.str());
    }
}

// A failure after ExecuteCommandLists may leave references to the caller's
// resources on the GPU. Never unwind its stack or invoke COM destructors.
// Keep this path independent of any logging pipe or DLL detach handler.
[[noreturn]] inline void pending_error(unsigned code) noexcept {
    TerminateProcess(GetCurrentProcess(), code);
    std::_Exit(static_cast<int>(code));
}
} // namespace device_detail

struct Device {
    Microsoft::WRL::ComPtr<ID3D12Device> device;
    std::uint32_t vendor = 0, adapter = 0;

private:
    Microsoft::WRL::ComPtr<ID3D12CommandQueue> queue;
    Microsoft::WRL::ComPtr<ID3D12CommandAllocator> allocator;
    Microsoft::WRL::ComPtr<ID3D12Fence> fence;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    std::uint64_t completed = 0;
    bool ready = false;

    void select_adapter() {
        using device_detail::success;
        Microsoft::WRL::ComPtr<IDXGIFactory6> factory;
        success(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "CreateDXGIFactory2");
        for (UINT i = 0; ; ++i) {
            Microsoft::WRL::ComPtr<IDXGIAdapter1> gpu;
            const HRESULT hr = factory->EnumAdapterByGpuPreference(
                i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&gpu));
            if (hr == DXGI_ERROR_NOT_FOUND) break;
            success(hr, "EnumAdapterByGpuPreference");
            DXGI_ADAPTER_DESC1 desc{};
            success(gpu->GetDesc1(&desc), "GetDesc1");
            if ((desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) || desc.VendorId != 0x10de) continue;
            Microsoft::WRL::ComPtr<ID3D12Device> candidate;
            if (D3D12CreateDevice(gpu.Get(), D3D_FEATURE_LEVEL_11_0,
                                  IID_PPV_ARGS(&candidate)) != S_OK) continue;
            D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
            D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
            if (candidate->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)) != S_OK ||
                model.HighestShaderModel < D3D_SHADER_MODEL_6_6 ||
                candidate->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)) != S_OK ||
                options.ResourceBindingTier != D3D12_RESOURCE_BINDING_TIER_3) continue;
            device.Swap(candidate);
            vendor = desc.VendorId;
            adapter = desc.DeviceId;
            return;
        }
        throw std::runtime_error("replay needs NVIDIA hardware with SM 6.6 and resource binding tier 3");
    }

    void submit_and_wait(std::uint64_t point) noexcept {
        using device_detail::pending_error;
        ID3D12CommandList* commands[] = {list.Get()};
        queue->ExecuteCommandLists(1, commands);
        if (queue->Signal(fence.Get(), point) != S_OK) pending_error(51);
        const DWORD wait = WaitForSingleObject(event.get(), 30000);
        if (wait == WAIT_TIMEOUT) pending_error(52);
        if (wait != WAIT_OBJECT_0) pending_error(53);
        // Device removal can signal the event with UINT64_MAX.
        if (fence->GetCompletedValue() != point) pending_error(54);
        if (device->GetDeviceRemovedReason() != S_OK) pending_error(55);
    }

public:
    Microsoft::WRL::ComPtr<ID3D12GraphicsCommandList> list;

    Device(const Device&) = delete;
    Device& operator=(const Device&) = delete;

    Device() {
        using device_detail::success;
        select_adapter();
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        success(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "CreateCommandQueue");
        success(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "CreateCommandAllocator");
        success(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr,
                                          IID_PPV_ARGS(&list)), "CreateCommandList");
        success(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        if (!event) throw std::runtime_error("replay completion event");
        ready = true;
    }

    void run() {
        using device_detail::success;
        if (!ready || completed >= UINT64_MAX - 1) throw std::runtime_error("invalid replay sequence");
        ready = false;
        success(list->Close(), "Close");
        success(device->GetDeviceRemovedReason(), "replay device");
        if (fence->GetCompletedValue() != completed) throw std::runtime_error("unexpected replay fence");
        const auto point = completed + 1;
        success(fence->SetEventOnCompletion(point, event.get()), "SetEventOnCompletion");
        submit_and_wait(point);
        completed = point;
        success(allocator->Reset(), "allocator Reset");
        success(list->Reset(allocator.Get(), nullptr), "list Reset");
        ready = true;
    }
};

inline Microsoft::WRL::ComPtr<ID3D12Resource> buffer(
    ID3D12Device* device, std::uint64_t bytes, D3D12_HEAP_TYPE type) {
    if (!device || !bytes) throw std::runtime_error("invalid replay buffer");
    D3D12_RESOURCE_STATES state;
    switch (type) {
    case D3D12_HEAP_TYPE_DEFAULT: state = D3D12_RESOURCE_STATE_COMMON; break;
    case D3D12_HEAP_TYPE_UPLOAD: state = D3D12_RESOURCE_STATE_GENERIC_READ; break;
    case D3D12_HEAP_TYPE_READBACK: state = D3D12_RESOURCE_STATE_COPY_DEST; break;
    default: throw std::runtime_error("unsupported replay heap");
    }
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = type;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = bytes;
    desc.Height = desc.SampleDesc.Count = 1;
    desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    Microsoft::WRL::ComPtr<ID3D12Resource> result;
    device_detail::success(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
        state, nullptr, IID_PPV_ARGS(&result)), "CreateCommittedResource(buffer)");
    return result;
}

inline void upload(ID3D12Resource* dest, std::span<const std::uint8_t> bytes) {
    if (!dest || bytes.empty()) throw std::runtime_error("invalid replay upload");
    const auto desc = dest->GetDesc();
    D3D12_HEAP_PROPERTIES heap{};
    device_detail::success(dest->GetHeapProperties(&heap, nullptr), "GetHeapProperties(upload)");
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width != bytes.size() ||
        heap.Type != D3D12_HEAP_TYPE_UPLOAD) throw std::runtime_error("replay upload size or heap mismatch");
    const D3D12_RANGE none{0, 0}, written{0, bytes.size()};
    void* mapped = nullptr;
    device_detail::success(dest->Map(0, &none, &mapped), "Map(upload)");
    if (!mapped) {
        dest->Unmap(0, &none);
        throw std::runtime_error("null replay upload mapping");
    }
    std::memcpy(mapped, bytes.data(), bytes.size());
    dest->Unmap(0, &written);
}

} // namespace original
