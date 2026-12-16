// Standalone native buffer transfer experiment. Synthetic inputs only.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <realtimeapiset.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <chrono>
#include <climits>
#include <iomanip>
#include <iostream>
#include <memory>
#include <sstream>
#include <string_view>
#include "plan.hpp"

using namespace objects;
using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;
using List = ID3D12GraphicsCommandList7;

static void ok(HRESULT hr, const char* what) {
    if (FAILED(hr)) {
        std::ostringstream error;
        error << what << " (0x" << std::hex << U(hr) << ")";
        throw std::runtime_error(error.str());
    }
}

// Hash the exact source stream, including its cuts, order and fault status.
static std::string identity(const Stream& stream) {
    struct Sha {
        BCRYPT_ALG_HANDLE algorithm{};
        BCRYPT_HASH_HANDLE hash{};
        ~Sha() {
            if (hash) BCryptDestroyHash(hash);
            if (algorithm) BCryptCloseAlgorithmProvider(algorithm, 0);
        }
        void add(const void* data, N size) const {
            check(size <= ULONG_MAX, "hash input length");
            auto p = const_cast<PUCHAR>(static_cast<const UCHAR*>(data));
            check(BCryptHashData(hash, p, ULONG(size), 0) == 0, "hash input");
        }
    } sha;
    check(BCryptOpenAlgorithmProvider(&sha.algorithm, BCRYPT_SHA256_ALGORITHM, nullptr, 0) == 0, "SHA256");
    check(BCryptCreateHash(sha.algorithm, &sha.hash, nullptr, 0, nullptr, 0, 0) == 0, "create hash");
    for (const auto& drain : stream) {
        const U n = U(drain.size());
        sha.add(&n, sizeof(n));
        for (const auto& event : drain) {
            const U header[] = {U(event.id), U(event.data.size()), U(event.fault)};
            sha.add(header, sizeof(header));
            sha.add(event.data.data(), event.data.size());
        }
    }
    Byte digest[32]{};
    check(BCryptFinishHash(sha.hash, digest, sizeof(digest), 0) == 0, "finish hash");
    std::ostringstream out;
    for (Byte b : digest) out << std::hex << std::setfill('0') << std::setw(2) << U(b);
    return out.str();
}

struct Sample {
    U64 ns = 0, cycles = 0, ticks = 0;
    Cost cost;
};

class Fixture {
    struct Slot {
        ComPtr<ID3D12CommandAllocator> allocator;
        ComPtr<List> list;
    };
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12Fence> fence;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    U64 signal = 0, hz = 0;
    std::array<Slot, 2> slots;
    ComPtr<ID3D12QueryHeap> queries;
    Resource times, staging, arena, readback;
    std::array<Resource, count> destinations;
    Byte* mapped = nullptr;
    static constexpr auto type = D3D12_COMMAND_LIST_TYPE_COPY;

