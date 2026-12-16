// One synthetic copy-queue audit. No title, display, driver settings or cache.
// Build with cl /std:c++20 /EHsc /W4 /WX /O2 placement.cpp /link d3d12.lib dxgi.lib bcrypt.lib
// Run placement.exe --audit . Segment charges and API heap properties are
// observations, not bus counters or guarantees about physical residency.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <emmintrin.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iomanip>
#include <iostream>
#include <memory>
#include <sstream>
#include <stdexcept>
#include <string_view>
#include <vector>

namespace {
using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;
using Word = UINT64;
using Size = std::size_t;
using Byte = unsigned char;
constexpr Size MiB = 1u << 20;
constexpr Size lanes = 8, payload = 16 * MiB, guard = 4096, chunk = 4 * MiB;
constexpr Size stride = payload + 2 * guard, extent = lanes * stride;
constexpr Size volume = lanes * payload, scratch = chunk + 2 * guard;
constexpr Size alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
constexpr Size explicitBytes = extent * 3 + ((scratch + alignment - 1) / alignment + 1)
    * alignment + scratch; // 3 large buffers, small seed + timestamps, CPU scratch
static_assert(sizeof(Size) == 8 && sizeof(Word) == 8 && explicitBytes < 400 * MiB);
static_assert(payload % chunk == 0 && guard % sizeof(Word) == 0 && extent % alignment == 0);

constexpr Size to(Size source) { return (5 * source + 1) % lanes; }
constexpr std::array<Size, lanes> expectedDestination{1, 6, 3, 0, 5, 2, 7, 4};
constexpr Size start(Size lane) { return lane * stride + guard; }
constexpr bool disjoint() {
    for (Size i = 0; i < lanes; ++i) {
        if (to(i) != expectedDestination[i] || to(i) == i || to(i) >= lanes
            || start(i) + payload + guard > extent) return false;
        for (Size j = 0; j < i; ++j) {
            if (to(i) == to(j) || start(j) + payload + 2 * guard > start(i)) return false;
        }
    }
    return true;
}
static_assert(disjoint());

// A bijection on 64-bit words. Both multipliers are odd, and each xor-shift
// is reversible. Tokens are unique across arms AND trials. The low 32 bits
// are the absolute payload word index, never a repeated tile or source.
constexpr Word mix(Word x) {
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}
constexpr Word poison = mix(1), sourceGuard = mix(2);
static_assert(volume / sizeof(Word) < (1ULL << 32) && poison != sourceGuard);

void require(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}
void ok(HRESULT hr, const char* operation) {
    if (FAILED(hr)) {
        std::ostringstream detail;
        detail << operation << " hr=0x" << std::hex << static_cast<UINT>(hr);
        throw std::runtime_error(detail.str());
    }
}
Word qpc() {
    LARGE_INTEGER t{};
    require(QueryPerformanceCounter(&t) && t.QuadPart > 0, "QPC");
    return static_cast<Word>(t.QuadPart);
}
Word ns(Word ticks, Word hz) {
    require(hz && ticks <= UINT64_MAX / 1000000000ULL, "clock delta overflow");
    return ticks * 1000000000ULL / hz;
}

struct Hash {
    BCRYPT_ALG_HANDLE algorithm{};
    BCRYPT_HASH_HANDLE hash{};
    Hash() {
        require(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_SHA256_ALGORITHM,
            nullptr, 0) == 0, "SHA-256");
        if (BCryptCreateHash(algorithm, &hash, nullptr, 0, nullptr, 0, 0) != 0) {
            BCryptCloseAlgorithmProvider(algorithm, 0);
            throw std::runtime_error("create hash");
        }
    }
    ~Hash() {
        BCryptDestroyHash(hash);
        BCryptCloseAlgorithmProvider(algorithm, 0);
    }
    void add(const void* p, Size n) {
        require(n && n <= UINT32_MAX, "hash size");
        require(BCryptHashData(hash, const_cast<PUCHAR>(static_cast<const Byte*>(p)),
            static_cast<ULONG>(n), 0) == 0, "hash input");
    }
    std::string finish() {
        Byte digest[32]{};
        require(BCryptFinishHash(hash, digest, sizeof(digest), 0) == 0, "finish hash");
        std::ostringstream out;
        for (Byte b : digest) out << std::hex << std::setfill('0') << std::setw(2) << UINT(b);
        return out.str();
    }
};

