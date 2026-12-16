// Offscreen, single-trace, synthetic-payload comparison. No title or driver hooks.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <charconv>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include "plan.hpp"

namespace sparse_copy {
using Microsoft::WRL::ComPtr;
using Resource = ComPtr<ID3D12Resource>;
using List = ID3D12GraphicsCommandList;
using Queue = ID3D12CommandQueue;
using Device = ID3D12Device;
using Words = std::vector<U>;

static void ok(HRESULT hr, const char* what) {
    if (FAILED(hr)) {
        std::ostringstream message;
        message << what << " HRESULT=0x" << std::hex << U(hr);
        throw std::runtime_error(message.str());
    }
}

static std::string sha256(const void* data, N size) {
    struct Hash {
        BCRYPT_ALG_HANDLE algorithm{};
        BCRYPT_HASH_HANDLE hash{};
        ~Hash() {
            if (hash) BCryptDestroyHash(hash);
            if (algorithm) BCryptCloseAlgorithmProvider(algorithm, 0);
        }
    } h;
    check(size <= UINT32_MAX && BCryptOpenAlgorithmProvider(&h.algorithm, BCRYPT_SHA256_ALGORITHM,
          nullptr, 0) == 0 && BCryptCreateHash(h.algorithm, &h.hash, nullptr, 0, nullptr, 0, 0) == 0,
          "SHA256 init");
    Byte digest[32]{};
    check(BCryptHashData(h.hash, const_cast<PUCHAR>(static_cast<const UCHAR*>(data)), ULONG(size), 0) == 0 &&
          BCryptFinishHash(h.hash, digest, sizeof(digest), 0) == 0, "SHA256 finish");
    std::string result;
    constexpr char digits[] = "0123456789abcdef";
    for (Byte i : digest) {
        result.push_back(digits[i >> 4]);
        result.push_back(digits[i & 15]);
    }
    return result;
}

static Archive load(const char* path) {
    std::ifstream input(path, std::ios::binary | std::ios::ate);
    check(input && input.tellg() == std::streamoff(file_size), "expected exact private archive");
    Bytes data(file_size);
    input.seekg(0);
    check(input.read(reinterpret_cast<char*>(data.data()), std::streamsize(data.size())).good() &&
          input.peek() == std::char_traits<char>::eof(), "archive read");
    auto verify = [&] { check(sha256(data.data(), data.size()) == seal, "archive SHA256"); };
    verify();
    auto archive = parse(data);
    // Separately test sealing and the independent parser, without writing.
    data[data.size()/2] ^= 1;
    rejects(verify);
    data[data.size()/2] ^= 1;
    for (const U at : {0u, 20u, 24u, 32u, 36u, U(file_size - 44), U(file_size - 1)}) {
        data[at] ^= 0x80;
        rejects([&] { (void)parse(data); });
        data[at] ^= 0x80;
    }
    verify();
    audit(archive);
    return archive;
}

constexpr U guard = 65536, width = destination_size + 2 * guard;
constexpr U entry_pitch = 2048 * sizeof(Entry);
static U mix(U x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}

static U payload(U seed, U list, U rank, U offset) {
    // Source extent is at most 2^22 DWORDs. Frozen selection has at
    // most four nonzero source ranks per list. Salt every epoch.
    return mix(seed ^ (list * 0x9e3779b9u) ^ (rank << 24) ^ (offset / 4));
}

// Independent value oracle. Original chronological writes include overlaps.
static void apply(Words& image, const Batch& b, U seed) {
    for (Row r : b.raw) {
        for (U at = 0; at < r.size; at += 4)
            image[(guard + r.at + at) / 4] = payload(seed, b.list, r.src, r.offset + at);
    }
}

static Words poison(U seed) {
    Words image(width / 4);
    for (U i = 0; i < image.size(); ++i) image[i] = mix(i ^ ~seed);
    return image;
}

static void report(Arm a, Costs c) {
    std::cout << "plan=" << tag(a) << " copies=" << c.copies << " copy_bytes=" << c.bytes
              << " entries=" << c.entries << " shader_bytes=" << c.sparse
              << " table_bytes=" << c.entries * sizeof(Entry) << " dispatches=" << c.dispatches
              << " copy_lists=" << (copy_queue(a) ? jobs : 0)
              << " direct_lists=" << (a != Arm::Copy ? jobs : 0) << '\n';
}

// host::HEAP_SCATTER_HLSL, including original FXC target and flags.
constexpr char shader[] = R"(
cbuffer Params : register(b0) {
    uint base_entry;
    uint entry_count;
};
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint gtid : SV_GroupIndex) {
    uint idx = base_entry + gid.x;
    if (idx >= entry_count) return;
    uint3 e = entries.Load3(idx * 16);
    uint src_off = e.x;
    uint dst_off = e.y;
    uint len_dw  = e.z;
    for (uint i = gtid; i < len_dw; i += 64) {
        uint off = i << 2;
        dst.Store(dst_off + off, src.Load(src_off + off));
    }
}
)";

