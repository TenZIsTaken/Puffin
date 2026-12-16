#pragma once
// Build the eight DXC headers into the private output directory first.
#include "vs_split.hpp"
#include "ps_split.hpp"
#include "vs_shared.hpp"
#include "ps_shared.hpp"
#include "vs_indexed.hpp"
#include "ps_indexed.hpp"
#include "vs_native.hpp"
#include "ps_native.hpp"

namespace tiles {
using Microsoft::WRL::ComPtr;
inline void ok(HRESULT result, const char* action) {
    if (FAILED(result)) {
        std::ostringstream error;
        error << action << " failed 0x" << std::hex << U(result);
        throw std::runtime_error(error.str());
    }
}

struct Pipeline {
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> state;
    U dwords = 0;

    void build(ID3D12Device* device, Arm arm) {
        D3D12_ROOT_PARAMETER1 params[6]{};
        U count = 0;
        auto constants = [&](D3D12_SHADER_VISIBILITY vis, U width) {
            auto& p = params[count++];
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            p.ShaderVisibility = vis;
            p.Constants = {0, 0, width};
            dwords += width;
        };
        auto view = [&](D3D12_SHADER_VISIBILITY vis, D3D12_ROOT_PARAMETER_TYPE type, U slot) {
            auto& p = params[count++];
            p.ParameterType = type;
            p.ShaderVisibility = vis;
            p.Descriptor = {slot, 0, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE};
            dwords += 2;
        };
        if (arm == Native) {
            view(D3D12_SHADER_VISIBILITY_VERTEX, D3D12_ROOT_PARAMETER_TYPE_SRV, 0);
            view(D3D12_SHADER_VISIBILITY_VERTEX, D3D12_ROOT_PARAMETER_TYPE_SRV, 1);
        } else {
            if (arm == Split) {
                constants(D3D12_SHADER_VISIBILITY_VERTEX, 8);
                constants(D3D12_SHADER_VISIBILITY_PIXEL, 12);
            } else if (arm == Combined) {
                constants(D3D12_SHADER_VISIBILITY_ALL, 20);
            } else {
                view(D3D12_SHADER_VISIBILITY_ALL, D3D12_ROOT_PARAMETER_TYPE_CBV, 0);
            }
            if (arm != Indexed) {
                for (U i = 0; i < sources; ++i)
                    view(D3D12_SHADER_VISIBILITY_PIXEL, D3D12_ROOT_PARAMETER_TYPE_SRV, i);
            }
        }
        constexpr U expected[] = {28, 28, 10, 2, 4};
        check(dwords == expected[arm] && count <= 6, "signature plan mismatch");
        auto flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
        if (arm == Indexed) flags |= D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
        desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
        desc.Desc_1_1 = {count, params, 0, nullptr, flags};
        ComPtr<ID3DBlob> bytes, errors;
        HRESULT hr = D3D12SerializeVersionedRootSignature(&desc, &bytes, &errors);
        if (FAILED(hr) && errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
        ok(hr, "serialize root");
        ok(device->CreateRootSignature(0, bytes->GetBufferPointer(), bytes->GetBufferSize(),
                                      IID_PPV_ARGS(&root)), "root signature");
        struct Modules {
            D3D12_SHADER_BYTECODE vs;
            D3D12_SHADER_BYTECODE ps;
        };
        const Modules modules[] = {
            {{vs_split, sizeof(vs_split)}, {ps_split, sizeof(ps_split)}},
            {{vs_shared, sizeof(vs_shared)}, {ps_shared, sizeof(ps_shared)}},
            {{vs_shared, sizeof(vs_shared)}, {ps_shared, sizeof(ps_shared)}},
            {{vs_indexed, sizeof(vs_indexed)}, {ps_indexed, sizeof(ps_indexed)}},
            {{vs_native, sizeof(vs_native)}, {ps_native, sizeof(ps_native)}}
        };
        D3D12_GRAPHICS_PIPELINE_STATE_DESC pso{};
        pso.pRootSignature = root.Get();
        pso.VS = modules[arm].vs;
        pso.PS = modules[arm].ps;
        pso.SampleMask = UINT_MAX;
        pso.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        pso.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        pso.RasterizerState.DepthClipEnable = TRUE;
        auto& blend = pso.BlendState.RenderTarget[0];
        blend.SrcBlend = blend.SrcBlendAlpha = D3D12_BLEND_ONE;
        blend.DestBlend = blend.DestBlendAlpha = D3D12_BLEND_ZERO;
        blend.BlendOp = blend.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        blend.LogicOp = D3D12_LOGIC_OP_NOOP;
        blend.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        auto& depth = pso.DepthStencilState;
        depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        depth.FrontFace = depth.BackFace = {D3D12_STENCIL_OP_KEEP, D3D12_STENCIL_OP_KEEP,
                                            D3D12_STENCIL_OP_KEEP, D3D12_COMPARISON_FUNC_ALWAYS};
        pso.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        pso.NumRenderTargets = 1;
        pso.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_UINT;
        pso.SampleDesc.Count = 1;
        ok(device->CreateGraphicsPipelineState(&pso, IID_PPV_ARGS(&state)), "graphics pipeline");
    }
};
} // namespace tiles
