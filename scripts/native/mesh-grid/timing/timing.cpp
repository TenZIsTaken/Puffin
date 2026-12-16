// Standalone grouped mesh timing. Reuse the independently verified
// geometry loader, root, PSO, resource layout and completion checks.
#include "../geometry/base.hpp"
#include "plan.hpp"

namespace timing {
constexpr U stride = D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT;
constexpr U statsOffset = controls * stride;
constexpr U clocksOffset = statsOffset + controls * U(sizeof(Stats));
constexpr U readSize = clocksOffset + 2 * controls * U(sizeof(UINT64));
static_assert(clocksOffset % 8 == 0 && sizeof(Image) <= D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
constexpr U shortPSO = 0, widePSO = timedArms, groupedPSO = timedArms + 1;
static_assert(groupedPSO < programs);
using History = std::vector<Job>;

static UINT64 qpc() {
    LARGE_INTEGER q{};
    require(QueryPerformanceCounter(&q) != 0 && q.QuadPart > 0, "QPC unavailable");
    return UINT64(q.QuadPart);
}

static History preflight(const Archive& archive, const std::vector<GroupCase>& inputs) {
    const auto pixel = sha(count_pixel, ULONG(sizeof(count_pixel)));
    require(pixel == "af878b04798adeac130900774bf526d34df2706b0982fc564e552ccc14a15c3f", "wrong PS");
    std::cout << "pack=" << packDigest << " original=" << digests[0] << " grouped=" << groupedDigest
              << " pixel=" << pixel << '\n';
    for (U i = 0; i < cases; ++i) {
        require(sha(reinterpret_cast<const unsigned char*>(archive[i].expected.data()), bytes)
                == imageDigests[i % biases], "unverified source plane");
        if (i < biases) center(archive[i]);
    }
    checkGather();
    History history;
    history.reserve(jobs);
    for (U i = 0; i < jobs; ++i) {
        const auto& job = history.emplace_back(i, archive, inputs);
        audit(job);
        for (const auto* oracle : job.proof)
            require(oracle->input == inputs.at(job.bias * 12 + U(job.kind != 0)).input,
                    "unmatched resident inputs");
        std::cout << "job=" << i << " stream=" << workloads[job.kind] << " bias=" << job.bias
                  << " packets=" << packets << " rows=" << job.rows << " changes=" << job.changes
                  << " seed=" << archive[job.bias].nondegenerate << " active=" << job.active
                  << " terminal=" << job.terminalActive << " primitives=" << job.triangles + job.terminal
                  << '\n';
    }
    std::cout << "cpu=pass jobs=" << jobs << " gather_patterns=256 rejected=20 traces="
              << jobs * controls << '\n';
    return history;
}

static void viewport(ID3D12GraphicsCommandList6* dst, U x) {
    const D3D12_VIEWPORT region{float(x), 0, 1, 1, 0, 1};
    dst->RSSetViewports(1, &region);
}

struct Sink {
    ID3D12GraphicsCommandList6* dst;
    ID3D12RootSignature *narrow, *wide;
    ID3D12PipelineState* states[3];
    D3D12_GPU_DESCRIPTOR_HANDLE table;
    void bind(State state) const {
        dst->SetPipelineState(states[state]);
        dst->SetGraphicsRootSignature(state == Narrow ? narrow : wide);
        dst->SetGraphicsRootDescriptorTable(1, table);
    }
    void set(U at, U count, const U* src) const {
        dst->SetGraphicsRoot32BitConstants(0, count, src, at);
    }
    void dispatch(U y) const {
        dst->DispatchMesh(groups, y, 1);
    }
    void terminal() const {
        // No root writes here. Consume restored state while still inside
        // both clocks, on a different pixel from all the measured rows.
        viewport(dst, endPixel);
        dispatch(1);
    }
};

// One inspectable non-inlined recording routine shared by both A controls.
extern "C" __declspec(noinline) void record_grid(Sink* sink, const Job* job, Arm arm) {
    emit(*sink, *job, arm);
}

class Runner final : private Base {
    UINT64 gpuHz = 0, cpuHz = 0, lastGpu = 0, lastCpu = 0;
    U verified = 0, timed = 0;
    struct Cpu { UINT64 first{}, last{}; };

    // Base::signature(false) is the unmodified 8-word control. The wide
    // signature differs only in b0 width. Base::pipeline uses its second
    // signature for slots >= timedArms. No geometry audit UAV or shader.
    void wideRoot() {
        constexpr U registers[] = {3, 252, 255};
        D3D12_DESCRIPTOR_RANGE1 ranges[3]{};
        for (U i = 0; i < 3; ++i)
            ranges[i] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, registers[i], 1,
                D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS |
                D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, i};
        D3D12_ROOT_PARAMETER1 params[2]{};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        params[0].Constants = {0, 0, 32};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        params[1].DescriptorTable = {3, ranges};
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
        desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
        desc.Desc_1_1 = {2, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
        ComPtr<ID3DBlob> blob, errors;
        ok(D3D12SerializeVersionedRootSignature(&desc, &blob, &errors), "serialize wide root");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                     IID_PPV_ARGS(&diagnostic)), "wide root");
    }

