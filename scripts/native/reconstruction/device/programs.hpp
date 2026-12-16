#pragma once
// The caller pins both bytecode blobs against the selected source build.
// These additional checks reject a wrong binding contract or thread shape.
// Same-sized workgroups alone do not identify guide layout 0.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <d3d12.h>
#include <d3d12shader.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include <cstdint>
#include <cstring>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>

namespace rrseq::device_detail {
using Microsoft::WRL::ComPtr;
using Code = std::span<const std::uint8_t>;

inline void require(bool condition, const char* diagnostic) {
    if (!condition) throw std::runtime_error(diagnostic);
}

inline void check(HRESULT result, const char* call) {
    if (FAILED(result))
        throw std::runtime_error(std::string(call) + " HRESULT " + std::to_string(result));
}

inline UINT u32(Code code, std::size_t offset) {
    require(!(offset % 4) && offset <= code.size() && code.size() - offset >= 4, "shader extent");
    UINT value;
    std::memcpy(&value, code.data() + offset, 4);
    return value;
}

// Examine the embedded signature that CreateRootSignature actually consumes.
// v1.0 ranges have five words. v1.1 adds the data/descriptor flags.
inline void guide_root(Code root) {
    const UINT version = u32(root, 0);
    require((version == 1 || version == 2) && u32(root, 4) == 2 &&
            !u32(root, 12) && !u32(root, 20), "guide signature");
    const std::size_t params = u32(root, 8);
    require(u32(root, params) == D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS &&
            !u32(root, params + 4) &&
            u32(root, params + 12) == D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE &&
            !u32(root, params + 16), "guide parameters");
    const std::size_t b = u32(root, params + 8), table = u32(root, params + 20);
    require(!u32(root, b) && !u32(root, b + 4) && u32(root, b + 8) == 16 &&
            u32(root, table) == 2, "guide constants and ranges");
    const std::size_t ranges = u32(root, table + 4), bytes = version == 1 ? 20 : 24;
    for (UINT i = 0; i < 2; ++i) {
        const auto pos = ranges + i * bytes;
        const UINT first = u32(root, pos + bytes - 4);
        require(u32(root, pos) == static_cast<UINT>(i ? D3D12_DESCRIPTOR_RANGE_TYPE_UAV : D3D12_DESCRIPTOR_RANGE_TYPE_SRV) &&
                u32(root, pos + 4) == (i ? 5u : 6u) && !u32(root, pos + 8) && !u32(root, pos + 12) &&
                (first == D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND || first == (i ? 6u : 0u)), "guide range");
        if (version == 2) {
            const UINT flags = u32(root, pos + 16);
            require(!flags || flags == static_cast<UINT>(i ? D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE :
                D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE), "guide range flags");
        }
    }
}

struct Registers {
    UINT cb = 0, srvs = 0, uavs = 0;
    void add(bool constant, bool read, UINT slot) {
        require(slot < 6, "unexpected register");
        UINT& mask = constant ? cb : read ? srvs : uavs;
        require(!(mask & (1u << slot)), "duplicate register");
        mask |= 1u << slot;
    }
    void verify(bool guide) const {
        // t2 can disappear from the program as gloss comes from t1.
        require(cb == 1 && (guide ? ((srvs | 4u) == 63 && uavs == 31) : (srvs == 1 && uavs == 1)),
                "compute binding set");
    }
};

inline void reflect_fxc(Code binary, bool guide) {
    ComPtr<ID3D12ShaderReflection> shader;
    check(D3DReflect(binary.data(), binary.size(), IID_PPV_ARGS(&shader)), "D3DReflect");
    D3D12_SHADER_DESC desc{};
    check(shader->GetDesc(&desc), "FXC stage");
    UINT x{}, y{}, z{};
    require(desc.Version == 0x50051 && shader->GetThreadGroupSize(&x, &y, &z) == 64 &&
            x == 8 && y == 8 && z == 1, "expected FXC cs_5_1 8x8");
    Registers regs;
    for (UINT i = 0; i < desc.BoundResources; ++i) {
        D3D12_SHADER_INPUT_BIND_DESC d{};
        check(shader->GetResourceBindingDesc(i, &d), "FXC binding");
        const bool cb = d.Type == D3D_SIT_CBUFFER, read = d.Type == D3D_SIT_TEXTURE;
        require(!d.Space && d.BindCount == 1 &&
                (cb || ((read || d.Type == D3D_SIT_UAV_RWTYPED) &&
                        d.Dimension == D3D_SRV_DIMENSION_TEXTURE2D)), "FXC binding shape");
        regs.add(cb, read, d.BindPoint);
    }
    regs.verify(guide);
}

inline void reflect_dxil(Code dxil, Code psv, bool guide) {
    const auto info = u32(psv, 0);
    require(u32(dxil, 0) == 0x50066 && (info == 48 || info == 52 || info == 56) &&
            u32(psv, 40) == (guide ? 8u : 32u) && u32(psv, 44) == (guide ? 8u : 1u) &&
            u32(psv, 48) == 1, "expected DXIL cs_6_6 layout 0 guides or wave RCAS");
    const UINT count = u32(psv, 4 + info);
    require(count <= 12 && u32(psv, 8 + info) == 24, "DXIL resource metadata");
    Registers regs;
    for (UINT i = 0; i < count; ++i) {
        const auto at = 12 + info + i * 24;
        const UINT kind = u32(psv, at), slot = u32(psv, at + 8);
        // PSV resource class 2 CBV, 3 typed SRV, 6 typed UAV.
        require((kind == 2 || kind == 3 || kind == 6) && !u32(psv, at + 4) &&
                u32(psv, at + 12) == slot && u32(psv, at + 16) == (kind == 2 ? 13u : 2u) &&
                !u32(psv, at + 20), "DXIL binding shape");
        regs.add(kind == 2, kind == 3, slot);
    }
    regs.verify(guide);
}

inline bool inspect(Code code, bool guide) {
    require(code.size() >= 32 && code.size() <= 1024 * 1024 && !std::memcmp(code.data(), "DXBC", 4) &&
            u32(code, 24) == code.size(), "compute container");
    const auto count = u32(code, 28);
    require(count && count <= 32, "compute chunk count");
    Code root, dxil, psv, shex;
    std::size_t next = 32 + count*4;
    for (UINT i = 0; i < count; ++i) {
        const std::size_t at = u32(code, 32 + i*4);
        require(at == next, "compute chunk order");
        const auto n = u32(code, at + 4);
        next = at + 8 + n;
        require(n && next <= code.size(), "compute chunk bounds");
        const std::string_view tag(reinterpret_cast<const char*>(code.data() + at), 4);
        auto take = [&](Code& part) {
            require(part.empty(), "duplicate compute chunk");
            part = code.subspan(at + 8, n);
        };
        if (tag == "RTS0") take(root);
        if (tag == "DXIL") take(dxil);
        if (tag == "PSV0") take(psv);
        if (tag == "SHEX") take(shex);
    }
    require(next == code.size() && !root.empty() == guide && dxil.empty() != shex.empty() &&
            dxil.empty() == psv.empty(), "compute container parts");
    if (guide) guide_root(root);
    if (dxil.empty()) reflect_fxc(code, guide);
    else reflect_dxil(dxil, psv, guide);
    return !dxil.empty();
}

struct Kernel {
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> state;

