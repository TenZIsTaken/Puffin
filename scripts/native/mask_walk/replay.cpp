#include "oracle.hpp"
#include <cstdlib>
#include <string_view>
#include "cs00.hpp"
#include "cs01.hpp"
#include "cs10.hpp"
#include "cs11.hpp"
#include "cs20.hpp"
#include "cs21.hpp"

extern "C" {
__declspec(dllexport) extern const UINT D3D12SDKVersion = 620;
__declspec(dllexport) extern const char* D3D12SDKPath = ".\\D3D12\\";
}

namespace mask_walk {
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS;
using Query = ComPtr<ID3D12QueryHeap>;
using List = ID3D12GraphicsCommandList;
using T = UINT64;
constexpr auto dst = D3D12_RESOURCE_STATE_COPY_DEST, src = D3D12_RESOURCE_STATE_COPY_SOURCE;
constexpr auto uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
constexpr auto srv = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
constexpr auto stamp = D3D12_QUERY_TYPE_TIMESTAMP;
constexpr auto stats = D3D12_QUERY_TYPE_PIPELINE_STATISTICS;
constexpr auto views = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
constexpr U phaseBatch = 32, phaseSlots = 4, phaseWords = phaseBatch * summarySize;
constexpr U resultWords = arms * std::max(traceSize, summarySize * batch);
constexpr U capacity = std::max(phaseWords, resultWords);
constexpr const char* orders[] = {"ABC", "CBA", "BCA", "ACB", "CAB", "BAC"};
constexpr std::span<const unsigned char> code[arms][2] = {{cs00, cs01}, {cs10, cs11}, {cs20, cs21}};
constexpr auto coreHash = "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0";

static std::filesystem::path location(HMODULE mod) {
    wchar_t path[4096]{};
    const DWORD length = GetModuleFileNameW(mod, path, 4096);
    require(length && length < 4096, "module path");
    return std::filesystem::canonical(path);
}
static T qpc() {
    LARGE_INTEGER value{};
    require(QueryPerformanceCounter(&value) && value.QuadPart > 0, "QPC");
    return T(value.QuadPart);
}
[[noreturn]] static void pending(const std::exception& e) {
    // An exception after submission must not unwind live resources.
    std::cerr << "mask_walk pending queue failure: " << e.what() << std::endl;
    std::_Exit(2);
}
template<class Value>
static std::vector<Value> download(const Resource& data, U n) {
    D3D12_RANGE range{0, n * sizeof(Value)}, none{};
    require(range.End <= data->GetDesc().Width, "readback size");
    std::vector<Value> got(n);
    void* address = nullptr;
    ok(data->Map(0, &range, &address), "readback map");
    std::memcpy(got.data(), address, range.End);
    data->Unmap(0, &none);
    return got;
}

struct Device : Context {
    ComPtr<ID3D12RootSignature> roots[arms];
    ComPtr<ID3D12PipelineState> programs[arms][2];
    Heap descriptors;
    Resource records, directory, mapping, output, initial, readback, receipts;
    std::array<Resource, phaseSlots> phaseOutput;
    std::array<Resource, 3> masks;
    Query clockHeap, statsHeap;
    U step = 0;
    T qpf = 0, last = 0;