static N now() {
    LARGE_INTEGER value{};
    check(QueryPerformanceCounter(&value) && value.QuadPart > 0, "QPC");
    return N(value.QuadPart);
}

struct Commands {
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<List> list;
    void init(Device* device, D3D12_COMMAND_LIST_TYPE type) {
        ok(device->CreateCommandAllocator(type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        close();
    }
    List* begin() {
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
        return list.Get();
    }
    void close() { ok(list->Close(), "close"); }
    void submit(Queue* q) const {
        ID3D12CommandList* lists[] = {list.Get()};
        q->ExecuteCommandLists(1, lists);
    }
};

struct Lane {
    ComPtr<Queue> queue;
    ComPtr<ID3D12Fence> fence;
    N value{};
    void init(Device* device, D3D12_COMMAND_LIST_TYPE type) {
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = type;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
    }
    void signal() { ok(queue->Signal(fence.Get(), ++value), "queue signal"); }
    void after(const Lane& producer) {
        ok(queue->Wait(producer.fence.Get(), producer.value), "queue wait");
    }
};

static void transition(List* list, ID3D12Resource* resource,
                       D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to};
    list->ResourceBarrier(1, &barrier);
}

static void* mapped(ID3D12Resource* resource, N read = 0) {
    void* data = nullptr;
    const D3D12_RANGE bytes{0, read};
    ok(resource->Map(0, &bytes, &data), "map");
    check(data != nullptr, "empty mapping");
    return data;
}

static void unmap_read(ID3D12Resource* resource) {
    const D3D12_RANGE empty{};
    resource->Unmap(0, &empty);
}

class Fixture {
    struct Work {
        std::array<Resource, 5> sources;
        Commands transfer, direct;
    };
    const Archive& archive;
    U seed;
    const Words& base;
    ComPtr<Device> device;
    Lane graphics, copy;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    ComPtr<ID3D12PipelineState> pso;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12QueryHeap> timestamps;
    Resource input, output, readback, table, clock_data;
    Byte* entries{};
    std::array<Work, jobs> work;
    Commands aux, start, finish;
    N hz{}, qpf{}, upload_bytes{}, default_bytes{}, readback_bytes{};
    bool pending{};