    void create(ID3D12Device* device, Code code, bool guide) {
        if (guide) {
            check(device->CreateRootSignature(0, code.data(), code.size(), IID_PPV_ARGS(&root)), "guide root");
        } else {
            // sharpen.rs Pass::new uses a separately serialized v1.0 root.
            const D3D12_DESCRIPTOR_RANGE ranges[] = {
                {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0},
                {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 0, 1}
            };
            D3D12_ROOT_PARAMETER params[2]{};
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            params[0].Constants = {0, 0, 4};
            params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[1].DescriptorTable = {2, ranges};
            const D3D12_ROOT_SIGNATURE_DESC desc{2, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
            ComPtr<ID3DBlob> blob;
            check(D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                             blob.GetAddressOf(), nullptr), "RCAS serialize");
            check(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                              IID_PPV_ARGS(&root)), "RCAS root");
        }
        D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = root.Get();
        desc.CS = {code.data(), code.size()};
        check(device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&state)), "compute PSO");
    }

    void dispatch(ID3D12GraphicsCommandList* list, ID3D12DescriptorHeap* heap,
                  D3D12_GPU_DESCRIPTOR_HANDLE table, std::span<const UINT> words, UINT x, UINT y) const {
        // NGX may have selected its own heaps, root, pipeline and arguments.
        list->SetDescriptorHeaps(1, &heap);
        list->SetComputeRootSignature(root.Get());
        list->SetPipelineState(state.Get());
        list->SetComputeRoot32BitConstants(0, UINT(words.size()), words.data(), 0);
        list->SetComputeRootDescriptorTable(1, table);
        list->Dispatch(x, y, 1);
    }
};
} // namespace rrseq::device_detail
