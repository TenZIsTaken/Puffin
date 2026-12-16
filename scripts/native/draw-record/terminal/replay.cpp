// Independent headless command-signature trial. No title resources or state.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <realtimeapiset.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <climits>
#include <cstdlib>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include <string_view>
#include <type_traits>
#include "../oracle.hpp"
#include "../pipelines.hpp"

namespace terminal {
using namespace tiles;
using Resource = ComPtr<ID3D12Resource>;
using Statistics = D3D12_QUERY_DATA_PIPELINE_STATISTICS;

// All seven terminal arms use the Combined control's actual root and PSO.
// One precompiled root argument layout. No heap, no shader changes.
struct Packet {
    U constants[20];
    U64 addresses[4];
    D3D12_DRAW_ARGUMENTS command;
};
static_assert(std::is_trivially_copyable_v<Packet> && sizeof(Packet) == 128);
static_assert(offsetof(Packet, constants) == 0 && offsetof(Packet, addresses) == 80 &&
              offsetof(Packet, command) == 112 && sources == 4 && draws == 4096);
constexpr U packetBytes = sizeof(Packet) * draws;
constexpr U length[] = {0, 0, 0, 1, 2, 4, 8, 16, 32, 64};
constexpr U arms = 10, scenes = 10;
constexpr const char* label[] = {
    "split", "combined", "native", "run1", "run2", "run4", "run8", "run16", "run32", "run64"
};
constexpr Arm layout(U arm) { return arm == 0 ? Split : arm == 2 ? Native : Combined; }
constexpr U capacity(U arm) { return length[arm] ? packetBytes : arm == 2 ? instanceBytes : 0u; }

static U at(U pass, U position) {
    // Even Williams design. Each ordered pair occurs exactly once per block.
    constexpr U first[] = {0, 1, 9, 2, 8, 3, 7, 4, 6, 5};
    return pass ? (first[position] + pass - 1) % arms : position;
}

static void schedule() {
    U positions[arms][arms]{}, before[arms][arms]{};
    for (U pass = 1; pass <= scenes; ++pass) {
        U mask = 0;
        for (U p = 0; p < arms; ++p) {
            const U a = at(pass, p);
            mask |= 1u << a;
            ++positions[a][p];
            if (p) ++before[at(pass, p - 1)][a];
        }
        check(mask == (1u << arms) - 1, "missing arm");
    }
    for (U i = 0; i < arms; ++i) {
        if (length[i]) check(draws % length[i] == 0, "partial indirect run");
        for (U j = 0; j < arms; ++j)
            check(positions[i][j] == 1 && before[i][j] == U(i != j), "order balance");
    }
}

static std::string sha(const void* data, U bytes) {
    Byte hash[32]{};
    check(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0,
        const_cast<PUCHAR>(static_cast<const Byte*>(data)), bytes, hash, sizeof(hash)) == 0, "SHA-256");
    std::string text;
    constexpr char hex[] = "0123456789abcdef";
    for (Byte b : hash) {
        text.push_back(hex[b >> 4]);
        text.push_back(hex[b & 15]);
    }
    return text;
}

// The same logical rows enter all arms. Build a local complete record and
// write WC memory once, with no reads of any previously uploaded data.
static U pack(Byte* out, const Rows& rows, U64 base) {
    U bytes = 0;
    for (const auto& row : rows) {
        Packet packet;
        std::memcpy(packet.constants, row.data(), sizeof(packet.constants));
        for (U j = 0; j < sources; ++j) packet.addresses[j] = base + row[20 + j];
        packet.command = {4, 1, 0, 0};
        std::memcpy(out + bytes, &packet, sizeof(packet));
        bytes += U(sizeof(packet));
    }
    return bytes;
}

static void verify_rows(const Rows& rows) {
    // Decode as DWORDs from a CPU allocation, including carries into the
    // upper GPUVA word and both guards. No synthetic GPUVA is ever submitted.
    constexpr U64 base = 0x1234ffff0000ull;
    std::vector<Byte> blob(packetBytes + 32, 0xa7);
    check(rows.size() == draws && pack(blob.data() + 16, rows, base) == packetBytes, "row count");
    for (U i = 0; i < draws; ++i) {
        std::array<U, 32> words{};
        std::memcpy(words.data(), blob.data() + 16 + 128 * i, 128);
        check(std::equal(words.begin(), words.begin() + 20, rows[i].begin()), "constant loss");
        for (U j = 0; j < 4; ++j) {
            const U64 value = words[20 + j * 2] | (U64(words[21 + j * 2]) << 32);
            check(value >= base && value - base == rows[i][20 + j] && value % 16 == 0 &&
                  value <= base + rawBytes - 16, "wrong root view");
        }
        check(words[28] == 4 && words[29] == 1 && !words[30] && !words[31], "draw fields");
    }
    for (U i = 0; i < 16; ++i)
        check(blob[i] == 0xa7 && blob[16 + packetBytes + i] == 0xa7, "publication overrun");
}

