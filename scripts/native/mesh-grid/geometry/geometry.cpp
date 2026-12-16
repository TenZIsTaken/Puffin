// Offscreen geometry-only comparison. No external program except the two
// hash-pinned mesh modules. The native shaders and PS are built into the exe.
#include "base.hpp"
#include <set>

struct Work {
    const char* name;
    U calls, y;
    bool tile;
};
constexpr Work jobs[] = {
    {"full", 1, 1, false}, {"tile", 1, 1, true},
    {"small_draws", 128, 1, true}, {"sustained", 1, 128, true},
};
constexpr U modes = 4;
constexpr U order[timedArms][timedArms] = {
    {0,1,3,2}, {1,2,0,3}, {2,3,1,0}, {3,0,2,1}
};
constexpr U low = 120, high = 136;
constexpr U logWords = 4 + 128 * 4 * 2;
constexpr U logBytes = groups * logWords * 4;
constexpr U statsAt = timedArms * bytes;
constexpr U clocksAt = statsAt + timedArms * U(sizeof(Stats));
constexpr U logAt = clocksAt + timedArms * 2 * U(sizeof(UINT64));
constexpr U endAt = logAt + logBytes;
static_assert(clocksAt % 8 == 0 && logAt % 4 == 0);

// Readbacks and expected outputs never serve as geometry inputs.
static Words expectedLog(const Sample& s, U width) {
    Words out(groups * logWords, UINT_MAX);
    const U shift = s.index % 4;
    const auto& root = s.input[rootView];
    for (U g = 0; g < groups; ++g) {
        const U v = counts[shift][g][0], p = counts[shift][g][1];
        const U at = g * logWords;
        out[at] = v;
        out[at+1] = p;
        out[at+2] = g;
        out[at+3] = width;
        for (U i = 0; i < v; ++i) {
            const U row = at + 4 + i * 4;
            const float x = float(root.at(65 + 3*i) >> 16);
            const float y = float(root.at(64 + 3*i) & 255);
            out[row] = std::bit_cast<U>(x / 128.f - .875f);
            out[row+1] = std::bit_cast<U>(y / 128.f - .875f);
            out[row+2] = std::bit_cast<U>(.5f);
            out[row+3] = std::bit_cast<U>(1.f);
        }
        for (U i = 0; i < p; ++i) {
            const U first = i % (v > 2 ? v - 2 : 1);
            const U row = at + 4 + (128 + i) * 4;
            for (U c = 0; c < 3; ++c) out[row+c] = (first+c) % v;
            out[row+3] = i;
        }
    }
    return out;
}

struct Expected {
    Words image = Words(pixels);
    UINT64 visits{};

    Expected(const Sample& s, const Work& job) {
        require(job.calls * job.y <= 128 && s.nondegenerate <= 416, "coverage bound");
        for (U i = 0; i < pixels; ++i) {
            const U x = i % side, y = i / side;
            if (job.tile && (x < low || y < low || x >= high || y >= high)) continue;
            const U n = U(std::bit_cast<float>(s.expected[i]));
            require(!job.tile || n == s.nondegenerate, "tile not dense");
            const U sum = n * job.calls * job.y;
            visits += sum;
            image[i] = std::bit_cast<U>(float(sum));
        }
        require(visits > 0, "empty reference");
    }
};

static void preflight(const Pack& samples, const Modules& modules) {
    std::set<std::string> hashes;
    const auto pixel = sha(count_pixel, ULONG(sizeof(count_pixel)));
    require(pixel == "af878b04798adeac130900774bf526d34df2706b0982fc564e552ccc14a15c3f",
            "unexpected counting PS");
    std::cout << "pack=" << packDigest << " pixel=" << pixel << "\n";
    for (U arm = 0; arm < programs; ++arm) {
        const auto& module = modules[arm];
        require(module.size() >= 32 && module.size() < (1u << 20) &&
                !std::memcmp(module.data(), "DXBC", 4), "bad mesh module");
        const auto digest = sha(module.data(), ULONG(module.size()));
        require(hashes.insert(digest).second, "duplicate module");
        std::cout << "arm=" << labels[arm] << " ms_sha256=" << digest << "\n";
    }
    U total = 0, active = 0;
    UINT64 fullVisits = 0;
    for (const auto& s : samples) {
        require(sha(reinterpret_cast<const unsigned char*>(s.expected.data()), bytes) ==
                imageDigests[s.index % 4], "scanline digest");
        total += s.triangles;
        active += s.nondegenerate;
        for (const auto& work : jobs) {
            const Expected check(s, work);
            if (!work.tile) fullVisits += check.visits;
        }
        // The two matrices used by the geometry-only input contract.
        for (U i = 0; i < 16; ++i) {
            const U value = std::bit_cast<U>(float(i % 5 == 0));
            require(s.input[7].at(i) == value && s.input[8].at(88 + i) == value, "matrix domain");
        }
        for (U arm = timedArms; arm < programs; ++arm)
            require(expectedLog(s, lanes[arm]).size() * 4 == logBytes, "native export size");
    }
    require(total == 1802 && active == 1798 && fullVisits == 32432890, "unexpected geometry workload");
    std::cout << "preflight=cpu groups=32 vertices=1812 triangles=" << total
              << " nondegenerate=" << active << " full_visits=" << fullVisits << "\n";
}

