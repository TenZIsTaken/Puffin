#pragma once
// Private R10G10B10A2 target for a single outstanding direct-list replay.
// The caller owns submission and must wait for successful fence completion
// before compare() or destruction. The seed is copied during construction.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <d3d12.h>
#include <wrl/client.h>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <span>
#include <sstream>
#include <stdexcept>

namespace original {

struct Target {
private:
    using Resource = Microsoft::WRL::ComPtr<ID3D12Resource>;
    static constexpr DXGI_FORMAT format = DXGI_FORMAT_R10G10B10A2_UNORM;
    Resource image_, seed_, readback_;
    Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap_;
    D3D12_CPU_DESCRIPTOR_HANDLE rtv_{};
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout_{};
    D3D12_VIEWPORT viewport_{};
    D3D12_RECT scissor_{};
    std::size_t row_ = 0, pitch_ = 0, rows_ = 0;
    enum class Phase { ready, recording, pending, compared };
    Phase phase_ = Phase::ready;
    ID3D12GraphicsCommandList* recording_ = nullptr; // identity only, between begin and finish

    static void require(bool ok, const char* why) {
        if (!ok) throw std::runtime_error(why);
    }

    static void success(HRESULT hr, const char* operation) {
        if (hr != S_OK) {
            std::ostringstream out;
            out << operation << " failed 0x" << std::hex << static_cast<std::uint32_t>(hr);
            throw std::runtime_error(out.str());
        }
    }

    static Resource allocate(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc,
                             D3D12_HEAP_TYPE type, D3D12_RESOURCE_STATES state) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = type;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        Resource result;
        success(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state,
                                                 nullptr, IID_PPV_ARGS(&result)),
                "CreateCommittedResource(target)");
        require(result.Get() != nullptr, "null target allocation");
        return result;
    }

    static std::uint8_t* map(const Resource& resource, D3D12_RANGE read, const char* operation) {
        void* mapped = nullptr;
        success(resource->Map(0, &read, &mapped), operation);
        if (!mapped) {
            const D3D12_RANGE noWrite{};
            resource->Unmap(0, &noWrite);
            throw std::runtime_error("missing target mapping");
        }
        return static_cast<std::uint8_t*>(mapped);
    }

    void transition(ID3D12GraphicsCommandList* list, D3D12_RESOURCE_STATES from,
                    D3D12_RESOURCE_STATES to) const {
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition = {image_.Get(), 0, from, to};
        list->ResourceBarrier(1, &barrier);
    }

    D3D12_TEXTURE_COPY_LOCATION image() const {
        D3D12_TEXTURE_COPY_LOCATION loc{};
        loc.pResource = image_.Get();
        loc.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        loc.SubresourceIndex = 0;
        return loc;
    }

    D3D12_TEXTURE_COPY_LOCATION buffer(const Resource& resource) const {
        D3D12_TEXTURE_COPY_LOCATION loc{};
        loc.pResource = resource.Get();
        loc.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        loc.PlacedFootprint = layout_;
        return loc;
    }