    void end() {
        ok(list->Close(), "close");
        submitAndWait();
    }

    void copy(U slot) {
        const auto rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
        const auto src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        transition(target.Get(), rt, src);
        D3D12_TEXTURE_COPY_LOCATION from{}, to{};
        from.pResource = target.Get();
        from.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        to.pResource = readback.Get();
        to.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        to.PlacedFootprint.Offset = UINT64(slot) * stride;
        to.PlacedFootprint.Footprint = {DXGI_FORMAT_R32_FLOAT, viewWidth, 1, 1, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT};
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        transition(target.Get(), src, rt);
    }

    void run(const Job& job, U pass, const char* phase, bool measure) {
        ok(allocator->Reset(), "allocator reset");
        ok(list->Reset(allocator.Get(), nullptr), "list reset");
        auto* heap = heaps[job.heap].Get();
        list->SetDescriptorHeaps(1, &heap);
        auto table = heap->GetGPUDescriptorHandleForHeapStart();
        table.ptr += UINT64(step) * rootView;
        Sink sink{list.Get(), root.Get(), diagnostic.Get(),
                  {variants[shortPSO].Get(), variants[widePSO].Get(), variants[groupedPSO].Get()}, table};
        const auto rtv = rtvs->GetCPUDescriptorHandleForHeapStart();
        const D3D12_RECT clip{0, 0, LONG(viewWidth), 1};
        list->RSSetScissorRects(1, &clip);
        const float black[4]{};
        std::array<Cpu, controls> times{};
        for (U i = 0; i < controls; ++i) {
            const Arm arm = order(job.index, pass, i);
            list->ClearRenderTargetView(rtv, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
            sink.bind(Narrow);
            sink.set(0, 8, job.seed->data());
            viewport(list.Get(), startPixel);
            sink.dispatch(1);
            viewport(list.Get(), runPixel);
            if (measure) {
                list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2*i);
                times[i].first = qpc();
            } else list->BeginQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, i);
            record_grid(&sink, &job, arm);
            if (measure) {
                times[i].last = qpc();
                list->EndQuery(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2*i + 1);
            } else list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, i);
            copy(i);
        }
        if (measure)
            list->ResolveQueryData(timestamps.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2 * controls,
                                   readback.Get(), clocksOffset);
        else
            list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, controls,
                                   readback.Get(), statsOffset);
        end();

        std::array<unsigned char, readSize> result{};
        void* map = nullptr;
        const D3D12_RANGE span{0, readSize}, empty{};
        ok(readback->Map(0, &span, &map), "readback map");
        std::memcpy(result.data(), map, result.size());
        readback->Unmap(0, &empty);
        for (U i = 0; i < controls; ++i) {
            const Arm arm = order(job.index, pass, i);
            const Counts cost = job.costs(arm);
            Image actual{};
            std::memcpy(actual.data(), result.data() + stride * i, sizeof(actual));
            std::cout << "phase=" << phase << " sweep=" << pass << " job=" << job.index << " slot=" << i
                      << " arm=" << names[arm] << " calls=" << cost.calls << " setters=" << cost.setters
                      << " words=" << cost.words << " switches=" << cost.switches << " gathered=" << cost.gathered
                      << " groups=" << groups * (job.rows + 1);
            if (actual != job.image) {
                for (U x = 0; x < viewWidth; ++x)
                    if (actual[x] != job.image[x])
                        std::cerr << " pixel=" << x << " expected_bits=" << job.image[x]
                                  << " actual_bits=" << actual[x] << '\n';
                throw std::runtime_error("tiny raster mismatch");
            }
            if (!measure) {
                Stats stat{};
                std::memcpy(&stat, result.data() + statsOffset + sizeof(Stats) * i, sizeof(stat));
                std::cout << " ms=" << stat.MSInvocations << " primitives=" << stat.MSPrimitives
                          << " ps=" << stat.PSInvocations;
                require(stat.MSInvocations == 128 * groups * (job.rows + 1) &&
                        stat.MSPrimitives == job.triangles + job.terminal &&
                        stat.PSInvocations == job.active + job.terminalActive, "pipeline work");
                ++verified;
            } else {
                UINT64 ticks[2]{};
                std::memcpy(ticks, result.data() + clocksOffset + sizeof(ticks) * i, sizeof(ticks));
                const auto cpu = times[i];
                require(lastCpu <= cpu.first && cpu.first && cpu.first < cpu.last &&
                        lastGpu <= ticks[0] && ticks[0] && ticks[0] < ticks[1] &&
                        ticks[1] - ticks[0] < gpuHz && cpu.last - cpu.first < cpuHz,
                        "unresolved, reversed or implausible timestamps");
                lastCpu = cpu.last;
                lastGpu = ticks[1];
                std::cout << " q0=" << cpu.first << " q1=" << cpu.last
                          << " t0=" << ticks[0] << " t1=" << ticks[1];
                ++timed;
            }
            std::cout << " image=exact\n";
        }
    }