static Image tails(const Rows& rows, const Image& image, U n) {
    // Untimed ordinary draws on a second RTV inherit the restored roots.
    // Only the final tile of each run, with the original guards, may appear.
    Image wanted(side * side);
    for (U i = n - 1; i < draws; i += n) {
        const U tile = rows[i][0] & 4095u;
        const U origin = (tile / 64) * side * 8 + (tile % 64) * 8;
        for (U y = 0; y < 8; ++y)
            std::copy_n(image.begin() + origin + y * side, 8, wanted.begin() + origin + y * side);
    }
    return wanted;
}

struct Sample {
    U constants = 0, srvs = 0, direct = 0, indirect = 0, bytes = 0, inherited = 0;
    U64 fence = 0, begin = 0, published = 0, submitted = 0, finished = 0, cycles = 0;
    std::array<U64, 2> ticks{};
    Statistics stats{};
    std::string actual, witness;

    void validate(U a, bool proof) const {
        const U calls = length[a] ? draws / length[a] : 0u;
        const U binds = calls ? calls : a == 2 ? 0u : draws;
        check(bytes == capacity(a) && indirect == calls && direct == (a == 2 ? 1u : draws - calls * length[a])
              && constants == binds * (a == 0 ? 2u : 1u) && srvs == (a == 2 ? 2u : 4 * binds)
              && inherited == (proof ? calls : 0u), "command accounting");
    }
};

struct Upload {
    Resource resource;
    Byte* mapped = nullptr;
    U64 gpu = 0;
    ~Upload() { if (mapped) resource->Unmap(0, nullptr); }
};

static U64 qpc() noexcept {
    LARGE_INTEGER value{};
    return QueryPerformanceCounter(&value) && value.QuadPart > 0 ? U64(value.QuadPart) : 0;
}

static U64 cycles() noexcept {
    ULONG64 value = 0;
    return QueryThreadCycleTime(GetCurrentThread(), &value) ? value : 0;
}

class Device {
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    U64 serial = 0, hz = 0, lastTick = 0;
    Pipeline pipelines[Count];
    ComPtr<ID3D12CommandSignature> signature;
    ComPtr<ID3D12DescriptorHeap> rtvs;
    ComPtr<ID3D12QueryHeap> timestamps, counters;
    Resource answers, targets[2], readback, raw;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    D3D12_CPU_DESCRIPTOR_HANDLE handles[2]{};
    Upload uploads[arms];
    U64 rawBase = 0;

    template<typename T> void feature(D3D12_FEATURE type, T& value) {
        ok(device->CheckFeatureSupport(type, &value, UINT(sizeof(T))), "device feature");
    }