    Resource buffer(D3D12_HEAP_TYPE heap, N size, bool writable = false) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = heap;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = size;
        d.Height = d.DepthOrArraySize = d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (writable) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        const N bytes = device->GetResourceAllocationInfo(0, 1, &d).SizeInBytes;
        check(bytes >= size && bytes <= 256ull * 1024 * 1024, "resource size");
        D3D12_RESOURCE_STATES state = D3D12_RESOURCE_STATE_COMMON;
        if (heap == D3D12_HEAP_TYPE_UPLOAD) {
            state = D3D12_RESOURCE_STATE_GENERIC_READ;
            upload_bytes += bytes;
        } else if (heap == D3D12_HEAP_TYPE_READBACK) {
            state = D3D12_RESOURCE_STATE_COPY_DEST;
            readback_bytes += bytes;
        } else {
            default_bytes += bytes;
        }
        check(upload_bytes + default_bytes + readback_bytes <= 1536ull * 1024 * 1024, "fixture memory limit");
        Resource r;
        ok(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &d, state, nullptr,
                                          IID_PPV_ARGS(&r)), "committed buffer");
        return r;
    }

    void pipeline() {
        D3D12_ROOT_PARAMETER params[4]{};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].Constants = {0, 0, 2};
        params[1].ParameterType = params[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
        params[2].Descriptor.ShaderRegister = 1;
        params[3].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        D3D12_ROOT_SIGNATURE_DESC d{};
        d.NumParameters = 4;
        d.pParameters = params;
        ComPtr<ID3DBlob> serialized, code;
        ok(D3D12SerializeRootSignature(&d, D3D_ROOT_SIGNATURE_VERSION_1, &serialized, nullptr), "serialize");
        ok(device->CreateRootSignature(0, serialized->GetBufferPointer(), serialized->GetBufferSize(),
                                       IID_PPV_ARGS(&root)), "signature");
        ok(D3DCompile(shader, sizeof(shader) - 1, "larp", nullptr, nullptr, "main", "cs_5_1",
                      0, 0, &code, nullptr), "compile scatter");
        D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = root.Get();
        desc.CS = {code->GetBufferPointer(), code->GetBufferSize()};
        ok(device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&pso)), "scatter PSO");
        std::cout << "scatter_sha256=" << sha256(desc.CS.pShaderBytecode, desc.CS.BytecodeLength) << '\n';
    }

    void drain() {
        graphics.signal();
        ok(graphics.fence->SetEventOnCompletion(graphics.value, event.get()), "fence event");
        check(WaitForSingleObject(event.get(), 30000) == WAIT_OBJECT_0, "GPU timeout");
        ok(device->GetDeviceRemovedReason(), "device removed");
        check(graphics.fence->GetCompletedValue() == graphics.value &&
              copy.fence->GetCompletedValue() == copy.value, "fence mismatch");
        pending = false;
    }

    void reset() {
        auto* list = aux.begin();
        list->CopyBufferRegion(output.Get(), 0, input.Get(), 0, width);
        aux.close();
        pending = true;
        aux.submit(graphics.queue.Get());
        drain();
    }

    void compare(const Words& image, U batch, Arm arm) {
        auto* list = aux.begin();
        list->CopyBufferRegion(readback.Get(), 0, output.Get(), 0, width);
        aux.close();
        pending = true;
        aux.submit(graphics.queue.Get());
        drain();
        const auto* bytes = static_cast<const Byte*>(mapped(readback.Get(), width));
        const auto* expected_data = reinterpret_cast<const Byte*>(image.data());
        if (std::memcmp(bytes, expected_data, width) != 0) {
            const auto mismatch = std::mismatch(bytes, bytes + width, expected_data);
            std::cerr << "mismatch arm=" << tag(arm) << " batch=" << batch
                      << " byte=" << (mismatch.first - bytes) << " actual=" << U(*mismatch.first)
                      << " expected=" << U(*mismatch.second) << '\n';
            unmap_read(readback.Get());
            throw std::runtime_error("full guarded readback failed");
        }
        unmap_read(readback.Get());
    }

    void scatter(List* list, U i, const Packet& p) {
        list->SetComputeRootSignature(root.Get());
        list->SetPipelineState(pso.Get());
        list->SetComputeRootShaderResourceView(1, table->GetGPUVirtualAddress() + i * entry_pitch);
        list->SetComputeRootUnorderedAccessView(3, output->GetGPUVirtualAddress() + guard);
        U first = 0;
        for (const Group& g : p.groups) {
            const U count = U(g.entries.size());
            check(count != 0 && count <= 2048 - first, "scatter table overflow");
            std::memcpy(entries + i * entry_pitch + first * sizeof(Entry), g.entries.data(), count * sizeof(Entry));
            const U constants[] = {first, first + count};
            list->SetComputeRootShaderResourceView(2, work[i].sources[g.src]->GetGPUVirtualAddress() + guard);
            list->SetComputeRoot32BitConstants(0, 2, constants, 0);
            list->Dispatch(count, 1, 1);
            first += count;
        }
    }

    void record(U i, Arm arm, Packet* control = nullptr) {
        // A emits the prepared spans directly, with no packet allocation.
        const Packet p = control ? std::move(*control) :
            (arm == Arm::Copy ? Packet{} : packet(archive[i], arm));
        auto& job = work[i];
        const auto copies = [&](List* list) {
            const auto& rows = arm == Arm::Copy ? archive[i].canonical : p.copies;
            for (Row r : rows) {
                list->CopyBufferRegion(output.Get(), guard + r.at, job.sources[r.src].Get(), guard + r.offset, r.size);
            }
        };
        // COPY buffers promote from COMMON then decay at ExecuteCommandLists.
        if (copy_queue(arm)) {
            copies(job.transfer.begin());
            job.transfer.close();
        }
        if (arm == Arm::Copy) return;
        List* list = job.direct.begin();
        auto from = D3D12_RESOURCE_STATE_COMMON;
        if (arm == Arm::Direct) {
            transition(list, output.Get(), from, D3D12_RESOURCE_STATE_COPY_DEST);
            copies(list);
            from = D3D12_RESOURCE_STATE_COPY_DEST;
        }
        transition(list, output.Get(), from, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        scatter(list, i, p);
        transition(list, output.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        // Match the ordinary ahead-of-prelude scatter publication boundary.
        D3D12_RESOURCE_BARRIER alias{};
        alias.Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
        list->ResourceBarrier(1, &alias);
        job.direct.close();
    }

    void submit(U i, Arm arm) {
        const auto& job = work[i];
        if (copy_queue(arm)) {
            job.transfer.submit(copy.queue.Get());
            copy.signal();
            graphics.after(copy);
        }
        if (arm != Arm::Copy) {
            job.direct.submit(graphics.queue.Get());
            // Publish every graphics write to any subsequent COPY producer.
            graphics.signal();
            if (arm == Arm::Split && i + 1 < jobs) copy.after(graphics);
        }
    }

    N elapsed() {
        N ticks[2]{};
        std::memcpy(ticks, mapped(clock_data.Get(), sizeof(ticks)), sizeof(ticks));
        unmap_read(clock_data.Get());
        check(ticks[1] > ticks[0] && ticks[1] - ticks[0] <= 30 * hz, "graphics timestamp interval");
        return ticks[1] - ticks[0];
    }

public:
    Fixture(const Archive& data, U salt, const Words& initial) : archive(data), seed(salt), base(initial) {
        ComPtr<IDXGIFactory6> factory;
        ComPtr<IDXGIAdapter1> adapter;
        ok(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "factory");
        ok(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                               IID_PPV_ARGS(&adapter)), "adapter");
        DXGI_ADAPTER_DESC1 info{};
        ok(adapter->GetDesc1(&info), "adapter description");
        check(!(info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE), "software device");
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
        graphics.init(device.Get(), D3D12_COMMAND_LIST_TYPE_DIRECT);
        copy.init(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY);
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        check(event != nullptr, "event");
        pipeline();
        LARGE_INTEGER frequency{};
        check(QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "QPF");
        qpf = N(frequency.QuadPart);
        ok(graphics.queue->GetTimestampFrequency(&hz), "clock");
        check(hz > 0 && hz <= UINT64_MAX / 30, "timestamp frequency");
        const D3D12_QUERY_HEAP_DESC q{D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2, 0};
        ok(device->CreateQueryHeap(&q, IID_PPV_ARGS(&timestamps)), "queries");
        clock_data = buffer(D3D12_HEAP_TYPE_READBACK, 16);
        input = buffer(D3D12_HEAP_TYPE_UPLOAD, width);
        output = buffer(D3D12_HEAP_TYPE_DEFAULT, width, true);
        readback = buffer(D3D12_HEAP_TYPE_READBACK, width);
        table = buffer(D3D12_HEAP_TYPE_UPLOAD, N(jobs) * entry_pitch);
        entries = static_cast<Byte*>(mapped(table.Get()));
        std::memcpy(mapped(input.Get()), base.data(), width);
        input->Unmap(0, nullptr);
        for (auto* slot : {&aux, &start, &finish}) slot->init(device.Get(), D3D12_COMMAND_LIST_TYPE_DIRECT);
        start.begin()->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
        start.close();
        List* end = finish.begin();
        end->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
        end->ResolveQueryData(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, clock_data.Get(), 0);
        finish.close();
        for (U i = 0; i < jobs; ++i) {
            auto& job = work[i];
            auto& b = archive[i];
            job.transfer.init(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY);
            job.direct.init(device.Get(), D3D12_COMMAND_LIST_TYPE_DIRECT);
            for (U rank = 1; rank < b.extent.size(); ++rank) {
                const U length = b.extent[rank];
                if (!length) continue;
                auto& source = job.sources[rank];
                source = buffer(D3D12_HEAP_TYPE_UPLOAD, length + 2 * guard);
                auto* dst = static_cast<Byte*>(mapped(source.Get()));
                std::memset(dst, 0x6b, guard);
                std::memset(dst + guard + length, 0x6b, guard);
                auto* words = reinterpret_cast<U*>(dst + guard);
                for (U offset = 0; offset < length; offset += 4)
                    words[offset / 4] = payload(seed, b.list, rank, offset);
                source->Unmap(0, nullptr);
            }
        }
        std::cout << "vendor=" << info.VendorId << " device=" << info.DeviceId
                  << " luid_high=" << info.AdapterLuid.HighPart << " luid_low=" << info.AdapterLuid.LowPart
                  << " gpu_hz=" << hz << " qpc_hz=" << qpf << " upload=" << upload_bytes
                  << " default=" << default_bytes << " readback=" << readback_bytes << '\n';
    }
    ~Fixture() {
        if (pending) {
            // On an exceptional path retire both queues before releasing
            // memory. Do not unwind live resource owners on a lost fence.
            try {
                copy.signal();
                graphics.after(copy);
                drain();
            } catch (...) {
                std::cerr << "refused: outstanding GPU work could not be retired\n";
                std::_Exit(1);
            }
        }
        table->Unmap(0, nullptr);
    }

    void negative() {
        // Omit exactly one in-range DWORD. It must retain its poisoned bits.
        reset();
        Words image = base;
        apply(image, archive[0], seed);
        Packet changed = packet(archive[0], Arm::Direct);
        U omitted = UINT32_MAX;
        for (auto& g : changed.groups) {
            for (Entry& e : g.entries) {
                const U i = (guard + e.at) / 4 + e.words - 1;
                if (e.words > 1 && base[i] != image[i]) {
                    --e.words;
                    omitted = i;
                    break;
                }
            }
            if (omitted != UINT32_MAX) break;
        }
        check(omitted < image.size(), "missing negative sample");
        rejects([&] { certify(archive[0], changed, Arm::Direct); });
        image[omitted] = base[omitted];
        record(0, Arm::Direct, &changed);
        pending = true;
        submit(0, Arm::Direct);
        compare(image, 0, Arm::Direct);
        std::cout << "negative=pass omitted_dword=" << omitted << " changed=1\n";
    }

    void preflight(Arm arm) {
        reset();
        Words image = base;
        compare(image, UINT32_MAX, arm);
        for (U i = 0; i < jobs; ++i) {
            record(i, arm);
            apply(image, archive[i], seed);
            pending = true;
            submit(i, arm);
            compare(image, i, arm);
        }
        std::cout << "verified=" << tag(arm) << " lists=" << jobs << " bytes=" << N(width) * (jobs + 1)
                  << " final_sha256=" << sha256(image.data(), width) << '\n';
    }

    void sweep(Arm arm, int round, U slot, const Words& expected_image) {
        reset();
        const N t0 = now();
        for (U i = 0; i < jobs; ++i) record(i, arm);
        const N t1 = now();
        pending = true;
        start.submit(graphics.queue.Get());
        if (copy_queue(arm)) {
            graphics.signal();
            copy.after(graphics);
        }
        for (U i = 0; i < jobs; ++i) submit(i, arm);
        finish.submit(graphics.queue.Get());
        drain();
        const N t2 = now();
        const N gpu = elapsed();
        check(t2 > t1 && t1 > t0 && t2 - t0 < 30 * qpf, "host timer");
        compare(expected_image, jobs, arm);
        std::cout << "round=" << round << " slot=" << slot << " arm=" << tag(arm)
                  << " record_qpc=" << t1 - t0 << " submit_wait_qpc=" << t2 - t1
                  << " gpu_ticks=" << gpu << " checked=" << width << '\n';
    }
};