    Resource make(D3D12_HEAP_TYPE heap, N bytes, bool publicObject = false) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = heap;
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = bytes;
        d.Height = d.DepthOrArraySize = d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (publicObject) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        const auto state = heap == D3D12_HEAP_TYPE_UPLOAD ? D3D12_RESOURCE_STATE_GENERIC_READ :
            heap == D3D12_HEAP_TYPE_READBACK ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COMMON;
        Resource r;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &d, state,
            nullptr, IID_PPV_ARGS(&r)), "buffer");
        return r;
    }

    List* begin(N index = 0) {
        auto& s = slots[index];
        ok(s.allocator->Reset(), "reset allocator");
        ok(s.list->Reset(s.allocator.Get(), nullptr), "reset list");
        return s.list.Get();
    }

    void execute(N index) {
        ID3D12CommandList* lists[] = {slots[index].list.Get()};
        queue->ExecuteCommandLists(1, lists);
    }

    void wait() {
        ok(fence->SetEventOnCompletion(signal, event.get()), "arm fence");
        check(WaitForSingleObject(event.get(), 30000) == WAIT_OBJECT_0, "copy queue timeout");
        ok(device->GetDeviceRemovedReason(), "removed device");
        check(fence->GetCompletedValue() == signal, "unexpected fence value");
    }

    void finishAuxiliary(List* list) {
        ok(list->Close(), "close auxiliary");
        execute(0);
        ok(queue->Signal(fence.Get(), ++signal), "auxiliary fence");
        wait();
    }

    void verify(const Bytes& expected, N epoch, const char* phase) {
        auto* list = begin();
        for (N id = 0; id < count; ++id) {
            list->CopyBufferRegion(readback.Get(), offset[id], destinations[id].Get(), 0, width(id));
        }
        finishAuxiliary(list);
        void* data = nullptr;
        const D3D12_RANGE read{0, extent}, empty{};
        ok(readback->Map(0, &read, &data), "map readback");
        check(data != nullptr && expected.size() == extent, "bad readback");
        const auto bytes = static_cast<const Byte*>(data);
        const auto mismatch = std::mismatch(expected.begin(), expected.end(), bytes);
        const auto index = N(mismatch.first - expected.begin());
        const U value = index < extent ? bytes[index] : 0;
        readback->Unmap(0, &empty);
        if (index != extent) {
            const N id = N(std::upper_bound(offset.begin(), offset.end(), index) - offset.begin()) - 1;
            std::cerr << "phase=" << phase << " epoch=" << epoch << " object=" << id
                      << " byte=" << index - offset[id] << " expected=" << U(expected[index])
                      << " got=" << value << '\n';
            throw std::runtime_error("GPU readback mismatch");
        }
    }

    void poison(const Expected& expected, N epoch) {
        std::memcpy(mapped, expected.poison.data(), extent);
        auto* list = begin();
        for (N id = 0; id < count; ++id) {
            list->CopyBufferRegion(destinations[id].Get(), 0, staging.Get(), offset[id], width(id));
        }
        finishAuxiliary(list);
        verify(expected.poison, epoch, "poison");
    }

    void makeReadable(List* list) {
        D3D12_BUFFER_BARRIER b{};
        b.SyncBefore = b.SyncAfter = D3D12_BARRIER_SYNC_COPY;
        b.AccessBefore = D3D12_BARRIER_ACCESS_COPY_DEST;
        b.AccessAfter = D3D12_BARRIER_ACCESS_COPY_SOURCE;
        b.pResource = arena.Get();
        b.Offset = 0;
        b.Size = UINT64_MAX;
        D3D12_BARRIER_GROUP g{};
        g.Type = D3D12_BARRIER_TYPE_BUFFER;
        g.NumBarriers = 1;
        g.pBufferBarriers = &b;
        list->Barrier(1, &g);
    }

    U64 elapsed() {
        U64 stamps[2]{};
        void* data = nullptr;
        const D3D12_RANGE read{0, sizeof(stamps)}, empty{};
        ok(times->Map(0, &read, &data), "map timestamps");
        check(data != nullptr, "missing timestamps");
        std::memcpy(stamps, data, sizeof(stamps));
        times->Unmap(0, &empty);
        check(stamps[1] > stamps[0] && stamps[1] - stamps[0] <= 30 * hz, "invalid copy timestamps");
        return stamps[1] - stamps[0];
    }

    static U64 threadCycles() {
        ULONG64 cycles = 0;
        check(QueryThreadCycleTime(GetCurrentThread(), &cycles) != 0, "thread cycles");
        return cycles;
    }

