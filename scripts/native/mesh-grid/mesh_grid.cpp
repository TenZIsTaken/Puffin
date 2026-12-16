// Standalone, correctness-only D3D12 mesh test. Use no title files except
// the two exact archived DXIL modules explicitly accepted by this program.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <cstdio>
#include <cstdlib>
#include <cwchar>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string_view>
#include "oracle.hpp"
#include "fragments.hpp"
#if defined(GRID_ORDERED) && !defined(GRID_GROUPED)
#error GRID_ORDERED requires GRID_GROUPED
#endif
#ifdef GRID_GROUPED
#ifdef GRID_ATTRIBUTES
#error GRID_GROUPED cannot be combined with GRID_ATTRIBUTES
#endif
#include "grouped.hpp"
using GridInput = grid::GroupCase;
constexpr grid::U rootWords = 32;
#else
using GridInput = grid::Sample;
constexpr grid::U rootWords = 8;
#endif
#ifdef GRID_ATTRIBUTES
#include "attribute0.hpp"
#include "attribute1.hpp"
#elif defined(GRID_ORDERED)
#include "ordered.hpp"
#include "ordered_pixel.hpp"
#else
#include "count.hpp"
#endif

using namespace grid;
using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS1;
#ifdef GRID_ORDERED
constexpr U channels = 4;
constexpr auto outputFormat = DXGI_FORMAT_R32G32B32A32_FLOAT;
#else
constexpr U channels = 1;
constexpr auto outputFormat = DXGI_FORMAT_R32_FLOAT;
#endif
constexpr U outputBytes = channels * bytes, outputWords = channels * pixels;
constexpr U statsBase = arms * outputBytes;
#ifdef GRID_ATTRIBUTES
constexpr bool attributes = true;
constexpr const char* digests[] = {
    "176c29840a7188561c76231f355597cee6d210bf811eb98175a196de4e9afd8c",
    "8a9aecc4d5747577fffd9bf0594308863de033c190e5e653724b0e6ad2c78b6e"
};
static const D3D12_SHADER_BYTECODE probes[] = {
    {attribute0, sizeof(attribute0)}, {attribute1, sizeof(attribute1)}
};
#else
constexpr bool attributes = false;
constexpr const char* digests[] = {
    "a8c7ee53a30bfda6b5b0d163c225360e743418b1c46d3e22ecc921eafddf562e",
#ifdef GRID_GROUPED
    groupedDigest
#else
    "176c29840a7188561c76231f355597cee6d210bf811eb98175a196de4e9afd8c"
#endif
};
static const D3D12_SHADER_BYTECODE probes[] = {
#ifdef GRID_ORDERED
    {ordered_pixel, sizeof(ordered_pixel)}, {ordered_pixel, sizeof(ordered_pixel)}
#else
    {count_pixel, sizeof(count_pixel)}, {count_pixel, sizeof(count_pixel)}
#endif
};
#endif
constexpr const char* packDigest = "9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea";
// Separate rational scanline implementation in scanline.py. Require the
// edge-function images to match before any device work.
constexpr const char* imageDigests[] = {
    "16efa1665a67b1d5d8677db1ce29f65d2e6cd290e72c9378b1d92b2cedc2fb84",
    "fcc59c4fd3c2cb35b165633a83657a021a588e1bc0e0285761f05742055a6b89",
    "d85da584ec675e4892590b954638a971b5edfd9872c6d01b6f5adeb718cbfcfe",
    "88444022a9a38fe0ae031759a2dcc576622ee308cf41e8389dec87a41e4171f1"
};

static std::string sha(const unsigned char* data, ULONG n) {
    unsigned char output[32]{};
    require(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<PUCHAR>(data), n,
                       output, sizeof(output)) == 0, "SHA-256");
    std::string text;
    for (unsigned char byte : output) {
        constexpr char hex[] = "0123456789abcdef";
        text.push_back(hex[byte >> 4]);
        text.push_back(hex[byte & 15]);
    }
    return text;
}

static Bytes checked(const wchar_t* path, const char* expected) {
    std::ifstream file(std::filesystem::path(path), std::ios::binary | std::ios::ate);
    const std::streamoff size = file.tellg();
    require(size > 0 && size <= 2 * 1024 * 1024, "missing or oversized input");
    Bytes result(static_cast<size_t>(size));
    file.seekg(0);
    require(file.read(reinterpret_cast<char*>(result.data()), size).good(), "short input");
    require(sha(result.data(), ULONG(result.size())) == expected, "input digest mismatch");
    return result;
}

