// Standalone synthetic post-process comparison. See README.md for scope and controls.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <bit>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <set>
#include <span>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;
using U32 = uint32_t;
using U64 = uint64_t;
using Bytes = std::vector<uint8_t>;
using Span = std::span<const uint8_t>;
using Shape = std::array<U32, 3>;
constexpr DXGI_FORMAT rgba = DXGI_FORMAT_R16G16B16A16_FLOAT;
constexpr U32 count = 26, native = count, negative = native + 23;
constexpr U32 heapSlot = 606783;
constexpr U32 offsets[count] = {74,73,72,4,6,35,70,36,68,21,69,61,71,54,50,64,56,67,38,63,32,40,46,33,37,65};
constexpr U32 kinds[count] = {0,0,0,1,1,1,4,4,4,5,6,4,4,3,6,4,6,4,6,6,2,4,3,2,3,4};
constexpr U32 shifts[count] = {0,0,0,4,12,8};

void require(bool value, const char* what) {
    if (!value) throw std::runtime_error(what);
}

void ok(HRESULT hr, const char* what) {
    if (FAILED(hr)) {
        std::ostringstream s;
        s << what << " (0x" << std::hex << unsigned(hr) << ")";
        throw std::runtime_error(s.str());
    }
}

using Hash = std::array<uint8_t, 32>;

Hash digest(Span input) {
    Hash result{};
    BCRYPT_ALG_HANDLE provider{};
    require(input.size() <= UINT32_MAX, "SHA-256 input too large");
    require(BCryptOpenAlgorithmProvider(&provider, BCRYPT_SHA256_ALGORITHM, nullptr, 0) >= 0, "SHA-256 provider");
    const auto status = BCryptHash(provider, nullptr, 0, const_cast<PUCHAR>(input.data()),
        U32(input.size()), result.data(), U32(result.size()));
    BCryptCloseAlgorithmProvider(provider, 0);
    require(status >= 0, "SHA-256");
    return result;
}

std::string hex(Hash hash) {
    std::ostringstream out;
    for (auto byte : hash) out << std::hex << std::setfill('0') << std::setw(2) << unsigned(byte);
    return out.str();
}

struct Reader {
    Span data;

    Span take(size_t n) {
        require(n <= data.size(), "truncated pack");
        auto head = data.first(n);
        data = data.subspan(n);
        return head;
    }

    U32 word() {
        U32 n;
        std::memcpy(&n, take(4).data(), 4);
        return n;
    }
};

struct Pack {
    Bytes storage;
    Hash hash{};
    U32 filmic, width, height, seed, variant = 0, inlineCb = 0;
    std::array<Span, 3> shaders;
    std::array<Span, count> payload;

    Shape shape(U32 i) const {
        constexpr U32 sizes[] = {1360,80,64,8,1536,64};
        if (i < 6) return {sizes[i],1,1};
        if (i == 6 || i == 15) return {width,height,1};
        if (kinds[i] == 2) return {i == 20 ? 1u : 2u,1,1};
        if (kinds[i] == 3) return {128,1,1};
        if (kinds[i] == 5) return {64,64,32};
        if (kinds[i] == 6) return {33,33,33};
        return {64,64,1};
    }