struct Arm { const char* name; D3D12_HEAP_TYPE type; };
constexpr Arm arms[] = {
    {"upload", D3D12_HEAP_TYPE_UPLOAD},
    {"wc_l0", D3D12_HEAP_TYPE_CUSTOM},
    {"gpu_upload", D3D12_HEAP_TYPE_GPU_UPLOAD},
    {"default", D3D12_HEAP_TYPE_DEFAULT},
};

Resource make(ID3D12Device* device, Arm arm, Size n) {
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = arm.type;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    if (arm.type == D3D12_HEAP_TYPE_CUSTOM) {
        heap.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE;
        heap.MemoryPoolPreference = D3D12_MEMORY_POOL_L0;
    }
    D3D12_RESOURCE_DESC d{};
    d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    d.Width = n;
    d.Height = d.DepthOrArraySize = d.MipLevels = 1;
    d.SampleDesc.Count = 1;
    d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    const auto state = arm.type == D3D12_HEAP_TYPE_DEFAULT ? D3D12_RESOURCE_STATE_COMMON :
        arm.type == D3D12_HEAP_TYPE_READBACK ? D3D12_RESOURCE_STATE_COPY_DEST :
        D3D12_RESOURCE_STATE_GENERIC_READ;
    Resource r;
    ok(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &d, state,
        nullptr, IID_PPV_ARGS(&r)), "committed buffer");
    D3D12_HEAP_PROPERTIES actual{};
    D3D12_HEAP_FLAGS flags{};
    ok(r->GetHeapProperties(&actual, &flags), "get heap");
    const auto resolved = actual.Type == D3D12_HEAP_TYPE_CUSTOM ? actual :
        device->GetCustomHeapProperties(1, actual.Type);
    std::cout << "resource arm=" << arm.name << " bytes=" << n
              << " requested_type=" << arm.type << " actual_type=" << actual.Type
              << " page=" << actual.CPUPageProperty << " pool=" << actual.MemoryPoolPreference
              << " resolved_page=" << resolved.CPUPageProperty
              << " resolved_pool=" << resolved.MemoryPoolPreference << " flags=" << flags << '\n';
    require(r->GetDesc().Width == n && r->GetGPUVirtualAddress() != 0, "bad allocation");
    if (arm.type == D3D12_HEAP_TYPE_CUSTOM) {
        require(resolved.MemoryPoolPreference == D3D12_MEMORY_POOL_L0
            && resolved.CPUPageProperty == D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, "not WC L0");
    }
    return r;
}

// Source mappings are never read. Only READBACK buffers use read ranges.
struct Mapping {
    ID3D12Resource* resource;
    Byte* ptr;
    bool reading;
    Mapping(ID3D12Resource* r, Size readBytes) : resource(r), reading(readBytes != 0) {
        void* p = nullptr;
        const D3D12_RANGE read{0, readBytes};
        ok(resource->Map(0, &read, &p), "map");
        require(p != nullptr, "missing mapping");
        ptr = static_cast<Byte*>(p);
    }
    ~Mapping() {
        const D3D12_RANGE none{};
        resource->Unmap(0, reading ? &none : nullptr);
    }
};

struct Calibration {
    Word q0{}, gpu{}, cpu{}, q1{};
    HRESULT status{};
    explicit Calibration(ID3D12CommandQueue* queue) {
        q0 = qpc();
        status = queue->GetClockCalibration(&gpu, &cpu);
        q1 = qpc();
    }
    void report(const char* prefix) const {
        std::cout << ' ' << prefix << '=' << static_cast<UINT>(status) << ','
                  << q0 << ',' << gpu << ',' << cpu << ',' << q1;
    }
};

struct Times { Word before{}, signal{}, completed{}; };
struct Input { std::string hash; Word fill{}, stores{}, least{}, most{}; };

class Audit {
    ComPtr<IDXGIAdapter3> adapter;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    ComPtr<ID3D12QueryHeap> queries;
    Word serial{}, gpuHz{}, cpuHz{};
    bool gpuUpload{};
    Resource output, check, seed, stamps;
    std::vector<Word> words = std::vector<Word>(scratch / sizeof(Word));