static void ok(HRESULT status, const char* task) {
    if (FAILED(status)) {
        std::ostringstream error;
        error << task << " failed 0x" << std::hex << U(status);
        throw std::runtime_error(error.str());
    }
}

// D3D12 walks a pipeline stream in pointer-aligned subobjects. Padding
// after a 4-byte aligned value is part of this ABI.
#ifdef _MSC_VER
#pragma warning(push)
#pragma warning(disable: 4324)
#endif
template<typename T> struct alignas(void*) Part {
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type;
    T value;
};

struct Pipeline {
    Part<ID3D12RootSignature*> root;
    Part<D3D12_SHADER_BYTECODE> mesh;
    Part<D3D12_SHADER_BYTECODE> pixel;
    Part<D3D12_BLEND_DESC> blend;
    Part<UINT> mask;
    Part<D3D12_RASTERIZER_DESC> raster;
    Part<D3D12_DEPTH_STENCIL_DESC> depth;
    Part<D3D12_RT_FORMAT_ARRAY> formats;
    Part<DXGI_SAMPLE_DESC> sampling;
    Part<D3D12_PRIMITIVE_TOPOLOGY_TYPE> topology;
};
#ifdef _MSC_VER
#pragma warning(pop)
#endif
static_assert(sizeof(void*) == 8 && sizeof(Part<DXGI_SAMPLE_DESC>) == 16);
static_assert(sizeof(Part<D3D12_BLEND_DESC>) % 8 == 0);

struct Inputs {
    std::array<Resource, slots> buffers;
    std::array<Resource, slots> textures;
};

class Device {
    ComPtr<ID3D12Device2> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList6> list;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12DescriptorHeap> visible, rtvs;
    ComPtr<ID3D12QueryHeap> queries;
    std::array<ComPtr<ID3D12PipelineState>, arms> variants;
    Resource target, readback;
    Resource fragments, zero, captured;
    UINT64 signal = 0;
    UINT step = 0;

    template<typename T> void feature(D3D12_FEATURE id, T& item) {
        ok(device->CheckFeatureSupport(id, &item, UINT(sizeof(T))), "feature support");
    }