class Runner final : private Base {
    UINT64 frequency = 0;
    U checkedExports = 0, verifiedArms = 0, timed = 0;

    void begin() {
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
    }

    void end() {
        ok(list->Close(), "close");
        submitAndWait();
    }

    void bind(const Sample& sample, const Work& job, bool writing) {
        auto* heap = heaps[sample.index].Get();
        list->SetDescriptorHeaps(1, &heap);
        list->SetGraphicsRootSignature(writing ? diagnostic.Get() : root.Get());
        list->SetGraphicsRoot32BitConstants(0, 8, sample.b0.data(), 0);
        auto table = heap->GetGPUDescriptorHandleForHeapStart();
        table.ptr += UINT64(step) * rootView;
        list->SetGraphicsRootDescriptorTable(1, table);
        const D3D12_VIEWPORT viewport{0, 0, float(side), float(side), 0, 1};
        const D3D12_RECT scissor = job.tile ? D3D12_RECT{low, low, high, high}
                                          : D3D12_RECT{0, 0, side, side};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &scissor);
        if (writing) {
            list->CopyBufferRegion(audit.Get(), 0, clearAudit.Get(), 0, logBytes);
            transition(audit.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            list->SetGraphicsRootUnorderedAccessView(2, audit->GetGPUVirtualAddress());
        }
    }