    void memory(const char* arm, const char* phase, unsigned round = 0) {
        DXGI_QUERY_VIDEO_MEMORY_INFO local{}, shared{};
        ok(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &local), "local budget");
        ok(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &shared), "shared budget");
        std::cout << "memory arm=" << arm << " phase=" << phase << " round=" << round
                  << " local_budget=" << local.Budget << " local_usage=" << local.CurrentUsage
                  << " nonlocal_budget=" << shared.Budget << " nonlocal_usage=" << shared.CurrentUsage << '\n';
    }
    void distinct(ID3D12Resource* source) {
        const std::array all{source, output.Get(), check.Get(), seed.Get(), stamps.Get()};
        for (Size i = 0; i < all.size(); ++i) {
            auto* a = all[i];
            const auto begin = a->GetGPUVirtualAddress(), size = a->GetDesc().Width;
            require(begin && begin <= UINT64_MAX - size, "GPU address overflow");
            for (Size j = 0; j < i; ++j) {
                auto* b = all[j];
                const auto other = b->GetGPUVirtualAddress();
                require(a != b && (begin + size <= other || other + b->GetDesc().Width <= begin),
                    "aliased resources");
            }
        }
    }
    void begin() {
        ok(allocator->Reset(), "reset allocator");
        ok(list->Reset(allocator.Get(), nullptr), "reset list");
    }
    Times execute() {
        ok(list->Close(), "close list");
        const Word point = ++serial;
        ok(fence->SetEventOnCompletion(point, event.get()), "arm fence");
        ID3D12CommandList* lists[] = {list.Get()};
        Times t;
        t.before = qpc();
        // Fail-stop without unwinding GPU references if an enqueue cannot
        // be confirmed complete, even on a query or signal failure.
        struct Pending {
            bool live = true;
            ~Pending() {
                if (live) {
                    std::fputs("failed unconfirmed_queue_work\n", stderr);
                    std::fflush(stderr);
                    std::_Exit(3);
                }
            }
        } pending;
        queue->ExecuteCommandLists(1, lists);
        const auto signalled = queue->Signal(fence.Get(), point);
        t.signal = qpc();
        const DWORD result = SUCCEEDED(signalled) ? WaitForSingleObject(event.get(), 30000) : WAIT_FAILED;
        const Word done = fence->GetCompletedValue();
        t.completed = qpc();
        const auto removed = device->GetDeviceRemovedReason();
        if (result != WAIT_OBJECT_0 || FAILED(signalled) || FAILED(removed) || done != point) {
            std::fprintf(stderr, "fence_failed wait=%lu signal=%ld removed=%ld done=%llu target=%llu\n",
                result, signalled, removed, done, point);
            std::fflush(stderr);
            std::_Exit(3);
        }
        pending.live = false;
        require(t.before <= t.signal && t.signal <= t.completed, "QPC reversed");
        return t;
    }
    void copy(ID3D12Resource* dst, Size at, ID3D12Resource* src, Size offset, Size n) {
        require(dst != src && n != 0 && at <= dst->GetDesc().Width
            && n <= dst->GetDesc().Width - at && offset <= src->GetDesc().Width
            && n <= src->GetDesc().Width - offset, "invalid copy");
        list->CopyBufferRegion(dst, at, src, offset, n);
    }
    void clearTarget(Byte* temporary) {
        std::fill(words.begin(), words.end(), poison);
        std::memcpy(temporary, words.data(), scratch);
        _mm_sfence();
        begin();
        for (Size i = 0; i < extent; i += scratch) {
            copy(output.Get(), i, seed.Get(), 0, (std::min)(extent - i, scratch));
        }
        execute();
        begin();
        copy(check.Get(), 0, output.Get(), 0, extent);
        execute();
        Mapping read(check.Get(), extent);
        for (Size i = 0; i < extent; i += scratch) {
            require(std::memcmp(read.ptr + i, words.data(), (std::min)(extent - i, scratch)) == 0,
                "unverified destination poison");
        }
    }
    Input populate(ID3D12Resource* source, Byte* mapped, Byte* temporary, Word token) {
        Hash hash;
        Input input;
        std::array<Word, 256> hist{};
        const Word before = qpc();
        for (Size lane = 0; lane < lanes; ++lane) {
            for (Size j = 0; j < payload; j += chunk) {
                const Size head = j == 0 ? guard : 0;
                const Size tail = j + chunk == payload ? guard : 0;
                const Size at = start(lane) + j - head;
                const Size count = chunk + head + tail;
                require(count <= scratch && at <= extent - count, "producer bounds");
                Word* data = words.data() + head / sizeof(Word);
                std::fill(words.data(), data, sourceGuard);
                for (Size w = 0; w < chunk / sizeof(Word); ++w) {
                    const Word value = mix(token + (lane * payload + j) / sizeof(Word) + w);
                    data[w] = value;
                    for (unsigned b = 0; b < 64; b += 8) ++hist[(value >> b) & 255];
                }
                std::fill(data + chunk / sizeof(Word), data + (chunk + tail) / sizeof(Word), sourceGuard);
                hash.add(data, chunk);
                const Word writing = qpc();
                std::memcpy(mapped ? mapped + at : temporary, words.data(), count);
                _mm_sfence();
                input.stores += qpc() - writing;
                if (!mapped) {
                    begin();
                    copy(source, at, seed.Get(), 0, count);
                    execute();
                }
            }
        }
        input.fill = qpc() - before;
        input.hash = hash.finish();
        const auto bounds = std::minmax_element(hist.begin(), hist.end());
        input.least = *bounds.first;
        input.most = *bounds.second;
        const Word mean = volume / hist.size();
        require(input.least >= mean * 95 / 100 && input.most <= mean * 105 / 100, "byte histogram");
        return input;
    }
    // Independently reconstruct each word, including all 16 guard regions,
    // then hash the actual payload in original source-lane order.
    std::string verify(ID3D12Resource* resource, bool dest, Word token) {
        begin();
        copy(check.Get(), 0, resource, 0, extent);
        execute();
        Mapping read(check.Get(), extent);
        Hash hash;
        for (Size lane = 0; lane < lanes; ++lane) {
            const Size place = dest ? expectedDestination[lane] : lane;
            const Byte* data = read.ptr + place * stride;
            for (Size i = 0; i < stride; i += sizeof(Word)) {
                const bool edge = i < guard || i >= guard + payload;
                const Word expected = edge ? (dest ? poison : sourceGuard) :
                    mix(token + (lane * payload + i - guard) / sizeof(Word));
                Word actual{};
                std::memcpy(&actual, data + i, sizeof(actual));
                if (actual != expected) {
                    std::cerr << "mismatch destination=" << dest << " lane=" << place << " offset=" << i << '\n';
                    throw std::runtime_error("readback mismatch");
                }
            }
            hash.add(data + guard, payload);
        }
        return hash.finish();
    }
    void trial(Arm arm, ID3D12Resource* source, Byte* mapped, unsigned round, Word token) {
        Mapping temporary(seed.Get(), 0);
        clearTarget(temporary.ptr);
        const auto input = populate(source, mapped, temporary.ptr, token);
        memory(arm.name, "prepared", round);
        begin();
        list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for (Size lane = 0; lane < lanes; ++lane) {
            copy(output.Get(), start(to(lane)), source, start(lane), payload);
        }
        list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
        list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, stamps.Get(), 0);
        const Calibration pre(queue.Get());
        const auto measured = execute();
        const Calibration post(queue.Get());
        Word ticks[2]{};
        {
            Mapping read(stamps.Get(), sizeof(ticks));
            std::memcpy(ticks, read.ptr, sizeof(ticks));
        }
        require(ticks[1] > ticks[0], "nonpositive queue interval");
        const Word gpu = ns(ticks[1] - ticks[0], gpuHz);
        const Word cpu = ns(measured.completed - measured.before, cpuHz);
        require(gpu && cpu, "unresolved clocks");
        memory(arm.name, "fenced", round);
        const auto outputHash = verify(output.Get(), true, token);
        const auto sourceHash = verify(source, false, token);
        require(input.hash == outputHash && input.hash == sourceHash, "digest mismatch");
        std::cout << "receipt arm=" << arm.name << " round=" << round << " warm=" << (round == 0)
                  << " token=" << token << " calls=" << lanes << " bytes=" << volume
                  << " poison_verified=" << extent << " guards_verified=" << 2 * (extent - volume)
                  << " min_bin=" << input.least << " max_bin=" << input.most
                  << " sha256=" << input.hash << " source_and_destination_verified=1"
                  << " fill_ns=" << ns(input.fill, cpuHz) << " wc_ns=" << ns(input.stores, cpuHz)
                  << " qpc_before=" << measured.before << " qpc_signal=" << measured.signal
                  << " qpc_done=" << measured.completed
                  << " signal_ns=" << ns(measured.signal - measured.before, cpuHz)
                  << " fence_ns=" << cpu << " gpu_start=" << ticks[0] << " gpu_end=" << ticks[1]
                  << " gpu_ns=" << gpu << " gpu_exceeds_fence=" << (gpu > cpu)
                  << " gpu_GBs=" << double(volume) / double(gpu)
                  << " fence_GBs=" << double(volume) / double(cpu);
        pre.report("cal_pre");
        post.report("cal_post");
        std::cout << std::endl;
    }