    void initialize() {
        check(!GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version"), "native Windows required");
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> gpu;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&gpu)), "preferred adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(gpu->GetDesc1(&info), "adapter identity");
        check(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) && info.VendorId == 0x10de, "hardware NVIDIA required");
        ok(D3D12CreateDevice(gpu.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        D3D12_FEATURE_DATA_ROOT_SIGNATURE version{D3D_ROOT_SIGNATURE_VERSION_1_1};
        D3D12_FEATURE_DATA_FORMAT_SUPPORT format{DXGI_FORMAT_R32G32B32A32_UINT};
        feature(D3D12_FEATURE_D3D12_OPTIONS, opts);
        feature(D3D12_FEATURE_SHADER_MODEL, model);
        feature(D3D12_FEATURE_ROOT_SIGNATURE, version);
        feature(D3D12_FEATURE_FORMAT_SUPPORT, format);
        check(opts.ResourceBindingTier >= D3D12_RESOURCE_BINDING_TIER_3 &&
              model.HighestShaderModel >= D3D_SHADER_MODEL_6_6 &&
              version.HighestVersion >= D3D_ROOT_SIGNATURE_VERSION_1_1 &&
              (format.Support1 & D3D12_FORMAT_SUPPORT1_RENDER_TARGET), "binding or output support");
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(list->Close(), "initial close");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        check(event != nullptr, "event");
        ok(queue->GetTimestampFrequency(&hz), "clock");
        check(hz && hz <= UINT64_MAX / 30, "invalid direct queue clock");
        LARGE_INTEGER frequency{};
        check(QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "QPC frequency");
        std::cout << "device vendor=" << info.VendorId << " device=" << info.DeviceId
                  << " luid_high=" << info.AdapterLuid.HighPart << " luid_low=" << info.AdapterLuid.LowPart
                  << " queue=direct timestamp_hz=" << hz << " qpc_hz=" << frequency.QuadPart << '\n';
    }

    Resource make(D3D12_HEAP_TYPE heapType, D3D12_RESOURCE_STATES state, U bytes, bool texture = false) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = heapType;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension = texture ? D3D12_RESOURCE_DIMENSION_TEXTURE2D : D3D12_RESOURCE_DIMENSION_BUFFER;
        desc.Width = texture ? side : bytes;
        desc.Height = texture ? side : 1;
        desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.SampleDesc.Count = 1;
        desc.Layout = texture ? D3D12_TEXTURE_LAYOUT_UNKNOWN : D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (texture) {
            desc.Format = DXGI_FORMAT_R32G32B32A32_UINT;
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        }
        Resource result;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state,
            nullptr, IID_PPV_ARGS(&result)), "committed resource");
        return result;
    }

    U64 allocation(const Resource& r) const {
        if (!r) return 0;
        const auto desc = r->GetDesc();
        const auto bytes = device->GetResourceAllocationInfo(0, 1, &desc).SizeInBytes;
        check(bytes && bytes != UINT64_MAX, "allocation info");
        return bytes;
    }

    void upload(Upload& u, U bytes) {
        u.resource = make(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, bytes);
        const D3D12_RANGE empty{};
        void* data = nullptr;
        ok(u.resource->Map(0, &empty, &data), "map upload");
        u.gpu = u.resource->GetGPUVirtualAddress();
        check(data && u.gpu && u.gpu % 256 == 0, "invalid mapping or GPU address");
        u.mapped = static_cast<Byte*>(data);
        std::memset(u.mapped, 0, bytes);
    }

    void begin() {
        ok(allocator->Reset(), "reset allocator");
        ok(list->Reset(allocator.Get(), nullptr), "reset list");
    }

    // No throwing/unwinding and no telemetry IO while execution might
    // still reference the command allocator, argument buffer or targets.
    void execute(Sample* timing) noexcept {
        ID3D12CommandList* lists[] = {list.Get()};
        queue->ExecuteCommandLists(1, lists);
        if (queue->Signal(fence.Get(), serial) != S_OK) std::_Exit(51);
        if (timing) {
            timing->submitted = qpc();
            timing->cycles = cycles();
        }
        if (WaitForSingleObject(event.get(), 30000) != WAIT_OBJECT_0) std::_Exit(52);
        if (fence->GetCompletedValue() != serial || device->GetDeviceRemovedReason() != S_OK)
            std::_Exit(53);
        if (timing) timing->finished = qpc();
    }

    void submit(Sample* timing = nullptr) {
        ok(list->Close(), "close");
        ok(fence->SetEventOnCompletion(++serial, event.get()), "arm fence");
        execute(timing);
    }

    void transition(ID3D12Resource* resource, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
        list->ResourceBarrier(1, &barrier);
    }

    void banks(const Image& data) {
        Upload staging;
        upload(staging, rawBytes);
        std::memcpy(staging.mapped, data.data(), rawBytes);
        raw = make(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST, rawBytes);
        rawBase = raw->GetGPUVirtualAddress();
        check(rawBase && rawBase % 16 == 0 && rawBase <= UINT64_MAX - rawBytes, "bank alignment");
        begin();
        list->CopyBufferRegion(raw.Get(), 0, staging.resource.Get(), 0, rawBytes);
        transition(raw.Get(), D3D12_RESOURCE_STATE_COPY_DEST,
                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        submit();
        std::cout << "banks allocation=" << allocation(raw)
                  << " staging=" << allocation(staging.resource) << '\n';
    }

    void compile() {
        for (const Arm a : {Split, Combined, Native})
            pipelines[a].build(device.Get(), a);
        D3D12_INDIRECT_ARGUMENT_DESC args[6]{};
        args[0].Type = D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT;
        args[0].Constant = {0, 0, 20};
        for (U i = 1; i <= 4; ++i) {
            args[i].Type = D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW;
            args[i].ShaderResourceView.RootParameterIndex = i;
        }
        args[5].Type = D3D12_INDIRECT_ARGUMENT_TYPE_DRAW;
        const D3D12_COMMAND_SIGNATURE_DESC cmd{sizeof(Packet), 6, args, 0};
        ok(device->CreateCommandSignature(&cmd, pipelines[Combined].root.Get(),
            IID_PPV_ARGS(&signature)), "indirect root signature");
        for (U i = 0; i < arms; ++i) {
            if (capacity(i)) upload(uploads[i], capacity(i));
            std::cout << "arm name=" << label[i] << " root_dwords=" << pipelines[layout(i)].dwords
                      << " capacity=" << capacity(i) << " allocation=" << allocation(uploads[i].resource) << '\n';
        }
    }

    void output() {
        const D3D12_DESCRIPTOR_HEAP_DESC desc{D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 2,
                                             D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
        ok(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&rtvs)), "RTV heap");
        for (U i = 0; i < 2; ++i) {
            targets[i] = make(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_RENDER_TARGET, imageBytes, true);
            handles[i] = rtvs->GetCPUDescriptorHandleForHeapStart();
            handles[i].ptr += i * device->GetDescriptorHandleIncrementSize(desc.Type);
            device->CreateRenderTargetView(targets[i].Get(), nullptr, handles[i]);
        }
        const auto tex = targets[0]->GetDesc();
        U height = 0;
        U64 pitch = 0, total = 0;
        device->GetCopyableFootprints(&tex, 0, 1, 0, &footprint, &height, &pitch, &total);
        check(height == side && footprint.Offset == 0 && pitch == side * sizeof(Pixel)
              && footprint.Footprint.RowPitch == pitch && total == imageBytes, "unexpected target footprint");
        readback = make(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, imageBytes);
        const D3D12_QUERY_HEAP_DESC time{D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2, 0};
        const D3D12_QUERY_HEAP_DESC count{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, 1, 0};
        ok(device->CreateQueryHeap(&time, IID_PPV_ARGS(&timestamps)), "timestamps");
        ok(device->CreateQueryHeap(&count, IID_PPV_ARGS(&counters)), "pipeline counters");
        answers = make(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, sizeof(Statistics));
        std::cout << "output target=" << allocation(targets[0]) << " witness=" << allocation(targets[1])
                  << " readback=" << allocation(readback) << " query=" << allocation(answers) << '\n';
    }

    // Full clear and readback are checked outside the measured intervals.
    std::string compare(U index, const Image* expected) {
        begin();
        if (!expected) {
            constexpr float clear[4]{};
            list->ClearRenderTargetView(handles[index], clear, 0, nullptr);
        }
        auto* target = targets[index].Get();
        transition(target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_TEXTURE_COPY_LOCATION src{}, dst{};
        src.pResource = target;
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.pResource = readback.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = footprint;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        transition(target, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
        submit();
        Image actual(side * side);
        void* ptr = nullptr;
        const D3D12_RANGE read{0, imageBytes}, empty{};
        ok(readback->Map(0, &read, &ptr), "map target");
        check(ptr != nullptr, "missing readback");
        std::memcpy(actual.data(), ptr, imageBytes);
        readback->Unmap(0, &empty);
        for (U i = 0; i < side * side; ++i) {
            const Pixel wanted = expected ? (*expected)[i] : Pixel{};
            if (actual[i] != wanted) {
                const auto lane = std::mismatch(actual[i].begin(), actual[i].end(), wanted.begin()).first
                                  - actual[i].begin();
                std::cerr << "target=" << index << " clear=" << !expected << " x=" << i % side
                          << " y=" << i / side << " channel=" << lane << " expected=" << wanted[lane]
                          << " actual=" << actual[i][lane] << '\n';
                throw std::runtime_error("output mismatch");
            }
        }
        return expected ? sha(actual.data(), imageBytes) : std::string{};
    }

    template<typename T> T query() const {
        void* ptr = nullptr;
        const D3D12_RANGE read{0, sizeof(T)}, empty{};
        ok(answers->Map(0, &read, &ptr), "map results");
        check(ptr != nullptr, "missing query answers");
        T result{};
        std::memcpy(&result, ptr, sizeof(T));
        answers->Unmap(0, &empty);
        return result;
    }

    template<Arm A> void bind(const Row& row, Sample& s) {
        if constexpr (A == Split) {
            list->SetGraphicsRoot32BitConstants(0, 8, row.data(), 0);
            list->SetGraphicsRoot32BitConstants(1, 12, row.data() + 8, 0);
            s.constants += 2;
        } else {
            list->SetGraphicsRoot32BitConstants(0, 20, row.data(), 0);
            ++s.constants;
        }
        for (U slot = 0; slot < sources; ++slot)
            list->SetGraphicsRootShaderResourceView((A == Split ? 2u : 1u) + slot, rawBase + row[20 + slot]);
        s.srvs += sources;
    }

    template<Arm A> void commands(U arm, [[maybe_unused]] const Rows& rows, Sample& s, [[maybe_unused]] bool proof) {
        list->SetGraphicsRootSignature(pipelines[A].root.Get());
        list->SetPipelineState(pipelines[A].state.Get());
        const D3D12_VIEWPORT viewport{0, 0, float(side), float(side), 0, 1};
        const D3D12_RECT scissor{0, 0, LONG(side), LONG(side)};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &scissor);
        list->OMSetRenderTargets(1, handles, FALSE, nullptr);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        if constexpr (A == Native) {
            list->SetGraphicsRootShaderResourceView(0, uploads[arm].gpu);
            list->SetGraphicsRootShaderResourceView(1, rawBase);
            s.srvs += 2;
            list->DrawInstanced(4, draws, 0, 0);
            ++s.direct;
        } else if (const U n = length[arm]) {
            for (U first = 0; first < draws; first += n) {
                list->ExecuteIndirect(signature.Get(), n, uploads[arm].resource.Get(),
                                      U64(first) * sizeof(Packet), nullptr, 0);
                ++s.indirect;
                // ExecuteIndirect resets the arguments it sets. Restore the
                // exact terminal image even on the final run, from CPU data.
                bind<Combined>(rows[first + n - 1], s);
                if (proof) {
                    list->OMSetRenderTargets(1, handles + 1, FALSE, nullptr);
                    list->DrawInstanced(4, 1, 0, 0);
                    ++s.inherited;
                    list->OMSetRenderTargets(1, handles, FALSE, nullptr);
                }
            }
        } else {
            for (const auto& row : rows) {
                bind<A>(row, s);
                list->DrawInstanced(4, 1, 0, 0);
                ++s.direct;
            }
        }
    }

public:
    explicit Device(const Image& data) {
        initialize();
        banks(data);
        output();
        compile();
    }

    Sample run(U a, const Rows& rows, const Image& expected, bool proof) {
        Sample s;
        compare(0, nullptr);
        if (proof && length[a]) compare(1, nullptr);
        const U64 first = cycles();
        s.begin = qpc();
        if (length[a]) s.bytes = pack(uploads[a].mapped, rows, rawBase);
        else if (layout(a) == Native) s.bytes = publish(Native, rows, uploads[a].mapped);
        s.published = s.bytes ? qpc() : s.begin;
        begin();
        if (proof) list->BeginQuery(counters.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0);
        else list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
        switch (layout(a)) {
            case Split: commands<Split>(a, rows, s, proof); break;
            case Combined: commands<Combined>(a, rows, s, proof); break;
            case Native: commands<Native>(a, rows, s, proof); break;
            default: throw std::runtime_error("unknown arm");
        }
        if (proof) {
            list->EndQuery(counters.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0);
            list->ResolveQueryData(counters.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0, 1, answers.Get(), 0);
        } else {
            list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list->ResolveQueryData(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, answers.Get(), 0);
        }
        submit(&s);
        s.fence = serial;
        s.validate(a, proof);
        check(first && s.cycles > first && s.begin && (s.bytes ? s.published > s.begin : s.published == s.begin)
              && s.submitted > s.published && s.finished >= s.submitted, "invalid CPU clocks");
        s.cycles -= first;
        if (proof) {
            s.stats = query<Statistics>();
            const U strips = draws + s.inherited;
            check(s.stats.IAVertices == strips * 4 && s.stats.IAPrimitives == strips * 2 &&
                  s.stats.VSInvocations && s.stats.PSInvocations >= strips * 36, "missing raster work");
        } else {
            s.ticks = query<std::array<U64, 2>>();
            check(s.ticks[0] >= lastTick && s.ticks[1] > s.ticks[0] &&
                  s.ticks[1] - s.ticks[0] <= 30 * hz, "invalid graphics clock");
            lastTick = s.ticks[1];
        }
        s.actual = compare(0, &expected);
        if (proof && length[a]) {
            auto wanted = tails(rows, expected, length[a]);
            s.witness = compare(1, &wanted);
        }
        return s;
    }
};

