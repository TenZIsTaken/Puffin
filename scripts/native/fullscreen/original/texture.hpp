#pragma once
// Rehydrate one immutable, already authenticated physical SRV. The caller
// checks program identity, simultaneous reads, aliases, the overall budget
// and ownership of the destination descriptor. No lists are submitted here.
#include <windows.h>
#include <d3d12.h>
#include <wrl/client.h>
#include <array>
#include <cstdint>
#include <cstring>
#include <new>
#include <sstream>
#include <stdexcept>
#include <vector>

namespace original {

struct TextureInput {
    std::array<std::uint64_t, 14> resource{}; // physical_srv, including publication and owner
    std::array<std::uint32_t, 10> view{};     // physical_view
    bool texel{}; // VS-only Load at (0,0,0). A shared PS view needs the complete PS input.
    std::vector<std::vector<std::uint8_t>> parts; // tight XY rows, then Z, one part per array slice
};

struct Texture {
    Microsoft::WRL::ComPtr<ID3D12Resource> data;
    std::vector<Microsoft::WRL::ComPtr<ID3D12Resource>> staging;
};

namespace texture_detail {
using Microsoft::WRL::ComPtr;
using U32 = std::uint32_t;
using U64 = std::uint64_t;
inline constexpr U64 copyLimit = 128ull << 20;
inline constexpr U64 backingLimit = 512ull << 20;

inline void check(bool ok, const char* why) {
    if (!ok) throw std::runtime_error(why);
}

inline void success(HRESULT result, const char* why) {
    if (result != S_OK) {
        std::ostringstream message;
        message << why << " failed 0x" << std::hex << static_cast<U32>(result);
        throw std::runtime_error(message.str());
    }
}

struct Format {
    U32 bytes; // tight plane-zero copy
    U32 family;
    bool xy;
};

// Frozen physical.py FORMATS. A depth/stencil plane is copied separately
// and has its own footprint format. No component conversion or CPU sampling.
inline Format format(U32 typed) {
    switch (typed) {
    case 2: return {16, 1, true};
    case 6: return {12, 5, true};
    case 10: case 11: case 13: return {8, 9, true};
    case 16: return {8, 15, true};
    case 21: return {4, 19, false};
    case 24: return {4, 23, true};
    case 26: return {4, 26, true};
    case 28: case 29: case 31: return {4, 27, true};
    case 34: case 35: case 37: return {4, 33, true};
    case 41: return {4, 39, false};
    case 49: case 51: return {2, 48, true};
    case 54: case 56: case 58: return {2, 53, false};
    case 61: case 63: case 65: return {1, 60, false};
    case 67: return {4, 67, true};
    case 87: case 91: return {4, 90, true};
    case 88: case 93: return {4, 92, true};
    default: throw std::runtime_error("unreviewed physical texture format");
    }
}

struct Plan {
    D3D12_RESOURCE_DESC desc{};
    D3D12_SHADER_RESOURCE_VIEW_DESC srv{};
    U32 first{}, count{}, width{}, height{}, depth{};
    U64 row{}, rows{}, logical{};