    Device(const Inputs& data, const std::filesystem::path& approved, bool sustained) {
        const auto core = GetModuleHandleW(L"D3D12Core.dll");
        require(core && location(core) == approved, "unexpected D3D12Core module");
        D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
        D3D12_FEATURE_DATA_ROOT_SIGNATURE version{D3D_ROOT_SIGNATURE_VERSION_1_1};
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)), "options");
        ok(device->CheckFeatureSupport(D3D12_FEATURE_ROOT_SIGNATURE, &version, sizeof(version)), "roots");
        ok(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)), "model");
        require(options.ResourceBindingTier == D3D12_RESOURCE_BINDING_TIER_3 &&
                version.HighestVersion >= D3D_ROOT_SIGNATURE_VERSION_1_1 &&
                model.HighestShaderModel >= D3D_SHADER_MODEL_6_6, "SM 6.6 binding requirements");
        LARGE_INTEGER rate{};
        require(QueryPerformanceFrequency(&rate) && rate.QuadPart > 0 && hz <= 100000000000ull, "clocks");
        qpf = T(rate.QuadPart);
        std::cout << "agility=620 core_sha256=" << coreHash << " qpc_hz=" << qpf << "\n";
        for (U arm = 0; arm < arms; ++arm) makePipeline(arm);
        clockHeap = queries(D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2 * arms);
        statsHeap = queries(D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, arms);
        receipts = buffer(arms * sizeof(Stats), D3D12_HEAP_TYPE_READBACK, dst);
        readback = buffer(capacity * sizeof(U), D3D12_HEAP_TYPE_READBACK, dst);
        initial = upload(bytes(Words(capacity, poison)));
        output = makeOutput();
        if (sustained) {
            for (auto& image : phaseOutput) {
                image = makeOutput();
                list->CopyBufferRegion(image.Get(), 0, initial.Get(), 0, phaseWords * sizeof(U));
                transition(image.Get(), dst, uav);
            }
        }
        descriptors = heap(views, jobs * 8);
        step = device->GetDescriptorHandleIncrementSize(views);

        std::vector<Resource> keep;
        auto copy = [&](const Words& w, D3D12_RESOURCE_STATES finalState) {
            const auto blob = bytes(w);
            keep.push_back(upload(blob));
            auto resource = buffer(blob.size(), D3D12_HEAP_TYPE_DEFAULT, dst);
            list->CopyBufferRegion(resource.Get(), 0, keep.back().Get(), 0, blob.size());
            transition(resource.Get(), dst, finalState);
            return resource;
        };
        records = copy(data.records, srv);
        directory = copy(data.directory, srv);
        mapping = copy(data.mapping, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        for (U domain = 0; domain < 3; ++domain) {
            D3D12_RESOURCE_DESC desc{};
            desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
            desc.Width = desc.Height = side;
            desc.DepthOrArraySize = static_cast<UINT16>(depth);
            desc.MipLevels = 1;
            desc.SampleDesc.Count = 1;
            desc.Format = DXGI_FORMAT_R32G32B32A32_UINT;
            masks[domain] = make(D3D12_HEAP_TYPE_DEFAULT, desc, dst);
            D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
            UINT rows = 0;
            T width = 0, total = 0;
            device->GetCopyableFootprints(&desc, 0, 1, 0, &footprint, &rows, &width, &total);
            const auto blob = bytes(data.masks[domain]);
            require(!footprint.Offset && width == side * 16 && rows == side &&
                    footprint.Footprint.RowPitch == width && footprint.Footprint.Depth == depth &&
                    total == blob.size(), "mask texture footprint");
            keep.push_back(upload(blob));
            auto from = linear(keep.back().Get(), footprint);
            auto to = texel(masks[domain].Get());
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
            transition(masks[domain].Get(), dst, srv);
        }
        for (U n = 0; n < jobs; ++n) {
            const Job j(n);
            auto cpu = [&](U k) -> D3D12_CPU_DESCRIPTOR_HANDLE {
                return {descriptors->GetCPUDescriptorHandleForHeapStart().ptr + SIZE_T(j.slot(k)) * step};
            };
            auto raw = [&](const Resource& b, U k, U first, U size) {
                D3D12_SHADER_RESOURCE_VIEW_DESC v{};
                v.Format = DXGI_FORMAT_R32_TYPELESS;
                v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
                v.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
                v.Buffer.FirstElement = size ? first : 0;
                v.Buffer.NumElements = size ? size : 1u;
                v.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
                device->CreateShaderResourceView(size ? b.Get() : nullptr, &v, cpu(k));
            };
            raw(records, 0, j.rStart, j.rCount);
            raw(directory, 1, j.dStart, j.dCount);
            D3D12_SHADER_RESOURCE_VIEW_DESC v{};
            v.Format = DXGI_FORMAT_R32G32B32A32_UINT;
            v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
            v.Texture3D.MipLevels = 1;
            device->CreateShaderResourceView(n == 22 ? nullptr : masks[j.domain].Get(), &v, cpu(2));
        }
        done();
    }

    Resource makeOutput() {
        auto desc = initial->GetDesc();
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        return make(D3D12_HEAP_TYPE_DEFAULT, desc, dst);
    }
    Query queries(D3D12_QUERY_HEAP_TYPE type, U count) {
        Query q;
        const D3D12_QUERY_HEAP_DESC desc{type, count, 0};
        ok(device->CreateQueryHeap(&desc, IID_PPV_ARGS(&q)), "query heap");
        return q;
    }
    void makePipeline(U arm) {
        D3D12_ROOT_PARAMETER1 p[6]{};
        p[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        p[0].Constants = {0, 0, arm == 2 ? 4u : 24u};
        p[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
        p[1].Descriptor = {128, 1, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC};
        p[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        p[2].Descriptor = {0, 1, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE};
        D3D12_DESCRIPTOR_RANGE1 ranges[3]{};
        const U tables = arm == 0 ? 0u : arm == 1 ? 2u : 3u;
        for (U i = 0; i < tables; ++i) {
            auto flags = D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE;
            if (i < 2) flags |= D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS;
            ranges[i] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, i == 2 ? 8u : i, 2, flags, 0};
            p[3+i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            p[3+i].DescriptorTable = {1, &ranges[i]};
        }
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
        desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
        desc.Desc_1_1 = {3 + tables, p, 0, nullptr, arm == 2 ? D3D12_ROOT_SIGNATURE_FLAG_NONE :
                                                    D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
        ComPtr<ID3DBlob> blob, errors;
        const auto hr = D3D12SerializeVersionedRootSignature(&desc, &blob, &errors);
        if (FAILED(hr) && errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
        ok(hr, "root layout");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                       IID_PPV_ARGS(&roots[arm])), "root signature");
        for (U trace = 0; trace < 2; ++trace) {
            const auto shader = code[arm][trace];
            D3D12_COMPUTE_PIPELINE_STATE_DESC pipeline{};
            pipeline.pRootSignature = roots[arm].Get();
            pipeline.CS = {shader.data(), shader.size()};
            ok(device->CreateComputePipelineState(&pipeline, IID_PPV_ARGS(&programs[arm][trace])), "compute PSO");
        }
    }

    void runJobs(List* cmd, ID3D12Resource* target, U arm, U first, U count, U startWord) {
        cmd->SetComputeRootSignature(roots[arm].Get());
        cmd->SetPipelineState(programs[arm][first < firstTimed].Get());
        for (U i = 0; i < count; ++i) {
            const Job j(first + i % batch);
            const auto args = j.args(arm);
            cmd->SetComputeRoot32BitConstants(0, arm == 2 ? 4u : 24u, args.data(), 0);
            cmd->SetComputeRootConstantBufferView(1, mapping->GetGPUVirtualAddress() + j.table() * sizeof(U));
            cmd->SetComputeRootUnorderedAccessView(2,
                target->GetGPUVirtualAddress() + (startWord + i * j.words() + guard) * sizeof(U));
            if (arm != 0) {
                const T base = descriptors->GetGPUDescriptorHandleForHeapStart().ptr;
                for (U n = 0; n <= arm; ++n) {
                    cmd->SetComputeRootDescriptorTable(3+n, {base + T(j.slot(n)) * step});
                }
            }
            cmd->Dispatch(j.domain ? side : traceGroups, j.domain ? side : 1u, 1);
        }
    }

    void wait(T value) {
        if (fence->GetCompletedValue() < value) {
            ok(fence->SetEventOnCompletion(value, event.get()), "completion");
            require(WaitForSingleObject(event.get(), 30000) == WAIT_OBJECT_0, "fence timeout");
        }
        const T reached = fence->GetCompletedValue();
        require(reached >= value && reached <= sent, "fence mismatch");
    }
    std::array<T, 2> done() {
        ok(list->Close(), "close");
        try {
            ID3D12CommandList* submit[] = {list.Get()};
            const T issue = qpc();
            queue->ExecuteCommandLists(1, submit);
            ok(queue->Signal(fence.Get(), ++sent), "signal");
            wait(sent);
            const T observed = qpc();
            ok(device->GetDeviceRemovedReason(), "removed");
            ok(allocator->Reset(), "allocator reset");
            ok(list->Reset(allocator.Get(), nullptr), "list reset");
            return {issue, observed};
        } catch (const std::exception& e) { pending(e); }
    }

    void checkOutput(const Traces& answers, U first, U count, U runs) {
        const U stride = Job(first).words();
        const auto got = download<U>(readback, stride * count * runs);
        for (U row = 0; row < runs * count; ++row) {
            const auto& expected = answers.at(first + (row % count) % batch);
            require(stride == expected.size(), "result shape");
            for (U w = 0; w < stride; ++w) {
                const U observed = got[row * stride + w];
                if (observed != expected[w]) {
                    std::cerr << "case=" << first << " run=" << row / count << " row=" << row
                              << " word=" << w << " expected=" << expected[w] << " seen=" << observed << "\n";
                    throw std::runtime_error("wrong readback");
                }
            }
        }
    }

    U sample(const Traces& answers, U first, std::string_view order, bool measure = false,
             U index = 0, U block = 0, U domain = 0, bool control = false) {
        const U count = measure ? batch : 1;
        const Job j(first);
        const U per = count * j.words(), total = arms * per;
        require(total <= resultWords && first + count <= jobs && order.size() == arms, "sample range");
        const std::string_view actual = control ? "AAA" : order;
        const T begin = qpc();
        ID3D12DescriptorHeap* active[] = {descriptors.Get()};
        list->SetDescriptorHeaps(1, active);
        list->CopyBufferRegion(output.Get(), 0, initial.Get(), 0, total * sizeof(U));
        transition(output.Get(), dst, uav);
        for (U i = 0; i < arms; ++i) {
            const U arm = U(actual[i] - 'A');
            require(arm < arms, "unknown arm");
            if (measure) list->EndQuery(clockHeap.Get(), stamp, i * 2);
            else list->BeginQuery(statsHeap.Get(), stats, i);
            runJobs(list.Get(), output.Get(), arm, first, count, per * i);
            if (!measure) list->EndQuery(statsHeap.Get(), stats, i);
            transition(output.Get(), uav, src);
            if (measure) list->EndQuery(clockHeap.Get(), stamp, i * 2 + 1);
            const T offset = i * per * sizeof(U);
            list->CopyBufferRegion(readback.Get(), offset, output.Get(), offset, per * sizeof(U));
            transition(output.Get(), src, i + 1 == arms ? dst : uav);
        }
        if (measure) list->ResolveQueryData(clockHeap.Get(), stamp, 0, 2 * arms, receipts.Get(), 0);
        else list->ResolveQueryData(statsHeap.Get(), stats, 0, arms, receipts.Get(), 0);
        const auto [issue, observed] = done();
        require(begin < issue && issue < observed, "CPU timeline");
        checkOutput(answers, first, count, arms);
        if (measure) {
            const auto ticks = download<T>(receipts, 2 * arms);
            for (U i = 0; i < arms; ++i) {
                require(ticks[2*i] >= last && ticks[2*i+1] > ticks[2*i], "GPU timeline");
                last = ticks[2*i+1];
            }
            std::cout << "sample=" << index << " block=" << block << " domain=" << domain
                      << " control=" << control << " order=" << order << " actual=" << actual
                      << " fence=" << sent << " ticks=";
            for (U i = 0; i < ticks.size(); ++i) std::cout << (i ? "," : "") << ticks[i];
            std::cout << " qpc=" << begin << "," << issue << "," << observed
                      << " verified_words=" << total << "\n";
        } else {
            for (const auto& s : download<Stats>(receipts, arms)) {
                require(s.CSInvocations == j.groupCount() * lanes && !s.VSInvocations &&
                        !s.PSInvocations && !s.IAPrimitives && !s.IAVertices, "unexpected work");
            }
            std::cout << "checked=" << first << " order=" << order << " fence=" << sent
                      << " invocations=" << j.groupCount() * lanes << " verified_words=" << total
                      << " sha256=" << digest(bytes(answers[first])) << "\n";
        }
        return total;
    }
    void phase(const Traces& answers, U arm);
};

struct Calibration {
    T before{}, gpu{}, cpu{}, after{};
    explicit Calibration(ID3D12CommandQueue* queue) {
        before = qpc();
        ok(queue->GetClockCalibration(&gpu, &cpu), "clock calibration");
        after = qpc();
        require(after >= before && gpu && cpu, "bad clock calibration");
    }
    void log(const char* which) const {
        std::cout << "calibration which=" << which << " qpc_before=" << before
                  << " gpu=" << gpu << " cpu=" << cpu << " qpc_after=" << after << "\n";
    }
};

void Device::phase(const Traces& answers, U arm) {
    // Each slot owns a closed list, output, timestamps and readback. A slot
    // is resubmitted only after its own fence. No resource update, output
    // transfer, profiling query other than timestamps, or printing in flight.
    struct Slot {
        ComPtr<ID3D12CommandAllocator> alloc;
        ComPtr<List> cmd;
        Query timer;
        Resource times;
    };
    struct Interval { T value, submit, observed, begin, end; };
    std::array<Slot, phaseSlots> ring;
    constexpr U dense = firstTimed + batch;
    for (U i = 0; i < phaseSlots; ++i) {
        auto& slot = ring[i];
        ok(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&slot.alloc)),
           "ring allocator");
        ok(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, slot.alloc.Get(), nullptr,
                                     IID_PPV_ARGS(&slot.cmd)), "ring list");
        slot.timer = queries(D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2);
        slot.times = buffer(2 * sizeof(T), D3D12_HEAP_TYPE_READBACK, dst);
        ID3D12DescriptorHeap* active[] = {descriptors.Get()};
        slot.cmd->SetDescriptorHeaps(1, active);
        slot.cmd->EndQuery(slot.timer.Get(), stamp, 0);
        runJobs(slot.cmd.Get(), phaseOutput[i].Get(), arm, dense, phaseBatch, 0);
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
        barrier.UAV.pResource = phaseOutput[i].Get();
        slot.cmd->ResourceBarrier(1, &barrier);
        slot.cmd->EndQuery(slot.timer.Get(), stamp, 1);
        slot.cmd->ResolveQueryData(slot.timer.Get(), stamp, 0, 2, slot.times.Get(), 0);
        ok(slot.cmd->Close(), "close ring list");
    }
    const char name = char('A' + arm);
    // The cooperative arm can retire more than 32,768 lists in 2.2 s.
    // Keep the same ring, work per list, duration and retirement checks.
    std::vector<Interval> samples(131072);
    const T target = (hz * 2200 + 999) / 1000;
    U issued = 0, retired = 0;
    T busy = 0;
    std::cout << "phase_begin arm=" << name << " domain=1 slots=" << phaseSlots
              << " dispatches_per_list=" << phaseBatch << " groups=" << groups
              << " target_ms=2200\n" << std::flush;
    const Calibration before(queue.Get());
    try {
        do {
            while (busy < target && issued - retired < phaseSlots) {
                require(issued < samples.size(), "phase submission cap");
                auto& sample = samples[issued];
                ID3D12CommandList* lists[] = {ring[issued % phaseSlots].cmd.Get()};
                sample.submit = qpc();
                require(sample.submit - before.after < 20 * qpf, "phase timeout");
                queue->ExecuteCommandLists(1, lists);
                sample.value = ++sent;
                ok(queue->Signal(fence.Get(), sample.value), "ring signal");
                ++issued;
            }
            const auto& slot = ring[retired % phaseSlots];
            auto& sample = samples[retired];
            wait(sample.value);
            sample.observed = qpc();
            auto ticks = download<T>(slot.times, 2);
            sample.begin = ticks[0];
            sample.end = ticks[1];
            require(sample.begin >= last && sample.end > sample.begin &&
                    sample.submit < sample.observed, "phase timestamps");
            last = sample.end;
            busy += sample.end - sample.begin;
            ++retired;
        } while (issued != retired || busy < target);
    } catch (const std::exception& e) { pending(e); }
    const Calibration after(queue.Get());
    ok(device->GetDeviceRemovedReason(), "phase device");
    require(after.gpu > before.gpu && after.cpu > before.cpu && busy >= target &&
            issued == retired && issued >= phaseSlots, "short or unretired phase");
    const auto& finish = samples[issued - 1];
    for (const auto& image : phaseOutput) {
        transition(image.Get(), uav, src);
        list->CopyBufferRegion(readback.Get(), 0, image.Get(), 0, phaseWords * sizeof(U));
        done();
        checkOutput(answers, dense, phaseBatch, 1);
    }
    before.log("before");
    after.log("after");
    for (U i = 0; i < issued; ++i) {
        const auto& v = samples[i];
        std::cout << "interval=" << i << " arm=" << name << " slot=" << i % phaseSlots
                  << " fence=" << v.value << " submit_qpc=" << v.submit << " observed_qpc=" << v.observed
                  << " gpu_start=" << v.begin << " gpu_end=" << v.end << "\n";
    }
    std::cout << "phase_complete=1 arm=" << name << " submits=" << issued
              << " dispatches=" << issued * phaseBatch << " qpc_start=" << samples.front().submit
              << " qpc_end=" << finish.observed << " gpu_start=" << samples.front().begin
              << " gpu_end=" << finish.end << " gpu_busy=" << busy
              << " verified_words=" << phaseWords * phaseSlots << "\n";
}

