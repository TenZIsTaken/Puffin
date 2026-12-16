// Fixed-profile guide conversion correctness harness. No game runtime, NGX or window.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <DirectXPackedVector.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <bit>
#include <cmath>
#include <cstdio>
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

struct Program { const char* name; Span dxil; U32 layout; };
#include "programs.hpp"

constexpr U32 width = 1712, height = 960, area = width * height;
constexpr U32 stride[] = {8, 8, 8, 2, 1};
constexpr DXGI_FORMAT outputs[] = {DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R8_UNORM};
using Planes = std::array<Bytes, 5>;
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

struct Sample {
    U32 x, y;
    float value[14];
};
static_assert(sizeof(Sample) == 64 && std::endian::native == std::endian::little);

struct Pack {
    Bytes storage;
    U32 hitW, hitH, hitFormat, hdr, root[16];
    std::array<Span, 5> data;
    std::vector<Sample> samples;

    explicit Pack(const std::filesystem::path& path) {
        const auto bytes = std::filesystem::file_size(path);
        require(bytes >= 160 && bytes <= 42 * 1024 * 1024, "invalid length");
        storage.resize(bytes);
        std::ifstream file(path, std::ios::binary);
        require(bool(file.read(reinterpret_cast<char*>(storage.data()), bytes)), "read fixture");
        require(file.peek() == EOF, "growing fixture");
        const Span raw(storage);
        Reader r{raw.first(bytes - 32)};
        const auto sha = digest(r.data);
        require(!memcmp(sha.data(), raw.last(32).data(), 32), "bad fixture digest");
        require(!memcmp(r.take(8).data(), "PRRGUID1", 8) && r.word() == 1, "unsupported fixture");
        const auto seed = r.word();
        hitW = r.word();
        hitH = r.word();
        hitFormat = r.word();
        hdr = r.word();
        const auto count = r.word();
        require(count >= 1 && count <= 4096 && !r.word(), "count or reserved");
        for (auto& v : root) v = r.word();
        require(root[0] == width && root[1] == height && root[2] == 0x3f000000 &&
            root[3] == profileCamera && root[15] == profileFlags, "wrong profile");
        constexpr float pose[] = {0.8f, 0.f, 0.6f, 1.03125f, -0.36f, 0.8f, 0.48f, 1.78125f,
            -0.48f, -0.6f, 0.64f};
        for (int i = 4; i < 15; ++i)
            require(root[i] == (root[3] ? std::bit_cast<U32>(pose[i - 4]) : 0), "camera");
        require((!hitW && !hitH && !hitFormat) || (hitW && hitW <= width && hitH && hitH <= height &&
            (hitFormat == 41 || hitFormat == 54)), "hit description");
        require(!hdr || hdr == 10, "color description");
        U32 hitFlags = !hitFormat ? 0 : hitW == width && hitH == height ? 5 :
            hitW * 2 == width && hitH * 2 == height ? 13 : 1;
        require(root[15] == (hitFlags | (hdr ? 2 : 0)), "hit flags");
        U32 size[] = {area * 4, area * 4, area * 4, hitW * hitH * (hitFormat == 54 ? 2u : 4u),
            hdr ? area * 8 : 0u};
        for (auto n : size) require(n == r.word(), "input size");
        require(!r.word(), "reserved");
        for (U32 i = 0; i < 5; ++i) data[i] = r.take(size[i]);
        samples.resize(count);
        std::set<U32> seen;
        for (auto& x : samples) {
            memcpy(&x, r.take(sizeof(x)).data(), sizeof(x));
            require(x.x < width && x.y < height && seen.insert(x.y * width + x.x).second, "sample position");
            for (float value : x.value) require(std::isfinite(value), "nonfinite oracle");
            require((hitFormat || !std::bit_cast<U32>(x.value[12])) &&
                (hdr || !std::bit_cast<U32>(x.value[13])), "absent guide");
        }
        require(r.data.empty(), "trailing bytes");
        std::cout << "payload_sha256=" << hex(sha) << " seed=" << seed << " flags=" << root[15]
                  << " camera=" << root[3] << " oracle_samples=" << count << '\n';
    }
};

struct Replay {
    const Pack& p;
    // Diagnostic mode uses a distinct UAV table. It never participates
    // in the five-guide comparison or supplies values to the candidates.
    static constexpr U32 transferStride[] = {16, 8, 16, 1, 1};
    static constexpr DXGI_FORMAT transferFormats[] = { DXGI_FORMAT_R32G32B32A32_UINT,
        DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32A32_UINT, DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_R8_UNORM };
    const U32* sizes;
    const DXGI_FORMAT* formatsOut;
    ComPtr<IDXGIAdapter3> adapter;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12DescriptorHeap> views;
    U32 step = 0;
    U64 serial = 0;
    Resource input[5], target[5], back[5];
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint[5]{};
    std::vector<Resource> uploads;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pipeline;