public:
    Runner(const Bytes& original, const Bytes& batch, const std::vector<GroupCase>& inputs) {
        adapter();
        signature(false, root);
        wideRoot();
        pipeline(shortPSO, original);
        pipeline(widePSO, original);
        pipeline(groupedPSO, batch);
        D3D12_COMMAND_QUEUE_DESC q{};
        q.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ok(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "queue");
        ok(queue->GetTimestampFrequency(&gpuHz), "GPU clock");
        LARGE_INTEGER frequency{};
        require(gpuHz && QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "clock frequency");
        cpuHz = UINT64(frequency.QuadPart);
        ok(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)), "allocator");
        ok(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "list");
        ok(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "fence");
        D3D12_QUERY_HEAP_DESC query{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, controls, 0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&queries)), "statistics");
        query = {D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2 * controls, 0};
        ok(device->CreateQueryHeap(&query, IID_PPV_ARGS(&timestamps)), "timestamps");
        const D3D12_DESCRIPTOR_HEAP_DESC rtv{D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
        ok(device->CreateDescriptorHeap(&rtv, IID_PPV_ARGS(&rtvs)), "RTV heap");
        target = create(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, viewWidth, 1,
                        DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        device->CreateRenderTargetView(target.Get(), nullptr, rtvs->GetCPUDescriptorHandleForHeapStart());
        readback = create(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_DIMENSION_BUFFER, readSize, 1,
                          DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_STATE_COPY_DEST);
        const D3D12_DESCRIPTOR_HEAP_DESC views{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, slots + 1,
                                              D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        step = device->GetDescriptorHandleIncrementSize(views.Type);
        for (U i = 0; i < cases; ++i) {
            ok(device->CreateDescriptorHeap(&views, IID_PPV_ARGS(&visible)), "visible heap");
            heaps[i] = visible;
            populate(inputs.at((i % biases) * 12 + i / biases), resident[i]);
        }
        end();
        for (auto& item : resident) item.buffers = {};
    }

    void execute(const History& history, bool measure) {
        std::cout << "device=ready gpu_hz=" << gpuHz << " qpc_hz=" << cpuHz
                  << " sweeps=" << (measure ? passes : 0) << '\n';
        for (const auto& job : history) run(job, 0, "before", false);
        require(verified == jobs * controls, "missing preflight");
        if (measure) {
            for (U p = 0; p < passes; ++p)
                for (U i = 0; i < jobs; ++i)
                    run(history.at((p + i) % jobs), p, "measure", true);
        }
        for (const auto& job : history) run(job, controls, "after", false);
        UINT64 lastHz{};
        ok(queue->GetTimestampFrequency(&lastHz), "final frequency");
        require(lastHz == gpuHz && timed == (measure ? passes * jobs * controls : 0) &&
                verified == 2 * jobs * controls, "incomplete or unstable");
        std::cout << "pass mode=" << (measure ? "measure" : "gpu") << " verified=" << verified
                  << " timed=" << timed << " pixels=" << (verified + timed)*viewWidth
                  << " fences=" << signal << '\n';
    }
};
} // namespace timing

int wmain(int argc, wchar_t** argv) try {
    const std::wstring_view mode = argc > 1 ? argv[1] : L"";
    require(argc == 5 && (mode == L"--cpu" || mode == L"--gpu" || mode == L"--measure"),
            "usage: timing --cpu|--gpu|--measure inputs.bin original.dxil grouped.dxil");
    edges();
    const auto archive = parse(checked(argv[2], packDigest));
    const auto original = checked(argv[3], digests[0]);
    const auto batch = checked(argv[4], groupedDigest);
    const auto inputs = groupedCases(archive, sha);
    const auto history = timing::preflight(archive, inputs);
    std::cout.flush();
    if (mode == L"--cpu") std::cout << "pass mode=cpu\n";
    else timing::Runner(original, batch, inputs).execute(history, mode == L"--measure");
    return 0;
} catch (const std::exception& error) {
    std::cerr << "timing rejected: " << error.what() << '\n';
    return 1;
}