public:
    Target(const Target&) = delete;
    Target& operator=(const Target&) = delete;

    Target(ID3D12Device* device, std::uint32_t width, std::uint32_t height,
           std::span<const std::uint8_t> before, std::uint32_t flags) {
        // Same bounds as the inventory reader. Only the tight 4-byte pixels
        // are input data. Never use a cleared or converted color as the seed.
        require(device && width && width <= 4096 && height && height <= 2160,
                "invalid original target dimensions");
        row_ = 4u * width;
        rows_ = height;
        require(before.size() == row_ * rows_, "unexpected original target seed size");
        viewport_ = {0, 0, static_cast<float>(width), static_cast<float>(height), 0, 1};
        scissor_ = {0, 0, static_cast<LONG>(width), static_cast<LONG>(height)};

        D3D12_RESOURCE_DESC desc{};
        desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        desc.Width = width;
        desc.Height = height;
        desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.Format = format;
        desc.SampleDesc.Count = 1;
        desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
        require(flags == 1 || flags == 5, "invalid original target flags");
        desc.Flags = static_cast<D3D12_RESOURCE_FLAGS>(flags);
        UINT lines = 0;
        UINT64 rowBytes = 0, required = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &layout_, &lines, &rowBytes, &required);
        const auto& fp = layout_.Footprint;
        constexpr std::size_t align = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
        pitch_ = (row_ + align - 1) / align * align;
        const std::size_t bytes = pitch_ * rows_;
        require(layout_.Offset == 0 && fp.Format == format && fp.Width == width &&
                fp.Height == height && fp.Depth == 1 && fp.RowPitch == pitch_ &&
                rowBytes == row_ && lines == height &&
                required >= bytes - pitch_ + row_ && required <= bytes,
                "invalid original target footprint");

        // Use the same explicit state cycle on every invocation, including
        // the first. The immutable upload and readback never change state.
        image_ = allocate(device, desc, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_RESOURCE_DESC linear{};
        linear.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        linear.Width = bytes;
        linear.Height = 1;
        linear.DepthOrArraySize = linear.MipLevels = 1;
        linear.SampleDesc.Count = 1;
        linear.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        seed_ = allocate(device, linear, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        readback_ = allocate(device, linear, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);

        D3D12_DESCRIPTOR_HEAP_DESC heap{};
        heap.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        heap.NumDescriptors = 1;
        success(device->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&heap_)), "CreateDescriptorHeap(target)");
        require(heap_.Get() != nullptr, "null target descriptor heap");
        rtv_ = heap_->GetCPUDescriptorHandleForHeapStart();
        require(rtv_.ptr != 0, "missing original target descriptor");
        D3D12_RENDER_TARGET_VIEW_DESC view{};
        view.Format = format;
        view.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
        view.Texture2D = {0, 0};
        device->CreateRenderTargetView(image_.Get(), &view, rtv_);

        auto* out = map(seed_, {}, "Map(target upload)");
        for (std::size_t y = 0; y < rows_; ++y) {
            std::memcpy(out + pitch_ * y, before.data() + row_ * y, row_);
            if (pitch_ != row_) std::memset(out + pitch_ * y + row_, 0, pitch_ - row_);
        }
        const D3D12_RANGE written{0, bytes};
        seed_->Unmap(0, &written);
    }

    void begin(ID3D12GraphicsCommandList* list) {
        require(list && list->GetType() == D3D12_COMMAND_LIST_TYPE_DIRECT &&
                (phase_ == Phase::ready || phase_ == Phase::compared), "target begin order or list");
        const auto dst = image();
        const auto src = buffer(seed_);
        transition(list, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        transition(list, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->OMSetRenderTargets(1, &rtv_, FALSE, nullptr);
        list->RSSetViewports(1, &viewport_);
        list->RSSetScissorRects(1, &scissor_);
        recording_ = list;
        phase_ = Phase::recording;
    }

    void finish(ID3D12GraphicsCommandList* list) {
        require(phase_ == Phase::recording && list == recording_, "target finish order or list");
        const auto src = image();
        const auto dst = buffer(readback_);
        transition(list, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        recording_ = nullptr;
        phase_ = Phase::pending;
    }

    // Map does not wait. Call only after the list and its copies have retired.
    std::uint64_t compare(std::span<const std::uint8_t> expected,
                          std::span<std::uint8_t> snapshot = {}) {
        require(phase_ == Phase::pending || phase_ == Phase::compared, "target compare order");
        require(expected.size() == row_ * rows_, "unexpected original target reference size");
        require(snapshot.empty() || snapshot.size() == expected.size(), "invalid snapshot size");
        const D3D12_RANGE read{0, pitch_ * (rows_ - 1) + row_};
        const auto* bytes = map(readback_, read, "Map(target readback)");
        std::uint64_t differences = 0;
        for (std::size_t y = 0; y < rows_; ++y) {
            const auto* actual = bytes + y * pitch_;
            if (!snapshot.empty()) std::memcpy(snapshot.data() + y * row_, actual, row_);
            const auto* wanted = expected.data() + y * row_;
            for (std::size_t i = 0; i < row_; ++i) differences += actual[i] != wanted[i];
        }
        const D3D12_RANGE noWrite{};
        readback_->Unmap(0, &noWrite);
        phase_ = Phase::compared;
        return differences;
    }
};

} // namespace original