    explicit Replay(const Pack& pack, bool diagnostic = false) : p(pack),
        sizes(diagnostic ? transferStride : stride), formatsOut(diagnostic ? transferFormats : outputs) {
        ComPtr<IDXGIFactory6> factory;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "DXGI factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 desc{};
        ok(adapter->GetDesc1(&desc), "adapter info");
        require(!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software adapter");
        require(desc.VendorId == 0x10de, "NVIDIA reference adapter required");
        std::cout << "adapter=" << desc.DeviceId << " luid=" << desc.AdapterLuid.HighPart << "."
                  << desc.AdapterLuid.LowPart << '\n';
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)), "shader model");
        require(model.HighestShaderModel >= D3D_SHADER_MODEL_6_6, "shader model 6.6 required");
        D3D12_COMMAND_QUEUE_DESC q{};
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        D3D12_DESCRIPTOR_HEAP_DESC heap{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 11,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        ok(device->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&views)), "views");
        step = device->GetDescriptorHandleIncrementSize(heap.Type);
        initialize();
        submit();
    }

    // Nothing referenced by the list may be destroyed on an unconfirmed wait.
    void submit() {
        ok(list->Close(), "list close");
        ID3D12CommandList* batch[]{list.Get()};
        queue->ExecuteCommandLists(1, batch);
        if (SUCCEEDED(queue->Signal(fence.Get(), ++serial))) {
            const auto begin = GetTickCount64();
            while (fence->GetCompletedValue() < serial && GetTickCount64() - begin < 30000) Sleep(1);
            if (fence->GetCompletedValue() == serial && SUCCEEDED(device->GetDeviceRemovedReason())) {
                uploads.clear();
                ok(allocator->Reset(), "allocator reset");
                ok(list->Reset(allocator.Get(), nullptr), "list reset");
                return;
            }
        }
        std::cerr << "unconfirmed device completion\n";
        std::_Exit(2);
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

    static D3D12_RESOURCE_DESC image(U32 w, U32 h, DXGI_FORMAT format, bool writable) {
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = w;
        d.Height = h;
        d.DepthOrArraySize = d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        d.Format = format;
        if (writable) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        return d;
    }

    D3D12_CPU_DESCRIPTOR_HANDLE handle(U32 index) const {
        return {views->GetCPUDescriptorHandleForHeapStart().ptr + index * step};
    }

    void copyIn(const Resource& to, D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp, Span payload, U32 rowBytes) {
        const auto pitch = fp.Footprint.RowPitch, rows = fp.Footprint.Height;
        require(rowBytes <= pitch && payload.size() == size_t(rows) * rowBytes, "texture pitch");
        Bytes padded(size_t(rows) * pitch);
        for (U32 y = 0; y < rows; ++y)
            memcpy(padded.data() + y * pitch, payload.data() + y * rowBytes, rowBytes);
        auto src = placed(upload(padded), fp);
        auto dst = texture(to);
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        barrier(to, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE);
    }

    void initialize() {
        const DXGI_FORMAT formats[] = {DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM, p.hitFormat ? DXGI_FORMAT(p.hitFormat) : DXGI_FORMAT_R32_FLOAT,
            DXGI_FORMAT_R16G16B16A16_FLOAT};
        for (U32 i = 0; i < 5; ++i) {
            if (!p.data[i].empty()) {
                const auto d = image(i == 3 ? p.hitW : width, i == 3 ? p.hitH : height, formats[i], false);
                input[i] = alloc(d, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST);
                D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp{};
                U64 rowBytes{};
                device->GetCopyableFootprints(&d, 0, 1, 0, &fp, nullptr, &rowBytes, nullptr);
                copyIn(input[i], fp, p.data[i], U32(rowBytes));
                const auto out = image(width, height, formatsOut[i], true);
                target[i] = alloc(out, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE);
                device->GetCopyableFootprints(&out, 0, 1, 0, &footprint[i], nullptr, &rowBytes, nullptr);
                require(rowBytes == width * sizes[i], "unexpected output footprint");
                back[i] = buffer(height * footprint[i].Footprint.RowPitch, D3D12_HEAP_TYPE_READBACK);
            }
            D3D12_UNORDERED_ACCESS_VIEW_DESC u{};
            u.Format = formatsOut[i];
            u.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
            device->CreateUnorderedAccessView(target[i].Get(), nullptr, &u, handle(6 + i));
        }
        constexpr U32 slot[] = {0, 1, 1, 2, 3, 4};
        for (U32 i = 0; i < 6; ++i) {
            D3D12_SHADER_RESOURCE_VIEW_DESC v{};
            v.Format = i ? formats[slot[i]] : DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
            v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            v.Texture2D.MipLevels = 1;
            device->CreateShaderResourceView(input[slot[i]].Get(), &v, handle(i));
        }
    }

    void transition(D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
        for (const auto& t : target) if (t) barrier(t, from, to);
    }

    void dispatch(const Program& program) {
        transition(D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        ID3D12DescriptorHeap* tables[]{views.Get()};
        list->SetDescriptorHeaps(1, tables);
        list->SetPipelineState(pipeline.Get());
        list->SetComputeRootSignature(root.Get());
        list->SetComputeRoot32BitConstants(0, 16, p.root, 0);
        list->SetComputeRootDescriptorTable(1, views->GetGPUDescriptorHandleForHeapStart());
        list->Dispatch(program.layout ? 107 : 214, program.layout == 2 ? 60 : 120, 1);
        transition(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE);
    }

    Planes render(const Program& program, uint8_t poison) {
        root.Reset();
        pipeline.Reset();
        auto code = program.dxil;
        ok(device->CreateRootSignature(0, code.data(), code.size(), IID_PPV_ARGS(&root)), "root signature");
        D3D12_COMPUTE_PIPELINE_STATE_DESC state{};
        state.pRootSignature = root.Get();
        state.CS = {code.data(), code.size()};
        ok(device->CreateComputePipelineState(&state, IID_PPV_ARGS(&pipeline)), "PSO");
        transition(D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        for (U32 i = 0; i < 5; ++i) if (target[i]) {
            // A maintained output from a preceding dispatch must never
            // stand in for a missing write. Use distinct quiet NaNs and
            // masks outside the maximum round(0.85 * 255).
            Bytes bytes(area * sizes[i], poison);
            if (sizes[i] > 1) {
                for (size_t n = 1; n < bytes.size(); n += 2) bytes[n] = 0x7e;
            }
            copyIn(target[i], footprint[i], bytes, width * sizes[i]);
        }
        dispatch(program);
        transition(D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_SOURCE);
        for (U32 i = 0; i < 5; ++i) if (target[i]) {
            auto dst = placed(back[i], footprint[i]);
            auto src = texture(target[i]);
            list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        }
        transition(D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE);
        submit();
        Planes output;
        for (U32 i = 0; i < 5; ++i) if (target[i]) {
            const auto pitch = footprint[i].Footprint.RowPitch;
            const auto row = sizes[i] * width;
            output[i].resize(area * sizes[i]);
            void* data{};
            ok(back[i]->Map(0, nullptr, &data), "readback");
            for (U32 y = 0; y < height; ++y)
                memcpy(output[i].data() + row * y, static_cast<uint8_t*>(data) + pitch * y, row);
            D3D12_RANGE empty{};
            back[i]->Unmap(0, &empty);
        }
        return output;
    }
};

float decode(const Bytes& plane, U32 pixel, U32 slot, U32 component) {
    if (slot == 4) return plane[pixel] / 255.f;
    uint16_t h{};
    memcpy(&h, plane.data() + pixel * stride[slot] + component * 2, 2);
    return DirectX::PackedVector::XMConvertHalfToFloat(h);
}

float tolerance(U32 slot, U32 component, float expected, U32 hitFormat) {
    if (slot < 2 && component == 3) return 0;
    switch (slot) {
    case 0: return 0.002f;
    case 1: return 0.001f * std::max(1.f, std::abs(expected));
    case 2: return 0.00055f;
    case 3: return hitFormat == 54 ? 0.f : std::max(0x1p-25f, std::abs(expected) * 0x1p-11f);
    default: return 0.5f / 255.f + 0x1p-20f;
    }
}

U32 differences(const Bytes& a, const Bytes& b, U32 slot) {
    const auto step = stride[slot];
    require(a.size() == area * step && a.size() == b.size(), "wrong output size");
    if (a == b) return 0;
    U32 count = 0;
    for (U32 i = 0; i < area; ++i)
        if (memcmp(a.data() + i * step, b.data() + i * step, step)) ++count;
    return count;
}

bool inspect(const Pack& p, const Program& program, const Planes& planes, const Planes& reference) {
    bool match = true;
    for (U32 slot = 0; slot < 5; ++slot) {
        const auto& result = planes[slot];
        if (result.empty()) {
            require(p.data[slot].empty() && reference[slot].empty(), "missing output");
            continue;
        }
        auto changed = differences(result, reference[slot], slot);
        if (changed) {
            U32 seen = 0;
            for (U32 pixel = 0; pixel < area && seen < 8; ++pixel) {
                const auto offset = pixel * stride[slot];
                if (!memcmp(result.data() + offset, reference[slot].data() + offset, stride[slot])) continue;
                U64 a{}, b{};
                memcpy(&a, reference[slot].data() + offset, stride[slot]);
                memcpy(&b, result.data() + offset, stride[slot]);
                std::cout << "diff " << program.name << " u" << slot << " x=" << pixel % width
                          << " y=" << pixel / width << " control=0x" << std::hex << a
                          << " candidate=0x" << b << std::dec << '\n';
                ++seen;
            }
        }
        U32 outside = 0, invalid = 0;
        if (slot == 4) {
            for (auto b : result) if (b > 217) ++invalid;
        } else {
            for (size_t n = 1; n < result.size(); n += 2)
                if ((result[n] & 0x7c) == 0x7c) ++invalid;
        }
        float largest = 0;
        for (const Sample& s : p.samples) {
            for (U32 i = 0; i < (slot < 3 ? 4u : 1u); ++i) {
                const float value = decode(result, width * s.y + s.x, slot, i);
                const float expected = s.value[(slot == 4 ? 13 : 4 * slot) + i];
                const float error = std::abs(value - expected);
                if (!std::isfinite(error) || error > tolerance(slot, i, expected, p.hitFormat)) ++outside;
                largest = std::max(largest, error);
            }
        }
        std::cout << program.name << " u" << slot << " sha256=" << hex(digest(result))
                  << " different_pixels=" << changed << " invalid_channels=" << invalid << " oracle_max=" << largest
                  << " oracle_outside=" << outside << '\n';
        match &= !changed && !invalid && !outside;
    }
    return match;
}

int wmain(int argc, wchar_t** argv) try {
    require(argc == 3, "usage: guide.exe --cpu|--gpu|--transfer pack.bin");
    const Pack p(argv[2]);
    if (!wcscmp(argv[1], L"--transfer")) {
        require(p.root[15] == 15 && p.root[3] == 1 && p.hitFormat == 54, "wrong transfer profile");
        Replay replay(p, true);
        const auto planes = replay.render({"transfer", transferCode, 0}, 0xee);
        FILE* data = nullptr;
        require(!fopen_s(&data, "transfer.bin", "wbx") && data, "require a new transfer.bin");
        bool good = true;
        for (const auto& plane : planes) {
            std::cout << "transfer bytes=" << plane.size() << " sha256=" << hex(digest(plane)) << '\n';
            good &= fwrite(plane.data(), 1, plane.size(), data) == plane.size();
        }
        require(fclose(data) == 0 && good, "transfer write failed");
        return 0;
    }
    ComPtr<ID3DBlob> compiled, errors;
    HRESULT result = D3DCompile(control, sizeof(control) - 1, "larp", nullptr, nullptr, "main",
        "cs_5_1", 0, 0, &compiled, &errors);
    if (errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
    ok(result, "FXC");
    Program base{"control", Span(static_cast<uint8_t*>(compiled->GetBufferPointer()), compiled->GetBufferSize()), 0};
    std::cout << "fxc_sha256=" << hex(digest(base.dxil)) << '\n';
    if (!wcscmp(argv[1], L"--cpu")) {
        // Change one component in the last pixel of each footprint.
        for (U32 i = 0; i < 5; ++i) {
            Bytes a(area * stride[i], 0), b = a;
            b.back() = 1;
            require(!differences(a, a, i) && differences(a, b, i) == 1, "comparator");
        }
        return 0;
    }
    require(!wcscmp(argv[1], L"--gpu"), "invalid mode");
    Replay replay(p);
    auto reference = replay.render(base, 0xe0);
    const bool baseline = inspect(p, base, reference, reference);
    U32 accepted = 0;
    uint8_t marker = 0xe0;
    for (auto& program : candidates) {
        auto output = replay.render(program, ++marker);
        const bool clean = inspect(p, program, output, reference);
        std::cout << program.name << " pass=" << (baseline && clean) << '\n';
        if (baseline && clean) ++accepted;
    }
    std::cout << "control_oracle=" << baseline << " accepted=" << accepted
              << " attempted=" << std::size(candidates) << '\n';
    return accepted == std::size(candidates) ? 0 : 3;
} catch (const std::exception& error) {
    std::cerr << "error: " << error.what() << '\n';
    return 1;
}