static U decimal(std::wstring_view text) {
    check(!text.empty() && text.size() <= 10 && text.find_first_not_of(L"0123456789") == text.npos,
          "expected decimal integer");
    const auto number = std::stoull(std::wstring(text));
    check(number <= UINT32_MAX, "integer overflow");
    return U(number);
}

static void emit(const Sample& s, U pass, U position, U a, bool proof) {
    std::cout << (proof ? "verified" : pass ? "sample" : "warm")
              << " pass=" << pass << " position=" << position << " arm=" << label[a]
              << " length=" << length[a] << " direct=" << s.direct << " indirect=" << s.indirect
              << " constants=" << s.constants << " srvs=" << s.srvs << " upload=" << s.bytes
              << " fence=" << s.fence << " image_sha256=" << s.actual;
    if (proof) {
        std::cout << " inherited=" << s.inherited << " vertices=" << s.stats.IAVertices
                  << " primitives=" << s.stats.IAPrimitives << " vs=" << s.stats.VSInvocations
                  << " ps=" << s.stats.PSInvocations;
        if (length[a]) std::cout << " witness_sha256=" << s.witness;
    } else {
        std::cout << " begin=" << s.begin << " published=" << s.published << " submitted=" << s.submitted
                  << " finished=" << s.finished << " cycles=" << s.cycles << " start=" << s.ticks[0]
                  << " end=" << s.ticks[1] << " coarse=" << (s.ticks[1] - s.ticks[0] < 32);
    }
    std::cout << '\n' << std::flush;
}