static void run(std::string_view mode, const Archive& archive, U seed) {
    const Words initial = poison(seed);
    Words image = initial;
    std::cout << "heap_copy=1 seed=" << seed << " sha256=" << seal << " stored_blake3=" << trailer
              << " selected=" << archive.size() << " guarded_bytes=" << width << '\n';
    for (const Batch& b : archive) {
        apply(image, b, seed);
        const Costs c = costs(packet(b, Arm::Split));
        std::cout << "list=" << b.list << " frame=" << b.frame << " original=" << b.raw.size()
                  << " canonical=" << b.canonical.size() << " bytes=" << c.bytes + c.sparse
                  << " tiny=" << c.entries << " tiny_bytes=" << c.sparse << " groups=" << c.dispatches << '\n';
    }
    for (Arm a : arms) report(a, expected[U(a)]);
    std::cout << "cpu=pass final_sha256=" << sha256(image.data(), width) << '\n';
    if (mode == "--cpu") return;
    Fixture fixture(archive, seed, initial);
    fixture.negative();
    for (Arm a : arms) fixture.preflight(a);
    if (mode == "--time") {
        // Warm every queue route. Each measured arm has each position once
        // and each ordered within-round predecessor appears exactly once.
        constexpr U order[][4] = {{0,1,3,2}, {1,2,0,3}, {2,3,1,0}, {3,0,2,1}};
        for (U i = 0; i < 4; ++i) fixture.sweep(arms[i], -1, i, image);
        for (U r = 0; r < 4; ++r)
            for (U i = 0; i < 4; ++i) fixture.sweep(arms[order[r][i]], int(r), i, image);
    }
    std::cout << "complete=1 timed=" << (mode == "--time" ? 16 : 0) << '\n';
}
} // namespace sparse_copy

int main(int argc, char** argv) {
    using namespace sparse_copy;
    try {
        check(argc == 4, "usage: replay --cpu|--gpu|--time FILE UINT32");
        const std::string_view mode(argv[1]);
        check(mode == "--cpu" || mode == "--gpu" || mode == "--time", "mode");
        U seed{};
        const char* end = argv[3] + std::strlen(argv[3]);
        const auto parsed = std::from_chars(argv[3], end, seed);
        check(parsed.ec == std::errc{} && parsed.ptr == end, "seed");
        std::cout << std::unitbuf;
        run(mode, load(argv[2]), seed);
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "refused: " << e.what() << '\n';
        return 1;
    }
}