void run(std::wstring_view action, U phaseArm) {
    for (U arm = 0; arm < arms; ++arm)
        for (U trace = 0; trace < 2; ++trace)
            std::cout << "shader=cs" << arm << trace << " sha256=" << digest(code[arm][trace]) << "\n";
    const Inputs data;
    const auto answers = preflight(data);
    if (action == L"--cpu") return;
    const auto core = location(nullptr).parent_path() / L"D3D12" / L"D3D12Core.dll";
    require(std::filesystem::canonical(core) == core && digest(read(core, 8u << 20)) == coreHash,
            "unapproved D3D12Core.dll");
    Device trial(data, core, action == L"--phase");
    T checked = 0;
    for (U i = 0; i < jobs; ++i) checked += trial.sample(answers, i, orders[i % 6]);
    std::cout << "preflight_words=" << checked << " complete=1\n" << std::flush;
    if (action == L"--verify") return;
    if (action == L"--phase") {
        trial.phase(answers, phaseArm);
        return;
    }
    U index = 0;
    T words = 0;
    for (U block = 0; block < 12; ++block) {
        for (U d = 0; d < 2; ++d) {
            const U domain = d ^ (block & 1u);
            const auto order = orders[(block + 3 * domain) % 6];
            for (U k = 0; k < 2; ++k) {
                const bool control = (k ^ (block / 6) ^ domain) != 0;
                words += trial.sample(answers, firstTimed + batch * domain, order,
                                      true, index++, block, domain, control);
            }
        }
    }
    std::cout << "timed_words=" << words << " blocks=48 dispatches=576 complete=1\n";
}
} // namespace mask_walk

int wmain(int argc, wchar_t** argv) try {
    using namespace mask_walk;
    const std::wstring_view action = argc > 1 ? argv[1] : L"";
    const std::wstring_view label = argc == 3 ? argv[2] : L"";
    require((argc == 2 && (action == L"--cpu" || action == L"--verify" || action == L"--measure"))
            || (action == L"--phase" && label.size() == 1 && label[0] >= L'A' && label[0] <= L'C'),
            "usage: replay --cpu | --verify | --measure | --phase A|B|C");
    run(action, label.empty() ? 0u : U(label[0] - L'A'));
    return 0;
} catch (const std::exception& e) {
    std::cerr << "mask_walk error " << e.what() << "\n";
    return 1;
}