public:
    Audit() {
        ComPtr<IDXGIFactory6> factory;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(adapter->GetDesc1(&info), "adapter description");
        require(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software adapter");
        std::printf("adapter=%ls\n", info.Description);
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        D3D12_FEATURE_DATA_ARCHITECTURE1 arch{};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, &arch, sizeof(arch)), "architecture");
        require(!arch.UMA && device->GetNodeCount() == 1, "single-node discrete adapter required");
        D3D12_FEATURE_DATA_D3D12_OPTIONS3 timing{};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, &timing, sizeof(timing)), "options3");
        require(timing.CopyQueueTimestampQueriesSupported != FALSE, "no copy timestamps");
        D3D12_FEATURE_DATA_D3D12_OPTIONS16 support{};
        const auto options = device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, &support, sizeof(support));
        if (options != E_INVALIDARG) ok(options, "options16");
        gpuUpload = SUCCEEDED(options) && support.GPUUploadHeapSupported != FALSE;
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_COPY;
        ok(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(list->Close(), "initial close");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        require(event != nullptr, "event");
        LARGE_INTEGER frequency{};
        require(QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "QPC frequency");
        cpuHz = static_cast<Word>(frequency.QuadPart);
        ok(queue->GetTimestampFrequency(&gpuHz), "timestamp frequency");
        require(gpuHz != 0, "invalid frequency");
        const D3D12_QUERY_HEAP_DESC query{D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP, 2, 0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&queries)), "query heap");
        std::cout << "audit vendor=" << info.VendorId << " device=" << info.DeviceId
                  << " luid_high=" << info.AdapterLuid.HighPart << " luid_low=" << info.AdapterLuid.LowPart
                  << " uma=" << arch.UMA << " options16=" << static_cast<UINT>(options)
                  << " gpu_upload=" << gpuUpload << " timestamp_hz=" << gpuHz << " qpc_hz=" << cpuHz
                  << " payload=" << payload << " guard=" << guard << " allocation=" << extent
                  << " explicit_bytes=" << explicitBytes << " cal_fields=hr,qpc0,gpu,cpu,qpc1\n";
        memory("fixed", "before");
        stamps = make(device.Get(), {"timestamps", D3D12_HEAP_TYPE_READBACK}, 2 * sizeof(Word));
        output = make(device.Get(), {"target", D3D12_HEAP_TYPE_DEFAULT}, extent);
        memory("fixed", "target");
        check = make(device.Get(), {"verification", D3D12_HEAP_TYPE_READBACK}, extent);
        seed = make(device.Get(), {"seed", D3D12_HEAP_TYPE_UPLOAD}, scratch);
        memory("fixed", "ready");
    }

    void run() {
        unsigned completed = 0;
        for (const Arm arm : arms) {
            if (arm.type == D3D12_HEAP_TYPE_GPU_UPLOAD && !gpuUpload) {
                std::cout << "skip arm=gpu_upload reason=unsupported\n";
                continue;
            }
            memory(arm.name, "before");
            {
                auto source = make(device.Get(), arm, extent);
                distinct(source.Get());
                memory(arm.name, "committed");
                std::unique_ptr<Mapping> write;
                if (arm.type != D3D12_HEAP_TYPE_DEFAULT) {
                    write = std::make_unique<Mapping>(source.Get(), 0);
                    MEMORY_BASIC_INFORMATION region{};
                    require(VirtualQuery(write->ptr, &region, sizeof(region)) == sizeof(region)
                        && region.State == MEM_COMMIT, "mapping info");
                    std::cout << "mapping arm=" << arm.name << " protect=" << region.Protect
                              << " type=" << region.Type << " wc=" << bool(region.Protect & PAGE_WRITECOMBINE) << '\n';
                    memory(arm.name, "mapped");
                }
                for (unsigned r = 0; r <= 3; ++r) {
                    trial(arm, source.Get(), write ? write->ptr : nullptr, r, Word(completed + 1) << 32);
                    ++completed;
                }
            }
            memory(arm.name, "released");
        }
        require(completed == (gpuUpload ? 16u : 12u), "missing trials");
        ok(device->GetDeviceRemovedReason(), "removed");
        std::cout << "pass receipts=" << completed << " warm=" << completed / 4
                  << " measured=" << completed * 3 / 4 << " bytes_each=" << volume << std::endl;
    }
};
} // namespace

int wmain(int argc, wchar_t** argv) try {
    require(argc == 2 && std::wstring_view(argv[1]) == L"--audit", "usage: placement.exe --audit");
    Audit fixture;
    fixture.run();
    return 0;
} catch (const std::exception& error) {
    std::cerr << "failed " << error.what() << '\n';
    return 1;
}