    void emit(U arm, U slot, const Work& job, bool timing) {
        const auto rtv = rtvs->GetCPUDescriptorHandleForHeapStart();
        const float clear[4]{};
        list->ClearRenderTargetView(rtv, clear, 0, nullptr);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->SetPipelineState(variants.at(arm).Get());
        if (timing) list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, slot * 2);
        else list->BeginQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, slot);
        for (U draw = 0; draw < job.calls; ++draw) list->DispatchMesh(groups, job.y, 1);
        if (timing) list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, slot * 2 + 1);
        else list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, slot);
        if (arm >= timedArms) {
            transition(audit.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list->CopyBufferRegion(readback.Get(), logAt, audit.Get(), 0, logBytes);
            transition(audit.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        }
        transition(target.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_TEXTURE_COPY_LOCATION from{}, to{};
        from.pResource = target.Get();
        from.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        to.pResource = readback.Get();
        to.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        to.PlacedFootprint.Offset = UINT64(slot) * bytes;
        to.PlacedFootprint.Footprint = {DXGI_FORMAT_R32_FLOAT, side, side, 1, pitch};
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        transition(target.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
    }

    void run(const Sample& sample, U mode, U pass, bool timing, U auditArm = 0) {
        const bool writing = auditArm != 0;
        const U n = writing ? 1 : timedArms;
        const Work& job = jobs[mode];
        const auto& sequence = order[(pass + sample.index + mode) % timedArms];
        const Expected expected(sample, job);
        begin();
        bind(sample, job, writing);
        for (U i = 0; i < n; ++i) emit(writing ? auditArm : sequence[i], i, job, timing);
        if (timing) list->ResolveQueryData(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2*n, readback.Get(), clocksAt);
        else list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, n, readback.Get(), statsAt);
        end();
        Bytes result(endAt);
        void* map = nullptr;
        const D3D12_RANGE span{0, endAt}, empty{};
        ok(readback->Map(0, &span, &map), "results map");
        std::memcpy(result.data(), map, result.size());
        readback->Unmap(0, &empty);
        if (writing) {
            const auto oracle = expectedLog(sample, lanes[auditArm]);
            require(!std::memcmp(result.data() + logAt, oracle.data(), logBytes), "native exports or tail");
            ++checkedExports;
        }
        UINT64 previous = 0;
        for (U i = 0; i < n; ++i) {
            const U arm = writing ? auditArm : sequence[i];
            const U repetitions = job.y * job.calls;
            std::cout << "phase=" << (timing ? "measure" : "verify") << " pass=" << pass
                      << " case=" << sample.index << " workload=" << job.name << " slot=" << i
                      << " arm=" << labels[arm] << " calls=" << job.calls << " y=" << job.y
                      << " visits=" << expected.visits;
            require(!std::memcmp(result.data() + bytes*i, expected.image.data(), bytes), "raster mismatch");
            if (timing) {
                UINT64 ticks[2]{};
                std::memcpy(ticks, result.data() + clocksAt + i * sizeof(ticks), sizeof(ticks));
                require(previous <= ticks[0] && ticks[0] < ticks[1], "unresolved or reversed GPU clock");
                previous = ticks[1];
                std::cout << " start=" << ticks[0] << " end=" << ticks[1] << " ticks=" << ticks[1] - ticks[0];
                ++timed;
            } else {
                Stats stats{};
                std::memcpy(&stats, result.data() + statsAt + i * sizeof(stats), sizeof(stats));
                std::cout << " ms=" << stats.MSInvocations << " primitives=" << stats.MSPrimitives
                          << " ps=" << stats.PSInvocations;
                require(stats.MSInvocations == groups * repetitions * lanes[arm] &&
                        stats.MSPrimitives == sample.triangles * repetitions &&
                        stats.PSInvocations == expected.visits, "unexpected pipeline work");
                ++verifiedArms;
            }
            std::cout << " image=exact\n";
        }
    }

public:
    Runner(const Modules& modules, const Pack& samples) {
        adapter();
        signature(false, root);
        signature(true, diagnostic);
        for (U arm = 0; arm < programs; ++arm) pipeline(arm, modules[arm]);
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(queue->GetTimestampFrequency(&frequency), "clock frequency");
        require(frequency > 0, "zero timestamp frequency");
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        D3D12_QUERY_HEAP_DESC query{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, timedArms, 0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&queries)), "mesh statistics");
        query = {D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2*timedArms, 0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&timestamps)), "timestamps");
        const D3D12_DESCRIPTOR_HEAP_DESC rtv{D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
        ok(device->CreateDescriptorHeap(&rtv, IID_PPV_ARGS(&rtvs)), "RTV heap");
        target = create(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, side, side,
                        DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        device->CreateRenderTargetView(target.Get(), nullptr, rtvs->GetCPUDescriptorHandleForHeapStart());
        constexpr auto buffer = D3D12_RESOURCE_DIMENSION_BUFFER;
        readback = create(D3D12_HEAP_TYPE_READBACK, buffer, endAt, 1, DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_COPY_DEST);
        audit = create(D3D12_HEAP_TYPE_DEFAULT, buffer, logBytes, 1, DXGI_FORMAT_UNKNOWN,
                       D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        clearAudit = create(D3D12_HEAP_TYPE_UPLOAD, buffer, logBytes, 1, DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_GENERIC_READ);
        void* sentinel = nullptr;
        const D3D12_RANGE none{};
        ok(clearAudit->Map(0, &none, &sentinel), "sentinel map");
        std::memset(sentinel, 255, logBytes);
        clearAudit->Unmap(0, nullptr);
        const D3D12_DESCRIPTOR_HEAP_DESC views{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, slots + 1,
                                              D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        step = device->GetDescriptorHandleIncrementSize(views.Type);
        for (const Sample& sample : samples) {
            ok(device->CreateDescriptorHeap(&views, IID_PPV_ARGS(&visible)), "visible heap");
            heaps[sample.index] = visible;
            populate(sample, resident[sample.index]);
        }
        end();
        for (auto& item : resident) item.buffers = {};
    }

    void execute(const Pack& samples, U passes) {
        for (const auto& s : samples) {
            for (U i = timedArms; i < programs; ++i) run(s, 0, 0, false, i);
            for (U j = 0; j < modes; ++j) run(s, j, 0, false);
        }
        require(checkedExports == 16 && verifiedArms == 144, "incomplete preflight");
        std::cout << "preflight=device exports=" << checkedExports << " images=" << verifiedArms
                  << " gpu_hz=" << frequency << " passes=" << passes << "\n";
        for (U pass = 0; pass < passes; ++pass) {
            for (U i = 0; i < cases; ++i) {
                const auto& s = samples[(pass + i) % cases];
                for (U j = 0; j < modes; ++j) run(s, (pass + i + j) % modes, pass, true);
            }
        }
        require(timed == passes * cases * modes * timedArms, "incomplete timing block");
        std::cout << "pass mode=" << (passes ? "measure" : "device") << " verified=" << verifiedArms
                  << " measured=" << timed << " pixels_checked=" << UINT64(verifiedArms + timed)*pixels << "\n";
    }
};

int wmain(int argc, wchar_t** argv) try {
    const std::wstring_view action = argc > 1 ? argv[1] : L"";
    require(argc == 5 && (action == L"--cpu" || action == L"--gpu" || action == L"--measure"),
            "usage: geometry --cpu|--gpu|--measure inputs.bin control.dxil trial.dxil");
    edges();
    const auto samples = parse(checked(argv[2], packDigest));
    const Modules modules{
        checked(argv[3], digests[0]), checked(argv[4], digests[1]),
        Bytes(native32, native32 + sizeof(native32)), Bytes(native128, native128 + sizeof(native128)),
        Bytes(audit32, audit32 + sizeof(audit32)), Bytes(audit128, audit128 + sizeof(audit128))
    };
    preflight(samples, modules);
    if (action == L"--cpu") std::cout << "pass mode=cpu\n";
    else Runner(modules, samples).execute(samples, action == L"--measure" ? 4u : 0u);
    return 0;
} catch (const std::exception& error) {
    std::cerr << "geometry rejected: " << error.what() << "\n";
    return 1;
}