    U32 subresource(U32 part) const {
        // Plane zero only. Volume z slices belong to one subresource.
        return first + part * desc.MipLevels;
    }
};

inline U32 extent(U64 total, U32 level) {
    const auto reduced = static_cast<U32>(total >> level);
    return reduced ? reduced : 1u;
}

inline Plan inspect(const TextureInput& input) {
    const auto& r = input.resource;
    const auto& v = input.view;
    check(r[0] > 606783 && r[0] < 999999 && r[1] != 0 && r[2] >= 1 && r[2] <= 23 &&
          r[3] == 0 && (!input.texel || r[2] == 2), "invalid texture publication, owner or shift");
    check(r[5] >= 1 && r[5] <= 16384 && r[6] >= 1 && r[6] <= 16384 &&
          r[7] >= 1 && r[7] <= 2048 && r[8] >= 1 && r[8] <= 15 &&
          r[10] == 1 && r[11] == 0 && r[12] == 0 && r[13] <= 7 &&
          ((r[13] & 2) == 0 || r[13] == 2), "unsupported texture shape, samples, layout or flags");
    const U32 mip = v[4], levels = static_cast<U32>(r[8]);
    check(mip < levels && (v[5] == 1 || (v[5] == UINT32_MAX && mip + 1 == levels)) &&
          v[2] == D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING && v[3] == 0 &&
          v[8] == 0 && v[9] == 0, "invalid texture view, plane, mip or LOD clamp");
    const auto fmt = format(v[0]);
    const bool depthStencil = r[13] == 2;
    check((r[9] == v[0] || r[9] == fmt.family) && (v[0] != 21 || depthStencil) &&
          (!depthStencil || (r[9] == 19 && v[0] == 21) || (r[9] == 39 && v[0] == 41) ||
           (r[9] == 53 && v[0] == 56)), "incompatible typed view and texture backing");
    check(!input.texel || (v[1] == 4 && mip == 0 && !depthStencil && fmt.xy),
          "unsupported vertex texel");

    Plan p;
    auto& srv = p.srv;
    srv.Format = static_cast<DXGI_FORMAT>(v[0]);
    srv.Shader4ComponentMapping = v[2];
    p.first = mip;
    p.count = 1;
    U32 volume = 1;
    const bool empty = v[6] == 0 && v[7] == 0;
    if (r[4] == 2 && v[1] == 2 && r[6] == 1 && r[7] == 1 && empty) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
        srv.Texture1D = {mip, v[5], 0.0f};
    } else if (r[4] == 3 && v[1] == 4 && r[7] == 1 && empty) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
        srv.Texture2D = {mip, v[5], 0, 0.0f};
    } else if (r[4] == 3 && v[1] == 5 && v[7] >= 1 && v[7] <= 64 &&
               U64(v[6]) + v[7] <= r[7]) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
        srv.Texture2DArray = {mip, v[5], v[6], v[7], 0, 0.0f};
        p.first += levels * v[6];
        p.count = v[7];
    } else if (r[4] == 4 && v[1] == 8 && r[5] <= 2048 && r[6] <= 2048 && !depthStencil && empty) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
        srv.Texture3D = {mip, v[5], 0.0f};
        volume = static_cast<U32>(r[7]);
    } else {
        throw std::runtime_error("invalid dimension, array range, plane or tail");
    }
    const U32 last = 1u << (levels - 1);
    check(last <= r[5] || last <= r[6] || last <= volume, "impossible texture mip chain");
    auto& desc = p.desc;
    desc.Dimension = static_cast<D3D12_RESOURCE_DIMENSION>(r[4]);
    desc.Width = r[5];
    desc.Height = static_cast<U32>(r[6]);
    desc.DepthOrArraySize = static_cast<UINT16>(r[7]);
    desc.MipLevels = static_cast<UINT16>(levels);
    desc.Format = static_cast<DXGI_FORMAT>(r[9]);
    desc.SampleDesc = {1, 0};
    desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    desc.Flags = static_cast<D3D12_RESOURCE_FLAGS>(r[13]);

    // Reject giant backing requests even for one small mip or a single
    // VS texel. The largest possible product after the gates fits in U64.
    const U64 backingStride = v[0] == 21 ? 8u : fmt.bytes;
    for (U32 level = 0; level < levels; ++level) {
        const U64 z = r[4] == 4 ? extent(volume, level) : r[7];
        p.logical += backingStride * extent(r[5], level) * extent(r[6], level) * z;
    }
    check(p.logical <= backingLimit, "texture backing exceeds budget");
    p.width = input.texel ? 1u : extent(r[5], mip);
    p.height = input.texel ? 1u : extent(r[6], mip);
    p.depth = extent(volume, mip);
    p.row = U64(p.width) * fmt.bytes;
    p.rows = U64(p.height) * p.depth;
    check(((p.row + 255) / 256) * 256 * p.rows * p.count <= copyLimit &&
          input.parts.size() == p.count, "texture payload cap or slice count");
    for (const auto& part : input.parts) {
        check(part.size() == p.row * p.rows, "incorrect tight texture extent");
    }
    return p;
}

inline ComPtr<ID3D12Resource> create(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc,
                                    D3D12_HEAP_TYPE heap, D3D12_RESOURCE_STATES state) {
    D3D12_HEAP_PROPERTIES props{};
    props.Type = heap;
    props.CreationNodeMask = props.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> result;
    success(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state,
        nullptr, IID_PPV_ARGS(&result)), "physical texture replay allocation");
    return result;
}

inline void support(ID3D12Device* device, const Plan& p, bool texel) {
    const auto allocation = device->GetResourceAllocationInfo(0, 1, &p.desc);
    check(allocation.SizeInBytes > 0 && allocation.SizeInBytes <= backingLimit &&
          allocation.Alignment != 0, "unsupported texture allocation or backing cap");
    D3D12_FEATURE_DATA_FORMAT_INFO info{};
    info.Format = p.desc.Format;
    success(device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_INFO, &info, sizeof(info)),
            "physical texture plane query");
    check(info.PlaneCount == (p.srv.Format == DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS ? 2 : 1),
          "unexpected texture plane count");
    D3D12_FEATURE_DATA_FORMAT_SUPPORT formatSupport{};
    formatSupport.Format = p.srv.Format;
    success(device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, &formatSupport,
            sizeof(formatSupport)), "physical texture format query");
    const auto required = p.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D ?
        D3D12_FORMAT_SUPPORT1_TEXTURE1D : p.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D ?
        D3D12_FORMAT_SUPPORT1_TEXTURE3D : D3D12_FORMAT_SUPPORT1_TEXTURE2D;
    const auto flags = formatSupport.Support1;
    check((flags & required) != 0 && ((flags & D3D12_FORMAT_SUPPORT1_SHADER_LOAD) != 0 ||
          (!texel && (flags & D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE) != 0)),
          "unsupported physical SRV read");
}