    void adapter() {
        require(!GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version"), "native Windows only");
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> gpu;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&gpu)), "preferred adapter");
        DXGI_ADAPTER_DESC1 desc{};
        ok(gpu->GetDesc1(&desc), "adapter identity");
        require(!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) && desc.VendorId == 0x10de, "adapter refused");
        std::wcerr << L"adapter=" << desc.Description << L"\n";
        ok(D3D12CreateDevice(gpu.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS1 wave{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS7 mesh{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS9 stats{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS12 culled{};
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        D3D12_FEATURE_DATA_ROOT_SIGNATURE sig{D3D_ROOT_SIGNATURE_VERSION_1_1};
        D3D12_FEATURE_DATA_FORMAT_SUPPORT format{outputFormat};
        feature(D3D12_FEATURE_D3D12_OPTIONS, opts);
        feature(D3D12_FEATURE_D3D12_OPTIONS1, wave);
        feature(D3D12_FEATURE_D3D12_OPTIONS7, mesh);
        feature(D3D12_FEATURE_D3D12_OPTIONS9, stats);
        feature(D3D12_FEATURE_D3D12_OPTIONS12, culled);
        feature(D3D12_FEATURE_SHADER_MODEL, model);
        feature(D3D12_FEATURE_ROOT_SIGNATURE, sig);
        feature(D3D12_FEATURE_FORMAT_SUPPORT, format);
        require(wave.WaveOps && wave.WaveLaneCountMin == 32 && wave.WaveLaneCountMax == 32,
                "require native wave32");
        require(opts.ResourceBindingTier >= D3D12_RESOURCE_BINDING_TIER_3 &&
                mesh.MeshShaderTier >= D3D12_MESH_SHADER_TIER_1 &&
                model.HighestShaderModel >= D3D_SHADER_MODEL_6_6 &&
                sig.HighestVersion >= D3D_ROOT_SIGNATURE_VERSION_1_1 &&
                stats.MeshShaderPipelineStatsSupported, "mesh or binding features");
        require(culled.MSPrimitivesPipelineStatisticIncludesCulledPrimitives == D3D12_TRI_STATE_TRUE,
                "primitive statistics must include culled primitives");
        require((format.Support1 & D3D12_FORMAT_SUPPORT1_RENDER_TARGET) &&
                (format.Support1 & D3D12_FORMAT_SUPPORT1_BLENDABLE), "blendable float target");
    }

    void signature() {
        constexpr U registers[] = {3, 252, 255};
        D3D12_DESCRIPTOR_RANGE1 ranges[3]{};
        for (U i = 0; i < 3; ++i) {
            ranges[i] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, registers[i], 1,
                D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS |
                D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, i};
        }
        D3D12_ROOT_PARAMETER1 params[3]{};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        params[0].Constants = {0, 0, rootWords};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        params[1].DescriptorTable = {3, ranges};
        params[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        params[2].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        params[2].Descriptor = {0, 0, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE};
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
        desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
        desc.Desc_1_1 = {attributes ? 3u : 2u, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
        ComPtr<ID3DBlob> blob, errors;
        const HRESULT status = D3D12SerializeVersionedRootSignature(&desc, &blob, &errors);
        if (FAILED(status) && errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
        ok(status, "serialize root");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
            IID_PPV_ARGS(&root)), "root");
    }

    void pipeline(U arm, const Bytes& ms) {
        D3D12_BLEND_DESC blend{};
        auto& dest = blend.RenderTarget[0];
        dest.BlendEnable = TRUE;
        dest.SrcBlend = dest.SrcBlendAlpha = D3D12_BLEND_ONE;
        dest.DestBlend = dest.DestBlendAlpha = D3D12_BLEND_ONE;
        dest.BlendOp = dest.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        dest.LogicOp = D3D12_LOGIC_OP_NOOP;
        dest.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_RED;
#ifdef GRID_ORDERED
        // RGB = source + dest * 0.5. Alpha remains additive and counts hits.
        dest.DestBlend = D3D12_BLEND_BLEND_FACTOR;
        dest.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
#endif
        D3D12_RASTERIZER_DESC raster{};
        raster.FillMode = D3D12_FILL_MODE_SOLID;
        raster.CullMode = D3D12_CULL_MODE_NONE;
        raster.DepthClipEnable = TRUE;
        D3D12_DEPTH_STENCIL_DESC depth{};
        depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        depth.FrontFace = depth.BackFace = {D3D12_STENCIL_OP_KEEP, D3D12_STENCIL_OP_KEEP,
                                           D3D12_STENCIL_OP_KEEP, D3D12_COMPARISON_FUNC_ALWAYS};
        D3D12_RT_FORMAT_ARRAY formats{};
        formats.NumRenderTargets = 1;
        formats.RTFormats[0] = outputFormat;
        Pipeline stream{
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.Get()},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, {ms.data(), ms.size()}},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, probes[arm]},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, UINT_MAX},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, raster},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, depth},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, formats},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, {1, 0}},
            {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE},
        };
        const D3D12_PIPELINE_STATE_STREAM_DESC desc{sizeof(stream), &stream};
        ok(device->CreatePipelineState(&desc, IID_PPV_ARGS(&variants.at(arm))), "mesh PSO");
    }

    Resource create(D3D12_HEAP_TYPE type, D3D12_RESOURCE_DIMENSION dimension, UINT64 width, U height,
                    DXGI_FORMAT format, D3D12_RESOURCE_STATES state,
                    D3D12_RESOURCE_FLAGS flags = D3D12_RESOURCE_FLAG_NONE) {
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = type;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension = dimension;
        desc.Width = width;
        desc.Height = height;
        desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.Format = format;
        desc.SampleDesc.Count = 1;
        if (dimension == D3D12_RESOURCE_DIMENSION_BUFFER) desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        desc.Flags = flags;
        Resource resource;
        ok(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state,
            nullptr, IID_PPV_ARGS(&resource)), "resource");
        return resource;
    }

    void transition(ID3D12Resource* r, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition = {r, 0, before, after};
        list->ResourceBarrier(1, &barrier);
    }

    void populate(const Sample& sample, Inputs& keep) {
        auto handle = visible->GetCPUDescriptorHandleForHeapStart();
        for (U k = 0; k < slots; ++k, handle.ptr += step) {
            const auto& data = sample.input[k];
            const UINT64 n = data.size() * sizeof(U);
            auto& buffer = keep.buffers[k];
            buffer = create(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_DIMENSION_BUFFER, n, 1,
                            DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_GENERIC_READ);
            void* map = nullptr;
            const D3D12_RANGE empty{};
            ok(buffer->Map(0, &empty, &map), "upload map");
            std::memcpy(map, data.data(), size_t(n));
            buffer->Unmap(0, nullptr);
            D3D12_SHADER_RESOURCE_VIEW_DESC srv{};
            srv.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            srv.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
            if (kinds[k] == 1) {
                auto& texture = keep.textures[k];
                texture = create(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE1D,
                    data.size() / 4, 1, srv.Format, D3D12_RESOURCE_STATE_COPY_DEST);
                const auto desc = texture->GetDesc();
                D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
                src.pResource = buffer.Get();
                src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
                UINT rows = 0;
                UINT64 rowSize = 0, total = 0;
                device->GetCopyableFootprints(&desc, 0, 1, 0, &src.PlacedFootprint, &rows, &rowSize, &total);
                require(rows == 1 && rowSize == n && total == n && src.PlacedFootprint.Offset == 0 &&
                        src.PlacedFootprint.Footprint.RowPitch == n, "texture footprint");
                dst.pResource = texture.Get();
                dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
                list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
                transition(texture.Get(), D3D12_RESOURCE_STATE_COPY_DEST,
                           D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
                srv.Texture1D.MipLevels = 1;
                device->CreateShaderResourceView(texture.Get(), &srv, handle);
            } else {
                srv.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
                srv.Buffer.NumElements = U(data.size() / 4);
                if (kinds[k] == 11) {
                    srv.Format = DXGI_FORMAT_R32_TYPELESS;
                    srv.Buffer.NumElements = U(data.size());
                    srv.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
                }
                device->CreateShaderResourceView(buffer.Get(), &srv, handle);
            }
        }
        // Both pinned programs declare t255,space1 even though neither
        // creates a handle for it. Cover the entire declared signature.
        static_assert(rootView + 2 == slots);
        D3D12_SHADER_RESOURCE_VIEW_DESC unused{};
        unused.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        unused.Format = DXGI_FORMAT_R32_TYPELESS;
        unused.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        unused.Buffer.NumElements = 1;
        unused.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
        device->CreateShaderResourceView(nullptr, &unused, handle);
    }

    void record(U arm, [[maybe_unused]] const GridInput& sample) {
        const auto rtv = rtvs->GetCPUDescriptorHandleForHeapStart();
        const float clear[4]{};
        list->ClearRenderTargetView(rtv, clear, 0, nullptr);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->SetPipelineState(variants[arm].Get());
        if constexpr (attributes) {
            list->CopyBufferRegion(fragments.Get(), 0, zero.Get(), 0, captureBytes);
            transition(fragments.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            list->SetGraphicsRootUnorderedAccessView(2, fragments->GetGPUVirtualAddress());
        }
        list->BeginQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, arm);
#ifdef GRID_GROUPED
        groupedDispatch(list.Get(), arm, sample);
#else
        list->DispatchMesh(groups, 1, 1);
#endif
        list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, arm);
        if constexpr (attributes) {
            transition(fragments.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list->CopyBufferRegion(captured.Get(), UINT64(arm) * captureBytes, fragments.Get(), 0, captureBytes);
            transition(fragments.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        }
        transition(target.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
        src.pResource = target.Get();
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.pResource = readback.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint.Offset = UINT64(arm) * outputBytes;
        dst.PlacedFootprint.Footprint = {outputFormat, side, side, 1, pitch * channels};
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        transition(target.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
    }

    [[noreturn]] static void stopPending(const wchar_t* why, HRESULT status, HRESULT removal) noexcept {
        // This standalone process owns the submission. Never unwind Inputs or Device
        // when the queue may still be using their resources.
        std::fwprintf(stderr, L"mesh grid failed with pending work (%ls) status=0x%08lx removal=0x%08lx\n",
                      why, static_cast<ULONG>(status), static_cast<ULONG>(removal));
        std::fflush(stderr);
        std::_Exit(2);
    }

    void submitAndWait() noexcept {
        ID3D12CommandList* submitted[] = {list.Get()};
        queue->ExecuteCommandLists(1, submitted);
        const HRESULT status = queue->Signal(fence.Get(), ++signal);
        if (FAILED(status)) stopPending(L"signal", status, device->GetDeviceRemovedReason());
        // Correctness only. Poll without registering any event that could outlive
        // this wait. Device loss can set the completed value to UINT64_MAX.
        const auto start = GetTickCount64();
        for (;;) {
            const auto completed = fence->GetCompletedValue();
            const HRESULT removal = device->GetDeviceRemovedReason();
            if (FAILED(removal)) stopPending(L"device removed", status, removal);
            if (completed == signal) return;
            if (completed > signal) stopPending(L"unexpected fence value", status, removal);
            if (GetTickCount64() - start >= 30000) stopPending(L"30s timeout", status, removal);
            Sleep(1);
        }
    }

    void check(const GridInput& sample) {
#ifdef GRID_GROUPED
        const U launched = sample.rows * groups;
#else
        constexpr U launched = groups;
#endif
        const D3D12_RANGE span{0, statsBase + sizeof(Stats) * arms}, empty{};
        void* map = nullptr;
        ok(readback->Map(0, &span, &map), "readback map");
        Words results(arms * outputWords);
        std::array<Stats, arms> measured{};
        std::memcpy(results.data(), map, statsBase);
        std::memcpy(measured.data(), static_cast<const unsigned char*>(map) + statsBase, sizeof(measured));
        readback->Unmap(0, &empty);
        for (U arm = 0; arm < arms; ++arm) {
            const auto& countsNow = measured[arm];
            std::cout << "case=" << sample.index << " arm=" << arm
                      << " ms_invocations=" << countsNow.MSInvocations
                      << " ms_primitives=" << countsNow.MSPrimitives
                      << " ps_invocations=" << countsNow.PSInvocations << "\n";
            require(countsNow.MSInvocations == launched * 128 &&
                    countsNow.MSPrimitives == sample.triangles && countsNow.PSInvocations > 0,
                    "unexpected pipeline statistics");
            require(sample.expected.size() == outputWords, "wrong CPU plane extent");
            for (U i = 0; i < outputWords; ++i) {
                const U actual = results[arm * outputWords + i];
                if (actual != sample.expected[i]) {
                    std::cerr << "case=" << sample.index << " arm=" << arm << " x=" << (i / channels) % side
                              << " y=" << i / channels / side << " channel=" << i % channels
                              << " expected=" << std::bit_cast<float>(sample.expected[i])
                              << " actual=" << std::bit_cast<float>(actual) << "\n";
                    throw std::runtime_error("additive coverage mismatch");
                }
            }
#ifdef GRID_ORDERED
            const auto* plane = reinterpret_cast<const unsigned char*>(results.data() + arm * outputWords);
            std::cout << "ordered_readback=" << sample.index << " arm=" << arm
                      << " image=" << sha(plane, outputBytes) << '\n';
#endif
        }
    }

public:
    explicit Device(const std::array<Bytes, arms>& ms) {
        adapter();
        signature();
        for (U arm = 0; arm < arms; ++arm) pipeline(arm, ms[arm]);
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(list->Close(), "initial close");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        D3D12_QUERY_HEAP_DESC qh{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, arms, 0};
        ok(device->CreateQueryHeap(&qh, IID_PPV_ARGS(&queries)), "mesh statistics");
        D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, slots + 1,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        ok(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&visible)), "visible heap");
        step = device->GetDescriptorHandleIncrementSize(hd.Type);
        hd = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
        ok(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&rtvs)), "RTV heap");
        target = create(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, side, side,
            outputFormat, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        device->CreateRenderTargetView(target.Get(), nullptr, rtvs->GetCPUDescriptorHandleForHeapStart());
        readback = create(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_DIMENSION_BUFFER,
            statsBase + arms * sizeof(Stats), 1, DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_COPY_DEST);
        if constexpr (attributes) {
            constexpr auto buffer = D3D12_RESOURCE_DIMENSION_BUFFER;
            zero = create(D3D12_HEAP_TYPE_UPLOAD, buffer, captureBytes, 1, DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_GENERIC_READ);
            fragments = create(D3D12_HEAP_TYPE_DEFAULT, buffer, captureBytes, 1, DXGI_FORMAT_UNKNOWN,
                D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            captured = create(D3D12_HEAP_TYPE_READBACK, buffer, arms * captureBytes, 1, DXGI_FORMAT_UNKNOWN,
                D3D12_RESOURCE_STATE_COPY_DEST);
            const D3D12_RANGE empty{};
            void* ptr{};
            ok(zero->Map(0, &empty, &ptr), "fragment clear map");
            std::memset(ptr, 0, captureBytes);
            zero->Unmap(0, nullptr);
        }
    }

    void run(const GridInput& sample) {
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
        Inputs keep;
        populate(sample, keep);
        ID3D12DescriptorHeap* heaps[] = {visible.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->SetGraphicsRootSignature(root.Get());
#ifndef GRID_GROUPED
        list->SetGraphicsRoot32BitConstants(0, 8, sample.b0.data(), 0);
#endif
        auto table = visible->GetGPUDescriptorHandleForHeapStart();
        table.ptr += UINT64(step) * rootView;
        list->SetGraphicsRootDescriptorTable(1, table);
        const D3D12_VIEWPORT viewport{0, 0, float(side), float(side), 0, 1};
        const D3D12_RECT scissor{0, 0, LONG(side), LONG(side)};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &scissor);
#ifdef GRID_ORDERED
        const float factors[4] = {0.5f, 0.5f, 0.5f, 0.5f};
        list->OMSetBlendFactor(factors);
#endif
        for (U arm = 0; arm < arms; ++arm) record(arm ^ (sample.index & 1), sample);
        list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1,
                               0, arms, readback.Get(), statsBase);
        ok(list->Close(), "close");
        submitAndWait();
        check(sample);
        if constexpr (attributes) {
            Words data(arms * sites * slab);
            const D3D12_RANGE span{0, arms * captureBytes}, empty{};
            void* ptr{};
            ok(captured->Map(0, &span, &ptr), "fragment result map");
            std::memcpy(data.data(), ptr, span.End);
            captured->Unmap(0, &empty);
            checkFragments(sample, data);
        }
    }
};