public:
    explicit Fixture(bool measure) {
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> adapter;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(adapter->GetDesc1(&info), "adapter description");
        check(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software device refused");
        std::wcerr << L"adapter=" << info.Description << L"\n";
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_D3D12_OPTIONS12 options{};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, &options, sizeof(options)), "options12");
        check(options.EnhancedBarriersSupported != FALSE, "enhanced barriers required");
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = type;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "copy queue");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        check(event != nullptr, "fence event");
        for (auto& slot : slots) {
            ok(device->CreateCommandAllocator(type, IID_PPV_ARGS(&slot.allocator)), "allocator");
            ComPtr<ID3D12GraphicsCommandList> first;
            ok(device->CreateCommandList(0, type, slot.allocator.Get(), nullptr, IID_PPV_ARGS(&first)), "list");
            ok(first.As(&slot.list), "enhanced barrier list");
            ok(slot.list->Close(), "initial close");
        }
        if (measure) {
            D3D12_FEATURE_DATA_D3D12_OPTIONS3 support{};
            ok(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, &support, sizeof(support)), "options3");
            check(support.CopyQueueTimestampQueriesSupported != FALSE, "copy queue timestamps unavailable");
            ok(queue->GetTimestampFrequency(&hz), "copy clock");
            check(hz && hz <= UINT64_MAX / 30, "invalid timestamp frequency");
            const D3D12_QUERY_HEAP_DESC desc{D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP, 2, 0};
            ok(device->CreateQueryHeap(&desc, IID_PPV_ARGS(&queries)), "copy timestamps");
            times = make(D3D12_HEAP_TYPE_READBACK, 2 * sizeof(U64));
        }
        staging = make(D3D12_HEAP_TYPE_UPLOAD, extent);
        arena = make(D3D12_HEAP_TYPE_DEFAULT, extent);
        readback = make(D3D12_HEAP_TYPE_READBACK, extent);
        for (N i = 0; i < count; ++i) destinations[i] = make(D3D12_HEAP_TYPE_DEFAULT, width(i), true);
        void* data = nullptr;
        const D3D12_RANGE empty{};
        ok(staging->Map(0, &empty, &data), "map staging");
        check(data != nullptr, "missing write mapping");
        mapped = static_cast<Byte*>(data);
        std::cout << "device vendor=" << info.VendorId << " device=" << info.DeviceId
                  << " luid_high=" << info.AdapterLuid.HighPart << " luid_low=" << info.AdapterLuid.LowPart
                  << " queue=copy timestamp_hz=" << hz << '\n';
    }

    ~Fixture() {
        if (mapped) staging->Unmap(0, nullptr);
    }

    void clearPrivate() {
        std::memset(mapped, 0xb7, extent);
        auto* list = begin();
        list->CopyBufferRegion(arena.Get(), 0, staging.Get(), 0, extent);
        finishAuxiliary(list);
    }

    Sample run(Planner& planner, Arm arm, const Drain& drain, const Control& control, N epoch, bool timed) {
        const Expected expected(drain, epoch);
        poison(expected, epoch);
        Sample sample;
        auto& cost = sample.cost;
        const U64 startCycles = timed ? threadCycles() : 0;
        const auto start = std::chrono::steady_clock::now();
        const auto plan = planner.prepare(drain, mapped);
        auto* list = begin();
        if (timed) list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for (const auto& s : plan.patches) {
            list->CopyBufferRegion(arena.Get(), s.source(), staging.Get(), s.source(), s.size());
            cost.patch.add(s.size());
        }
        const bool split = !plan.patches.empty() && arm == Arm::Split;
        if (split) {
            ok(list->Close(), "close patch list");
            list = begin(1);
        } else if (!plan.patches.empty()) {
            makeReadable(list);
            ++cost.barriers;
        }
        for (const auto& s : plan.writes) {
            auto* source = s.device ? arena.Get() : staging.Get();
            list->CopyBufferRegion(destinations[s.id].Get(), s.begin, source, s.source(), s.size());
            (s.device ? cost.restore : cost.direct).add(s.size());
        }
        if (timed) {
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, times.Get(), 0);
        }
        ok(list->Close(), "close writes");
        // Record both lists before kicking either. No intermediate CPU wait.
        execute(0);
        ++cost.executes;
        if (split) { execute(1); ++cost.executes; }
        ok(queue->Signal(fence.Get(), ++signal), "copy fence");
        const auto end = std::chrono::steady_clock::now();
        const U64 endCycles = timed ? threadCycles() : 0;
        wait();
        if (timed) {
            check(endCycles >= startCycles && end > start, "invalid CPU clocks");
            sample.ns = U64(std::chrono::duration_cast<std::chrono::nanoseconds>(end - start).count());
            sample.cycles = endCycles - startCycles;
            sample.ticks = elapsed();
        }
        check(plan == control.plan && cost == control.cost, "GPU command stream or volume mismatch");
        verify(expected.final, epoch, "published");
        return sample;
    }
};

static void volume(const Cost& c) {
    std::cout << " patch_calls=" << c.patch.calls << " patch_bytes=" << c.patch.bytes
              << " direct_calls=" << c.direct.calls << " direct_bytes=" << c.direct.bytes
              << " device_calls=" << c.restore.calls << " device_bytes=" << c.restore.bytes
              << " executes=" << c.executes << " barriers=" << c.barriers;
}