inline U64 footprints(ID3D12Device* device, const Plan& p, bool texel,
                      std::array<D3D12_PLACED_SUBRESOURCE_FOOTPRINT, 64>& parts) {
    auto query = p.desc;
    if (texel) {
        // Only the upload footprint is 1x1. Keep the actual destination
        // texture and binding at full original size.
        query.Width = query.Height = query.MipLevels = 1;
        query.Flags = D3D12_RESOURCE_FLAG_NONE;
    }
    U64 total = 0;
    for (U32 i = 0; i < p.count; ++i) {
        U32 rows = 0;
        U64 row = 0, required = 0;
        auto& placed = parts[i];
        device->GetCopyableFootprints(&query, p.subresource(i), 1, 0, &placed, &rows, &row, &required);
        const auto& f = placed.Footprint;
        const bool depthPlane = p.srv.Format == DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS;
        check(placed.Offset == 0 && rows == p.height && row == p.row &&
              f.Width == p.width && f.Height == p.height && f.Depth == p.depth &&
              f.RowPitch >= row && f.RowPitch % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT == 0 &&
              (depthPlane ? (f.Format == DXGI_FORMAT_R32_TYPELESS || f.Format == DXGI_FORMAT_R32_FLOAT)
                          : f.Format == p.desc.Format), "physical texture footprint mismatch");
        const U64 padded = p.rows * f.RowPitch;
        constexpr U64 alignment = D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT;
        placed.Offset = ((total + alignment - 1) / alignment) * alignment;
        check(required <= padded && required >= padded - f.RowPitch + row &&
              placed.Offset <= copyLimit && padded <= copyLimit - placed.Offset,
              "texture upload footprint exceeds budget");
        total = placed.Offset + padded;
    }
    return total;
}

} // namespace texture_detail

// CPU-only. Logical original resource size, including all mips and array
// slices. Actual committed storage is checked separately on the device.
inline std::uint64_t validate_texture(const TextureInput& input) {
    return texture_detail::inspect(input).logical;
}

// A setup DIRECT list only. Keep the complete result alive through the
// upload fence and its data through the last draw. No descriptor reuse.
inline Texture texture(ID3D12Device* device, ID3D12GraphicsCommandList* list,
                       const TextureInput& input, D3D12_CPU_DESCRIPTOR_HANDLE destination) {
    namespace detail = texture_detail;
    const auto p = detail::inspect(input);
    detail::check(device && list && destination.ptr != 0, "missing texture replay destination");
    detail::check(list->GetType() == D3D12_COMMAND_LIST_TYPE_DIRECT, "direct setup list required");
    Microsoft::WRL::ComPtr<ID3D12Device> recorded;
    Microsoft::WRL::ComPtr<IUnknown> owner, expected;
    detail::success(list->GetDevice(IID_PPV_ARGS(&recorded)), "texture setup list owner");
    detail::success(recorded.As(&owner), "texture setup device identity");
    detail::success(device->QueryInterface(IID_PPV_ARGS(&expected)), "texture replay device identity");
    detail::check(owner.Get() == expected.Get(), "foreign texture setup list");
    detail::support(device, p, input.texel);
    std::array<D3D12_PLACED_SUBRESOURCE_FOOTPRINT, 64> parts{};
    const auto size = detail::footprints(device, p, input.texel, parts);
    Texture result;
    try {
        result.staging.resize(1);
    } catch (const std::bad_alloc&) {
        throw std::runtime_error("texture upload lifetime allocation");
    }
    result.data = detail::create(device, p.desc, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST);
    D3D12_RESOURCE_DESC upload{};
    upload.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    upload.Width = size;
    upload.Height = upload.DepthOrArraySize = upload.MipLevels = 1;
    upload.SampleDesc.Count = 1;
    upload.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    auto& staging = result.staging.front();
    staging = detail::create(device, upload, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    D3D12_RANGE noRead{};
    void* address = nullptr;
    detail::success(staging->Map(0, &noRead, &address), "texture upload map");
    if (!address) {
        staging->Unmap(0, &noRead);
        throw std::runtime_error("null texture upload mapping");
    }
    auto* bytes = static_cast<std::uint8_t*>(address);
    std::memset(bytes, 0, static_cast<std::size_t>(size));
    for (std::uint32_t i = 0; i < p.count; ++i) {
        const auto& fp = parts[i];
        const auto* source = input.parts[i].data();
        for (std::uint64_t y = 0; y < p.rows; ++y) {
            std::memcpy(bytes + fp.Offset + y * fp.Footprint.RowPitch,
                        source + y * p.row, static_cast<std::size_t>(p.row));
        }
    }
    staging->Unmap(0, nullptr);
    device->CreateShaderResourceView(result.data.Get(), &p.srv, destination);
    detail::success(device->GetDeviceRemovedReason(), "physical SRV publication");

    // No fallible CPU preparation after the first command refers to data.
    D3D12_TEXTURE_COPY_LOCATION from{}, to{};
    from.pResource = staging.Get();
    from.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    to.pResource = result.data.Get();
    to.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    for (std::uint32_t i = 0; i < p.count; ++i) {
        from.PlacedFootprint = parts[i];
        to.SubresourceIndex = p.subresource(i);
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    }
    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {result.data.Get(), D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE};
    list->ResourceBarrier(1, &barrier);
    return result;
}

} // namespace original