    explicit Pack(const std::filesystem::path& file) {
        std::ifstream input(file, std::ios::binary | std::ios::ate);
        const auto size = std::streamoff(input.tellg());
        require(size >= 128 && size <= 96 * 1024 * 1024, "missing or oversized pack");
        storage.resize(size_t(size));
        require(bool(input.seekg(0).read(reinterpret_cast<char*>(storage.data()), size)), "pack read");
        Reader in{Span(storage).first(storage.size()-32)};
        hash = digest(in.data);
        require(std::memcmp(hash.data(), storage.data()+in.data.size(), 32) == 0, "pack checksum");
        const auto header = in.take(4);
        const bool promoted = std::memcmp(header.data(), "FSP1", 4) == 0;
        require(promoted || std::memcmp(header.data(), "FSR1", 4) == 0, "unknown pack version");
        filmic = in.word();
        width = in.word();
        height = in.word();
        seed = in.word();
        if (promoted) {
            variant = in.word();
            inlineCb = in.word();
            require((variant == 1 || variant == 2) && inlineCb <= 1, "unsupported promotion");
        }
        require(filmic <= 1 && ((width == 257 && height == 193) || (width == 2560 && height == 1440)), "mode or grid");
        for (auto& shader : shaders) {
            const auto n = in.word();
            require(n >= 32 && n <= 65536, "shader length");
            shader = in.take(n);
            require(std::memcmp(shader.data(), "DXBC", 4) == 0, "shader container");
        }
        require(digest(shaders[1]) != digest(shaders[2]), "identical arms");
        for (U32 i = 0; i < count; ++i) {
            require(in.word() == kinds[i] && in.word() == offsets[i], "binding order or kind");
            const auto dims = shape(i);
            require(Shape{in.word(), in.word(), in.word()} == dims, "binding shape");
            const U32 bytes = kinds[i] < 2 ? 1 : kinds[i] == 2 ? 16 : 8;
            const U64 expected = U64(dims[0]) * dims[1] * dims[2] * bytes;
            require(in.word() == expected, "binding size");
            payload[i] = in.take(size_t(expected));
        }
        require(in.data.empty(), "trailing data");
        // The synthetic 3D mode bit, display mode and noise layer must match the envelope.
        U32 mainMode, displayMode, layer;
        std::memcpy(&mainMode, payload[0].data()+1300, 4);
        std::memcpy(&displayMode, payload[2].data()+12, 4);
        std::memcpy(&layer, payload[4].data()+shifts[4]+1520, 4);
        require(mainMode == (filmic ? 0x3f800000u : 0u) && displayMode == filmic && layer == (seed & 31), "mismatched constants");
    }
};

// One optional graphics-clock sample on each side of a block submission.
// DXGI and NVML ordering can differ. Decline ambiguous multi-NVIDIA setups.
struct Clock {
    HMODULE module{};
    void* gpu{};
    int (*shutdown)(){};
    int (*read)(void*, U32, U32*){};

    template<class F> F symbol(const char* name) {
        return std::bit_cast<F>(GetProcAddress(module, name));
    }

    void start(IDXGIAdapter3* current) {
        DXGI_ADAPTER_DESC1 desc{};
        if (FAILED(current->GetDesc1(&desc)) || desc.VendorId != 0x10de) return;
        ComPtr<IDXGIFactory6> factory;
        if (FAILED(current->GetParent(IID_PPV_ARGS(&factory)))) return;
        U32 nvidia = 0;
        for (U32 i=0; ; ++i) {
            ComPtr<IDXGIAdapter1> adapter;
            auto hr = factory->EnumAdapters1(i, &adapter);
            if (hr == DXGI_ERROR_NOT_FOUND) break;
            if (FAILED(hr) || FAILED(adapter->GetDesc1(&desc))) return;
            if (desc.VendorId == 0x10de) ++nvidia;
        }
        if (nvidia != 1) return;
        module = LoadLibraryExW(L"nvml.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!module) return;
        auto init = symbol<int(*)()>("nvmlInit_v2");
        auto close = symbol<int(*)()>("nvmlShutdown");
        auto number = symbol<int(*)(U32*)>("nvmlDeviceGetCount_v2");
        auto device = symbol<int(*)(U32,void**)>("nvmlDeviceGetHandleByIndex_v2");
        if (!init || !close || !number || !device || init() != 0) return;
        shutdown = close;
        U32 n = 0;
        if (number(&n) != 0 || n != 1 || device(0,&gpu) != 0) return;
        read = symbol<decltype(read)>("nvmlDeviceGetClockInfo");
    }

    U32 mhz() const {
        U32 result = 0;
        return read && gpu && read(gpu,0,&result) == 0 ? result : 0;
    }

    ~Clock() {
        if (shutdown) shutdown();
        if (module) FreeLibrary(module);
    }
};

struct Replay {
    const Pack& p;
    Clock clock;
    U32 before = 0, after = 0;
    ComPtr<IDXGIAdapter3> adapter;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    U64 serial = 0, hz = 0;
    ComPtr<ID3D12QueryHeap> queries;
    ComPtr<ID3D12DescriptorHeap> views, targets;
    U32 step = 0;
    ComPtr<ID3D12RootSignature> root[2];
    ComPtr<ID3D12PipelineState> pipeline[2];
    Resource inputs[count], table, shift, target, times, back;
    Resource heapData, wrongTable, alteredCb[4];
    std::vector<Resource> uploads;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT dst{};
    U64 blockSize = 0;
    Bytes expected;