static U decimal(std::wstring_view s) {
    check(!s.empty() && s.size() <= 10 && s.find_first_not_of(L"0123456789") == s.npos, "decimal expected");
    const auto n = std::stoull(std::wstring(s));
    check(n <= UINT32_MAX, "number exceeds uint32");
    return U(n);
}

int wmain(int argc, wchar_t** argv) try {
    const bool cpuOnly = argc == 3 && std::wstring_view(argv[1]) == L"--cpu";
    const bool gpu = argc == 3 && std::wstring_view(argv[1]) == L"--gpu";
    const bool measure = argc == 4 && std::wstring_view(argv[1]) == L"--measure";
    check(cpuOnly || gpu || measure,
          "usage: replay --cpu seed | --gpu seed | --measure seed blocks (1..3)");
    const U seed = decimal(argv[2]);
    const U blocks = measure ? decimal(argv[3]) : 0;
    check(!measure || (blocks >= 1 && blocks <= 3), "expected 1..3 balanced blocks");
    std::unique_ptr<Fixture> fixture;
    if (!cpuOnly) fixture = std::make_unique<Fixture>(measure);
    N verified = 0, scoredRows = 0, coarse = 0;
    for (N profile = 0; profile < std::size(profiles); ++profile) {
        const auto stream = generate(seed, profile);
        const auto controls = cpu(stream);
        std::cout << "synthetic profile=" << profiles[profile] << " seed=" << seed
                  << " sha256=" << identity(stream) << " objects=" << count
                  << " allocation_bytes=" << extent << " drains=" << epochs << '\n';
        for (const Arm arm : arms) {
            for (N e = 0; e < epochs; ++e) {
                std::cout << "verified_plan profile=" << profiles[profile] << " arm=" << names[N(arm)]
                          << " epoch=" << e << " events=" << stream[e].size();
                volume(controls[N(arm)][e].cost);
                std::cout << '\n';
            }
        }
        if (!fixture) continue;
        // Rows are permutations of ABDC, BCAD, CDBA, DACB. Each arm occurs
        // once per position and follows each other arm exactly once per block.
        constexpr N order[] = {0, 1, 3, 2};
        for (N pass = 0; pass <= 4 * blocks; ++pass) {
            const bool timed = pass != 0;
            for (N position = 0; position < std::size(arms); ++position) {
                const Arm a = arms[timed ? (order[position] + pass - 1) % 4 : position];
                Planner planner(a);
                fixture->clearPrivate();
                try {
                    for (N e = 0; e < epochs; ++e) {
                        const Sample s = fixture->run(planner, a, stream[e], controls[N(a)][e], e, timed);
                        ++verified;
                        if (!timed) continue;
                        ++scoredRows;
                        coarse += s.ticks < 32;
                        std::cout << "sample profile=" << profiles[profile] << " pass=" << pass
                                  << " position=" << position << " arm=" << names[N(a)] << " epoch=" << e
                                  << " cpu_ns=" << s.ns << " thread_cycles=" << s.cycles
                                  << " copy_ticks=" << s.ticks << " coarse=" << (s.ticks < 32);
                        volume(s.cost);
                        std::cout << '\n';
                    }
                } catch (...) {
                    std::cerr << "failed profile=" << profiles[profile] << " pass=" << pass
                              << " arm=" << names[N(a)] << '\n';
                    throw;
                }
            }
        }
    }
    constexpr N cases = std::size(profiles) * std::size(arms) * epochs;
    check(verified == (cpuOnly ? 0 : cases * (1 + blocks * 4))
          && scoredRows == cases * 4 * blocks, "incomplete workload");
    std::cout << "pass mode=" << (cpuOnly ? "cpu" : measure ? "measure" : "gpu")
              << " seed=" << seed << " cpu_drains=" << cases << " gpu_drains=" << verified
              << " samples=" << scoredRows << " coarse_samples=" << coarse << '\n';
    return 0;
} catch (const std::exception& error) {
    std::cerr << "object mirror fixture failed: " << error.what() << '\n';
    return 1;
}