static int run(int argc, wchar_t** argv) {
    const bool cpu = argc == 3 && std::wstring_view(argv[1]) == L"--cpu";
    const bool gpu = argc == 3 && std::wstring_view(argv[1]) == L"--gpu";
    const bool measure = argc == 4 && std::wstring_view(argv[1]) == L"--measure";
    check(cpu || gpu || measure, "usage: terminal --cpu seed | --gpu seed | --measure seed blocks");
    const U seed = decimal(argv[2]);
    const U blocks = measure ? decimal(argv[3]) : 0;
    check(!measure || (blocks >= 1 && blocks <= 3), "expected 1..3 blocks");
    schedule();
    const auto data = materials(seed);
    std::cout << "terminal mode=" << (cpu ? "cpu" : gpu ? "gpu" : "measure")
              << " seed=" << seed << " blocks=" << blocks << " tiles=" << draws << " covered=" << covered
              << " bank_sha256=" << sha(data.data(), rawBytes) << '\n';
    std::unique_ptr<Device> device;
    U checked = 0, warm = 0, samples = 0, coarse = 0;
    for (U pass = 0; pass <= blocks * scenes; ++pass) {
        const auto rows = inputs(seed, pass);
        const auto expected = reference(rows, data);
        verify_rows(rows);
        std::cout << "scene pass=" << pass << " rows_sha256=" << sha(rows.data(), instanceBytes)
                  << " expected_sha256=" << sha(expected.data(), imageBytes) << '\n';
        if (cpu) break;
        if (!device) device = std::make_unique<Device>(data);
        // Identical full preflight in both GPU modes. Timed arms have no
        // tail witness draws. Warm all ten with the timestamp path first.
        for (U phase = pass ? 1u : 0u; phase <= U(measure); ++phase) {
            for (U pos = 0; pos < arms; ++pos) {
                const U a = at(pass, pos);
                try {
                    auto s = device->run(a, rows, expected, phase == 0);
                    emit(s, pass, pos, a, phase == 0);
                    if (!phase) ++checked;
                    else if (!pass) ++warm;
                    else {
                        ++samples;
                        coarse += s.ticks[1] - s.ticks[0] < 32;
                    }
                } catch (...) {
                    std::cerr << "failure phase=" << phase << " pass=" << pass
                              << " position=" << pos << " arm=" << label[a] << '\n';
                    throw;
                }
            }
        }
    }
    check(checked == (cpu ? 0u : arms) && warm == (measure ? arms : 0u) &&
          samples == blocks * scenes * arms, "incomplete comparison");
    std::cout << "complete verified=" << checked << " warm=" << warm << " samples=" << samples
              << " coarse=" << coarse << '\n';
    return 0;
}
} // namespace terminal

int wmain(int argc, wchar_t** argv) try {
    return terminal::run(argc, argv);
} catch (const std::exception& error) {
    std::cerr << "terminal replay failed: " << error.what() << '\n';
    return 1;
}