int wmain(int argc, wchar_t** argv) try {
    const bool gpu = argc == 5 && std::wstring_view(argv[1]) == L"--gpu";
    require(gpu || (argc == 5 && std::wstring_view(argv[1]) == L"--cpu"),
            "usage: mesh_grid --cpu|--gpu inputs.bin control.dxil trial.dxil");
    edges();
    auto samples = parse(checked(argv[2], packDigest));
    const std::array<Bytes, arms> modules{checked(argv[3], digests[0]), checked(argv[4], digests[1])};
    U total = 0, active = 0;
    for (const auto& sample : samples) {
        require(sha(reinterpret_cast<const unsigned char*>(sample.expected.data()), bytes) ==
                imageDigests[sample.index % 4], "CPU scanline digest");
        total += sample.triangles;
        active += sample.nondegenerate;
    }
    require(total == 1802 && active == 1798, "geometry totals");
    if constexpr (attributes) testFragments();
    for (const auto& probe : probes)
        std::cout << "pixel_sha256=" << sha(static_cast<const unsigned char*>(probe.pShaderBytecode),
            ULONG(probe.BytecodeLength)) << "\n";
#ifdef GRID_GROUPED
#ifdef GRID_ORDERED
    const auto trials = orderedCases(samples, sha);
#else
    const auto trials = groupedCases(samples, sha);
#endif
    if (gpu) {
        Device runner(modules);
        for (const auto& sample : trials) runner.run(sample);
    }
#ifdef GRID_ORDERED
    std::cout << "pass ordered mode=" << (gpu ? "device" : "cpu") << " cases=" << trials.size()
              << " groups_per_arm=152 triangles_per_arm=223 nondegenerate_per_arm=169"
              << " gpu_arms=" << (gpu ? arms : 0) << " words_checked="
              << (gpu ? arms * trials.size() * outputWords : 0) << "\n";
#else
    std::cout << "pass grouped mode=" << (gpu ? "device" : "cpu") << " cases=" << trials.size()
              << " groups_per_arm=672 triangles_per_arm=43587 nondegenerate_per_arm=43533"
              << " gpu_arms=" << (gpu ? arms : 0) << " pixels_checked="
              << (gpu ? arms * trials.size() * pixels : 0) << "\n";
#endif
#else
    if (gpu) {
        Device runner(modules);
        for (const auto& sample : samples) runner.run(sample);
    }
    std::cout << "pass mode=" << (gpu ? "device" : "cpu") << " cases=" << cases
              << " groups_per_arm=" << cases * groups << " triangles_per_arm=" << total
              << " nondegenerate_per_arm=" << active << " gpu_arms=" << (gpu ? arms : 0)
              << " pixels_checked=" << (gpu ? arms * cases * pixels : 0) << "\n";
#endif
    return 0;
} catch (const std::exception& error) {
    std::cerr << "mesh grid failed: " << error.what() << "\n";
    return 1;
}