    explicit Replay(const Pack& pack) : p(pack) {
        ComPtr<IDXGIFactory6> factory;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "DXGI factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 desc{};
        ok(adapter->GetDesc1(&desc), "adapter info");
        require(!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software adapter");
        std::wcerr << L"adapter=" << desc.Description << L"\n";
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)), "shader model");
        require(model.HighestShaderModel >= D3D_SHADER_MODEL_6_6, "shader model 6.6 required");
        D3D12_COMMAND_QUEUE_DESC q{};
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(queue->GetTimestampFrequency(&hz), "timestamp frequency");
        require(hz != 0, "zero timestamp frequency");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        D3D12_QUERY_HEAP_DESC query{D3D12_QUERY_HEAP_TYPE_TIMESTAMP,8,0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&queries)), "query heap");
        D3D12_DESCRIPTOR_HEAP_DESC srv{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            p.inlineCb ? heapSlot + 1 : negative + 23, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,0};
        ok(device->CreateDescriptorHeap(&srv, IID_PPV_ARGS(&views)), "view heap");
        step = device->GetDescriptorHandleIncrementSize(srv.Type);
        D3D12_DESCRIPTOR_HEAP_DESC rtv{D3D12_DESCRIPTOR_HEAP_TYPE_RTV,1,D3D12_DESCRIPTOR_HEAP_FLAG_NONE,0};
        ok(device->CreateDescriptorHeap(&rtv, IID_PPV_ARGS(&targets)), "target heap");
        initialize();
        submit();
        uploads.clear();
        build(false);
        build(true);
    }

    void submit() {
        ok(list->Close(), "list close");
        ID3D12CommandList* lists[]{list.Get()};
        queue->ExecuteCommandLists(1, lists);
        ok(queue->Signal(fence.Get(), ++serial), "signal");
        ok(fence->SetEventOnCompletion(serial, nullptr), "wait");
        require(fence->GetCompletedValue() == serial, "GPU removed");
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
    }

    Resource alloc(const D3D12_RESOURCE_DESC& desc, D3D12_HEAP_TYPE type, D3D12_RESOURCE_STATES state) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = type;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        Resource out;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(&out)), "resource");
        return out;
    }

    Resource buffer(U64 size, D3D12_HEAP_TYPE type) {
        D3D12_RESOURCE_DESC b{};
        b.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        b.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        b.Width = size;
        b.Height = b.SampleDesc.Count = 1;
        b.DepthOrArraySize = b.MipLevels = 1;
        return alloc(b, type, type == D3D12_HEAP_TYPE_UPLOAD ? D3D12_RESOURCE_STATE_GENERIC_READ : D3D12_RESOURCE_STATE_COPY_DEST);
    }

    void barrier(const Resource& resource, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
        D3D12_RESOURCE_BARRIER b{};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition = {resource.Get(), D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to};
        list->ResourceBarrier(1, &b);
    }

    Resource upload(Span data) {
        auto up = buffer(data.size(), D3D12_HEAP_TYPE_UPLOAD);
        void* mem = nullptr;
        D3D12_RANGE empty{};
        ok(up->Map(0, &empty, &mem), "upload map");
        std::memcpy(mem, data.data(), data.size());
        up->Unmap(0, nullptr);
        uploads.push_back(up);
        return up;
    }

    Resource gpuBuffer(Span data) {
        const auto src = upload(data);
        auto out = buffer(data.size(), D3D12_HEAP_TYPE_DEFAULT);
        list->CopyBufferRegion(out.Get(), 0, src.Get(), 0, data.size());
        barrier(out, D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        return out;
    }

    static D3D12_TEXTURE_COPY_LOCATION texture(const Resource& resource, U32 index = 0) {
        D3D12_TEXTURE_COPY_LOCATION l{};
        l.pResource = resource.Get();
        l.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        l.SubresourceIndex = index;
        return l;
    }

    static D3D12_TEXTURE_COPY_LOCATION placed(const Resource& resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT row) {
        D3D12_TEXTURE_COPY_LOCATION l{};
        l.pResource = resource.Get();
        l.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        l.PlacedFootprint = row;
        return l;
    }

    static D3D12_RESOURCE_DESC image(U32 kind, Shape shape) {
        D3D12_RESOURCE_DESC d{};
        d.Dimension = kind == 3 ? D3D12_RESOURCE_DIMENSION_TEXTURE1D :
            kind == 6 ? D3D12_RESOURCE_DIMENSION_TEXTURE3D : D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = shape[0];
        d.Height = shape[1];
        d.DepthOrArraySize = UINT16(shape[2]);
        d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        d.Format = rgba;
        return d;
    }

    Resource gpuTexture(U32 kind, Shape shape, Span data) {
        const auto d = image(kind, shape);
        auto out = alloc(d, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST);
        const auto slices = kind == 5 ? shape[2] : 1u;
        std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> rows(slices);
        U64 bytes = 0;
        device->GetCopyableFootprints(&d, 0, slices, 0, rows.data(), nullptr, nullptr, &bytes);
        require(bytes > 0 && bytes < 64 * 1024 * 1024, "invalid footprint");
        Bytes padded(size_t(bytes), 0);
        Reader source{data};
        for (const auto& row : rows) {
            const auto& f = row.Footprint;
            require(row.Offset % 512 == 0 && f.RowPitch % 256 == 0 && f.RowPitch >= f.Width * 8 &&
                f.Width == shape[0] && f.Height == shape[1] && f.Depth == (kind == 6 ? shape[2] : 1), "bad pitch or size");
            for (U32 y = 0; y < f.Height * f.Depth; ++y) {
                const auto start = row.Offset + U64(y) * f.RowPitch;
                auto next = source.take(f.Width * 8);
                require(start <= bytes && bytes - start >= next.size(), "row exceeds footprint");
                std::memcpy(padded.data() + start, next.data(), next.size());
            }
        }
        require(source.data.empty(), "short texture upload");
        auto src = upload(padded);
        for (U32 i = 0; i < slices; ++i) {
            auto from = placed(src, rows[i]);
            auto to = texture(out, i);
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        }
        barrier(out, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        return out;
    }

    void srv(U32 i, U32 handle, U32 start = 0) {
        auto kind = kinds[i];
        D3D12_SHADER_RESOURCE_VIEW_DESC d{};
        d.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        d.Format = rgba;
        if (kind <= 2) {
            const U32 bytes = kind == 2 ? 16u : 4u;
            const auto size = p.payload[i].size() - (start ? shifts[i] : 0);
            require(start % 16 == 0 && size % bytes == 0 && size + start <= inputs[i]->GetDesc().Width, "bad buffer SRV");
            d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            d.Format = kind == 2 ? DXGI_FORMAT_R32G32B32A32_FLOAT : DXGI_FORMAT_R32_TYPELESS;
            d.Buffer.FirstElement = start / bytes;
            d.Buffer.NumElements = U32(size / bytes);
            d.Buffer.Flags = kind == 2 ? D3D12_BUFFER_SRV_FLAG_NONE : D3D12_BUFFER_SRV_FLAG_RAW;
        } else if (kind == 3) {
            d.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
            d.Texture1D.MipLevels = 1;
        } else if (kind == 4) {
            d.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            d.Texture2D.MipLevels = 1;
        } else if (kind == 5) {
            d.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
            d.Texture2DArray.MipLevels = 1;
            d.Texture2DArray.ArraySize = p.shape(i)[2];
        } else {
            d.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
            d.Texture3D.MipLevels = 1;
        }
        require(handle < negative + 23, "descriptor out of bounds");
        auto cpu = views->GetCPUDescriptorHandleForHeapStart();
        cpu.ptr += size_t(handle) * step;
        device->CreateShaderResourceView(inputs[i].Get(), &d, cpu);
    }

    void inlineDescriptors(std::array<U32,76>& words) {
        // Exercise the high-bit offset path in open_cbv with nonzero offsets.
        Bytes heap(16,0);
        for (U32 i=0; i<3; ++i) {
            require(heap.size() % 16 == 0, "bad inline alignment");
            words[offsets[i]] = 0x80000000u | U32(heap.size() / 16);
            heap.insert(heap.end(), p.payload[i].begin(), p.payload[i].end());
        }
        heapData = gpuBuffer(heap);
        auto handle = views->GetCPUDescriptorHandleForHeapStart();
        require(views->GetDesc().NumDescriptors > heapSlot, "inline heap slot unavailable");
        handle.ptr += size_t(heapSlot) * step;
        D3D12_SHADER_RESOURCE_VIEW_DESC d{};
        d.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        d.Format = DXGI_FORMAT_R32_TYPELESS;
        d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        d.Buffer.NumElements = U32(heap.size() / 4);
        d.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
        device->CreateShaderResourceView(heapData.Get(), &d, handle);
    }

    void controls() {
        // D changes dither amplitude, E bloom jitter, F the display mode, and
        // G the cross-row sRGB transfer. Inactive branches must remain exact.
        const auto altered = [&](U32 id, U32 index, U32 offset, Span values) {
            const auto data = p.payload[index];
            require(offset + values.size() <= data.size(), "control out of bounds");
            Bytes b(data.begin(),data.end());
            std::memcpy(b.data()+offset,values.data(),values.size());
            b.resize((b.size()+255) & ~size_t(255));
            alteredCb[id] = gpuBuffer(b);
            require(alteredCb[id]->GetGPUVirtualAddress() % 256 == 0, "control CBV alignment");
        };
        const float dither[]{.5f,.75f,.125f}, jitter[]{.45f,-.375f}, srgb[]{8.f,.65f,1.125f,.15f};
        const U32 mode = p.filmic ^ 1;
        altered(0,0,384,{reinterpret_cast<const uint8_t*>(dither),sizeof(dither)});
        altered(1,1,64,{reinterpret_cast<const uint8_t*>(jitter),sizeof(jitter)});
        altered(2,2,12,{reinterpret_cast<const uint8_t*>(&mode),sizeof(mode)});
        altered(3,2,44,{reinterpret_cast<const uint8_t*>(srgb),sizeof(srgb)});
    }

    void initialize() {
        std::array<U32, 76> words{};
        words.fill(999999);
        for (U32 i = 0; i < count; ++i) {
            require(offsets[i] < words.size() && words[offsets[i]] == 999999, "bad table index");
            words[offsets[i]] = i;
            const auto data = p.payload[i];
            U32 rebased = 0;
            if (kinds[i] < 3) {
                Bytes b(data.begin(), data.end());
                if (kinds[i] == 0) b.resize((b.size() + 255) & ~size_t(255));
                if (kinds[i] == 1) {
                    // Both arms have immutable data in the same allocation.
                    // B needs an aligned view starting after A's non-aligned prefix.
                    rebased = (U32(b.size()) + 15) & ~15u;
                    b.resize(rebased);
                    b.insert(b.end(), data.begin() + shifts[i], data.end());
                }
                inputs[i] = gpuBuffer(b);
                if (kinds[i] == 0) require(inputs[i]->GetGPUVirtualAddress() % 256 == 0, "unaligned CBV");
            } else {
                inputs[i] = gpuTexture(kinds[i], p.shape(i), data);
            }
            srv(i, i);
            if (i >= 3) {
                srv(i, native + i - 3, rebased);
                if (i != 6) srv(i, negative + i - 3, rebased);
            }
        }
        // Wrong but type-compatible scene input in a separate immutable descriptor table.
        srv(8, negative + 3);
        if (p.inlineCb) inlineDescriptors(words);
        table = gpuBuffer(Span(reinterpret_cast<const uint8_t*>(words.data()), sizeof(words)));
        if (p.variant) {
            words[offsets[6]] = 8;
            wrongTable = gpuBuffer(Span(reinterpret_cast<const uint8_t*>(words.data()), sizeof(words)));
            controls();
        }
        shift = gpuBuffer(Span(reinterpret_cast<const uint8_t*>(shifts), sizeof(shifts)));
        auto d = image(4, Shape{p.width,p.height,1});
        d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        target = alloc(d, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_RENDER_TARGET);
        device->CreateRenderTargetView(target.Get(), nullptr, targets->GetCPUDescriptorHandleForHeapStart());
        U64 bytes = 0;
        device->GetCopyableFootprints(&d, 0, 1, 0, &dst, nullptr, nullptr, &bytes);
        require(dst.Offset == 0 && dst.Footprint.RowPitch >= 8 * p.width &&
            dst.Footprint.RowPitch % 256 == 0 && bytes <= 64 * 1024 * 1024 && bytes > 0, "invalid render footprint");
        blockSize = (bytes + 511) & ~U64(511);
        back = buffer(blockSize * 4, D3D12_HEAP_TYPE_READBACK);
        times = buffer(8 * sizeof(U64), D3D12_HEAP_TYPE_READBACK);
    }

    void build(bool fixed) {
        D3D12_ROOT_PARAMETER params[26]{};
        D3D12_DESCRIPTOR_RANGE promoted[20]{};
        const bool nativeLayout = fixed && !p.variant;
        U32 n = nativeLayout ? 4 : 3;
        for (auto& item : params) item.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        D3D12_DESCRIPTOR_RANGE range{D3D12_DESCRIPTOR_RANGE_TYPE_SRV,23,0,0,0};
        if (nativeLayout) {
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[0].DescriptorTable = {1,&range};
            for (U32 i = 0; i < 3; ++i) {
                params[i+1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
                params[i+1].Descriptor = {i,0};
            }
        } else {
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            params[0].Constants = {0,0,12};
            for (U32 i = 0; i < 2; ++i) {
                params[i+1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
                params[i+1].Descriptor = {252+i,1};
            }
            if (fixed) {
                for (U32 i=0; i<3; ++i) {
                    params[n].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
                    params[n++].Descriptor = {128+i,1};
                }
                if (p.variant == 2) {
                    for (U32 i=0; i<20; ++i) {
                        promoted[i] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV,1,i,2,0};
                        params[n].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
                        params[n++].DescriptorTable = {1,&promoted[i]};
                    }
                }
            }
        }
        D3D12_STATIC_SAMPLER_DESC samplers[3]{};
        for (U32 i = 0; i < 3; ++i) {
            auto& s = samplers[i];
            s.Filter = i == 0 ? D3D12_FILTER_MIN_MAG_MIP_POINT : D3D12_FILTER_MIN_MAG_MIP_LINEAR;
            s.AddressU = s.AddressV = s.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            s.MaxAnisotropy = 1;
            s.ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS;
            s.MaxLOD = D3D12_FLOAT32_MAX;
            s.ShaderRegister = i;
            s.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        }
        D3D12_ROOT_SIGNATURE_DESC layout{n,params,3,samplers,
            nativeLayout ? D3D12_ROOT_SIGNATURE_FLAG_NONE : D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
        ComPtr<ID3DBlob> code, errors;
        const auto hr = D3D12SerializeRootSignature(&layout, D3D_ROOT_SIGNATURE_VERSION_1, &code, &errors);
        if (FAILED(hr) && errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
        ok(hr, "root signature serialization");
        ok(device->CreateRootSignature(0, code->GetBufferPointer(), code->GetBufferSize(),
            IID_PPV_ARGS(&root[fixed])), "root signature");
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d{};
        d.pRootSignature = root[fixed].Get();
        d.VS = {p.shaders[0].data(),p.shaders[0].size()};
        const auto ps = p.shaders[fixed ? 2 : 1];
        d.PS = {ps.data(),ps.size()};
        d.SampleMask = UINT_MAX;
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.RasterizerState.DepthClipEnable = TRUE;
        d.NumRenderTargets = 1;
        d.RTVFormats[0] = rgba;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        d.SampleDesc.Count = 1;
        ok(device->CreateGraphicsPipelineState(&d, IID_PPV_ARGS(&pipeline[fixed])), "pipeline creation");
    }

    void draw(char arm) {
        const bool fixed = arm != 'A';
        list->SetGraphicsRootSignature(root[fixed].Get());
        list->SetPipelineState(pipeline[fixed].Get());
        if (fixed && !p.variant) {
            auto gpu = views->GetGPUDescriptorHandleForHeapStart();
            gpu.ptr += U64(arm == 'C' ? negative : native) * step;
            list->SetGraphicsRootDescriptorTable(0, gpu);
            for (U32 i=0; i<3; ++i) list->SetGraphicsRootConstantBufferView(i+1, inputs[i]->GetGPUVirtualAddress());
        } else {
            U32 user[12]{};
            user[9] = 32 * 32;
            list->SetGraphicsRoot32BitConstants(0, 12, user, 0);
            list->SetGraphicsRootShaderResourceView(1, (arm == 'C' ? wrongTable : table)->GetGPUVirtualAddress());
            list->SetGraphicsRootShaderResourceView(2, shift->GetGPUVirtualAddress());
            if (fixed) {
                const U32 control = arm >= 'D' && arm <= 'G' ? U32(arm-'D') : UINT_MAX;
                for (U32 i=0; i<3; ++i) {
                    const bool change = control == i || (control == 3 && i == 2);
                    auto& source = change ? alteredCb[control] : inputs[i];
                    list->SetGraphicsRootConstantBufferView(3+i,source->GetGPUVirtualAddress());
                }
                if (p.variant == 2) {
                    for (U32 i=0; i<20; ++i) {
                        auto gpu = views->GetGPUDescriptorHandleForHeapStart();
                        gpu.ptr += U64((arm == 'C' && i == 0) ? 8 : 6+i) * step;
                        list->SetGraphicsRootDescriptorTable(6+i,gpu);
                    }
                }
            }
        }
        list->DrawInstanced(3,1,0,0);
    }

    void validate(const std::string& order) {
        const U32 rowBytes = p.width * 8;
        Bytes actual(size_t(rowBytes) * p.height);
        const U64 used = U64(dst.Footprint.RowPitch) * (p.height-1) + rowBytes;
        require(used <= blockSize, "short readback allocation");
        D3D12_RANGE empty{};
        for (U32 i=0; i<4; ++i) {
            const auto start = i * blockSize;
            const D3D12_RANGE read{size_t(start),size_t(start + used)};
            void* mem{};
            ok(back->Map(0, &read, &mem), "image map");
            const auto* src = static_cast<const uint8_t*>(mem) + start;
            for (U32 y=0; y<p.height; ++y) {
                std::memcpy(actual.data() + size_t(y) * rowBytes, src + size_t(y) * dst.Footprint.RowPitch, rowBytes);
            }
            back->Unmap(0, &empty);
            if (expected.empty()) {
                require(order[i] == 'A', "invalid initial arm");
                std::set<U64> distinct;
                for (size_t j=0; j<actual.size(); j+=8) {
                    U64 pixel = 0;
                    std::memcpy(&pixel, actual.data()+j, 8);
                    for (U32 channel=0; channel<4; ++channel) {
                        const auto bits = U32(pixel >> (16*channel)) & 0xffff;
                        require((bits & 0x7c00) != 0x7c00 && bits != 0xcc00, "nonfinite or uncleared pixel");
                    }
                    if (distinct.size() < 128) distinct.insert(pixel);
                }
                require(distinct.size() >= 128, "degenerate scene");
                expected = actual;
            } else if (order[i] == 'C' || order[i] == 'D' || order[i] == 'F' ||
                       order[i] == (p.filmic ? 'E' : 'G')) {
                if (actual == expected) throw std::runtime_error(std::string("negative control matched: ") + order[i]);
            } else if (actual != expected) {
                auto it = std::mismatch(actual.begin(), actual.end(), expected.begin());
                const auto offset = size_t(it.first - actual.begin());
                throw std::runtime_error("image mismatch at x=" + std::to_string(offset % rowBytes / 8) +
                    " y=" + std::to_string(offset / rowBytes) + " arm=" + order[i]);
            }
        }
    }

    std::array<U64,4> block(const std::string& order) {
        require(order.size() == 4, "bad block order");
        const auto rtv = targets->GetCPUDescriptorHandleForHeapStart();
        const D3D12_VIEWPORT vp{0,0,float(p.width),float(p.height),0,1};
        const D3D12_RECT rect{0,0,LONG(p.width),LONG(p.height)};
        ID3D12DescriptorHeap* heaps[]{views.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->RSSetViewports(1,&vp);
        list->RSSetScissorRects(1,&rect);
        list->OMSetRenderTargets(1,&rtv,FALSE,nullptr);
        for (U32 i=0; i<4; ++i) {
            const float clear[4]{-16,-16,-16,-16};
            list->ClearRenderTargetView(rtv, clear, 0, nullptr);
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, i*2);
            draw(order[i]);
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, i*2+1);
            barrier(target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
            auto from = texture(target);
            auto row = dst;
            row.Offset = blockSize * i;
            auto to = placed(back,row);
            list->CopyTextureRegion(&to,0,0,0,&from,nullptr);
            barrier(target, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
        }
        list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP,0,8,times.Get(),0);
        before = clock.mhz();
        submit();
        after = clock.mhz();
        validate(order);
        void* data = nullptr;
        U64 ticks[8]{};
        ok(times->Map(0,nullptr,&data), "timestamp map");
        std::memcpy(ticks,data,sizeof(ticks));
        D3D12_RANGE empty{};
        times->Unmap(0,&empty);
        std::array<U64,4> delta{};
        require(std::is_sorted(ticks, ticks+8), "nonmonotonic timestamps");
        for (U32 i=0; i<4; ++i) {
            delta[i] = ticks[i*2+1] - ticks[i*2];
            require(delta[i] > 0, "empty timing interval");
        }
        return delta;
    }

    void run(U32 blocks) {
        if (blocks) clock.start(adapter.Get());
        block("ABAC");
        block("BAAB");
        if (p.variant) block("DEFG");
        std::ostringstream rows;
        if (blocks) {
            for (int j=0; j<4; ++j) block(j % 2 ? "BAAB" : "ABBA");
            for (U32 b=0; b<blocks; ++b) {
                const std::string order = b % 2 ? "BAAB" : "ABBA";
                for (bool compare : {false,true}) {
                    const auto values = block(compare ? order : "AAAA");
                    DXGI_QUERY_VIDEO_MEMORY_INFO memory{};
                    if (FAILED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &memory))) memory = {};
                    if (b || compare) rows << ",\n";
                    rows << "{\"phase\":\"" << (compare ? "ab" : "aa") << "\",\"block\":" << b <<
                        ",\"mhz\":[" << before << "," << after << "],\"local_used\":" << memory.CurrentUsage <<
                        ",\"local_budget\":" << memory.Budget << ",\"labels\":\"" << order << "\",\"ticks\":[" <<
                        values[0] << "," << values[1] << "," <<
                        values[2] << "," << values[3] << "]}";
                }
            }
        }
        std::cout << "{\"format\":\"" << (p.variant ? "FSP1" : "FSR1") << "\",\"variant\":" << p.variant <<
            ",\"inline_cb\":" << p.inlineCb << ",\"synthetic\":true,\"filmic\":" << p.filmic <<
            ",\"width\":" << p.width << ",\"height\":" << p.height << ",\"seed\":" << p.seed <<
            ",\"frequency_hz\":" << hz << ",\"blocks\":" << blocks <<
            ",\"payload_sha256\":\"" << hex(p.hash) << "\",\"output_sha256\":\"" << hex(digest(expected)) <<
            "\",\"replacement_sha256\":\"" << hex(digest(p.shaders[1])) <<
            "\",\"native_sha256\":\"" << hex(digest(p.shaders[2])) <<
            "\",\"negative_control_rejected\":true,\"exact_match\":true,\"samples\":[" << rows.str() << "]}\n";
    }
};

int wmain(int argc, wchar_t** argv) {
    try {
        require(argc == 3 || argc == 4, "expected --check file.fsr or --run file.fsr [blocks]");
        const std::wstring command = argv[1];
        const Pack pack{std::filesystem::path(argv[2])};
        if (command == L"--check" && argc == 3) {
            std::cout << "valid synthetic " << (pack.variant ? "FSP1" : "FSR1") << " payload " << hex(pack.hash) << "\n";
            return 0;
        }
        require(command == L"--run", "pass --run to start D3D12");
        U32 blocks = 0;
        if (argc == 4) {
            std::wstring arg = argv[3];
            require(arg.size() <= 3 && arg.find_first_not_of(L"0123456789") == std::wstring::npos, "bad block count");
            blocks = U32(std::stoul(arg));
            require(blocks >= 8 && blocks <= 128 && blocks % 2 == 0, "expected 8 to 128 even blocks");
        }
        Replay(pack).run(blocks);
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "fullscreen: " << e.what() << "\n";
        return 1;
    }
}
