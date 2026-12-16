// Same 83 synthetic inputs, field-by-field reference and command boundaries
// as mesh_bind. Only the index traversal varies. All three pipelines share
// one fixed-singles root signature and one immutable descriptor heap.
#include "../mesh_bind/oracle.hpp"
#include <cstdio>
#include <cstdlib>
#include <string_view>
#include "ms00.hpp"
#include "ms01.hpp"
#include "ms02.hpp"
#include "ms10.hpp"
#include "ms11.hpp"
#include "ms12.hpp"

namespace packed_cursor {
using namespace mesh_bind;
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS1;
constexpr U preflightWords = traceWords + 2 * padding;
constexpr U resultBytes = preflightWords * sizeof(U) * arms;
constexpr U numDescriptors = jobs * 8;
constexpr auto heaps = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
constexpr auto dst = D3D12_RESOURCE_STATE_COPY_DEST, src = D3D12_RESOURCE_STATE_COPY_SOURCE;
constexpr auto unordered = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
constexpr auto stamp = D3D12_QUERY_TYPE_TIMESTAMP;
constexpr auto stats = D3D12_QUERY_TYPE_PIPELINE_STATISTICS1;
constexpr const char* orders[] = {"ABC", "CBA", "BCA", "ACB", "CAB", "BAC"};
static_assert(arms == 3 && batch == 4 && jobs == 83 && firstTimed == 75);
constexpr std::span<const unsigned char> code[2][arms] = {{ms00, ms01, ms02}, {ms10, ms11, ms12}};
constexpr Triple slots(U n) { return {n * 8 + 1, n * 8 + 4, n * 8 + 7}; }

#ifdef _MSC_VER
#pragma warning(push)
#pragma warning(disable: 4324)
#endif
template<typename T> struct alignas(void*) Part {
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type;
    T value;
};
struct Stream {
    Part<ID3D12RootSignature*> root;
    Part<D3D12_SHADER_BYTECODE> mesh;
    Part<D3D12_DEPTH_STENCIL_DESC> depth;
    Part<D3D12_PRIMITIVE_TOPOLOGY_TYPE> topology;
};
#ifdef _MSC_VER
#pragma warning(pop)
#endif
static_assert(sizeof(void*) == 8 && sizeof(Part<D3D12_PRIMITIVE_TOPOLOGY_TYPE>) == 8);

struct Device : Context {
    ComPtr<ID3D12Device2> device2;
    ComPtr<ID3D12GraphicsCommandList6> graphics;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pso[2][arms];
    ComPtr<ID3D12QueryHeap> counters, timer;
    std::array<Resource, 3> data;
    Resource output, initial, readback, receipts;
    Heap visible;
    U step = 0;
    UINT64 last = 0;

    explicit Device(const Inputs& inputs) {
        ok(device.As(&device2), "device2");
        ok(list.As(&graphics), "list6");
        D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS7 ms{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS9 queries{};
        D3D12_FEATURE_DATA_D3D12_OPTIONS12 incl{};
        D3D12_FEATURE_DATA_ROOT_SIGNATURE version{D3D_ROOT_SIGNATURE_VERSION_1_1};
        D3D12_FEATURE_DATA_SHADER_MODEL model{D3D_SHADER_MODEL_6_6};
        auto check = [&](D3D12_FEATURE feature, auto& x) {
            ok(device->CheckFeatureSupport(feature, &x, sizeof(x)), "features");
        };
        check(D3D12_FEATURE_D3D12_OPTIONS, opts);
        check(D3D12_FEATURE_D3D12_OPTIONS7, ms);
        check(D3D12_FEATURE_D3D12_OPTIONS9, queries);
        check(D3D12_FEATURE_D3D12_OPTIONS12, incl);
        check(D3D12_FEATURE_ROOT_SIGNATURE, version);
        check(D3D12_FEATURE_SHADER_MODEL, model);
        require(opts.ResourceBindingTier == D3D12_RESOURCE_BINDING_TIER_3 &&
                ms.MeshShaderTier >= D3D12_MESH_SHADER_TIER_1 &&
                queries.MeshShaderPipelineStatsSupported &&
                incl.MSPrimitivesPipelineStatisticIncludesCulledPrimitives == D3D12_TRI_STATE_TRUE &&
                version.HighestVersion >= D3D_ROOT_SIGNATURE_VERSION_1_1 &&
                model.HighestShaderModel >= D3D_SHADER_MODEL_6_6, "mesh features");
        LARGE_INTEGER frequency{};
        require(QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "qpc frequency");
        std::cout << "qpc_hz=" << frequency.QuadPart << " controls=matched\n";
        pipelines();
        D3D12_QUERY_HEAP_DESC q{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1, arms, 0};
        ok(device->CreateQueryHeap(&q, IID_PPV_ARGS(&counters)), "statistics");
        q = {D3D12_QUERY_HEAP_TYPE_TIMESTAMP, arms * 2, 0};
        ok(device->CreateQueryHeap(&q, IID_PPV_ARGS(&timer)), "timestamps");
        receipts = buffer(arms * sizeof(Stats), D3D12_HEAP_TYPE_READBACK, dst);
        readback = buffer(resultBytes, D3D12_HEAP_TYPE_READBACK, dst);
        initial = upload(bytes(Words(resultBytes / sizeof(U), sentinel)));
        auto desc = initial->GetDesc();
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        output = make(D3D12_HEAP_TYPE_DEFAULT, desc, dst);
        visible = heap(heaps, numDescriptors);
        step = device->GetDescriptorHandleIncrementSize(heaps);
        std::array<Resource, 3> uploads;
        for (U i = 0; i < 3; ++i) {
            auto blob = bytes(inputs.buffers[i]);
            uploads[i] = upload(blob);
            data[i] = buffer(blob.size(), D3D12_HEAP_TYPE_DEFAULT, dst);
            list->CopyBufferRegion(data[i].Get(), 0, uploads[i].Get(), 0, blob.size());
            transition(data[i].Get(), dst, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        }
        for (U n = 0; n < jobs; ++n) {
            const Job j = makeJob(n);
            for (U i = 0; i < 3; ++i) {
                D3D12_SHADER_RESOURCE_VIEW_DESC v{};
                v.Format = DXGI_FORMAT_R32_TYPELESS;
                v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
                v.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
                v.Buffer.FirstElement = j.sizes[i] ? j.starts[i] : 0;
                v.Buffer.NumElements = j.sizes[i] ? j.sizes[i] : 1;
                v.Buffer.Flags = D3D12_BUFFER_SRV_FLAG_RAW;
                auto h = host(visible, slots(n)[i]);
                device->CreateShaderResourceView(j.sizes[i] ? data[j.order[i]].Get() : nullptr, &v, h);
            }
        }
        done();
    }

    void pipelines() {
        // Root constants plus the result UAV are present in every variant.
        auto params = std::array<D3D12_ROOT_PARAMETER1, 5>{};
        D3D12_DESCRIPTOR_RANGE1 ranges[3]{};
        for (auto& p : params) p.ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].Constants = {0, 0, 8u};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        params[1].Descriptor = {0, 1, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE};
        constexpr U tables = 3;
        for (U i = 0; i < tables; ++i) {
            ranges[i] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1u, i, 2,
                D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS |
                D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, 0};
            params[i + 2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[i + 2].DescriptorTable = {1, &ranges[i]};
        }
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
        desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
        desc.Desc_1_1 = {2 + tables, params.data(), 0, nullptr,
                         D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED};
        ComPtr<ID3DBlob> blob, errors;
        const auto hr = D3D12SerializeVersionedRootSignature(&desc, &blob, &errors);
        if (FAILED(hr) && errors) std::cerr << static_cast<const char*>(errors->GetBufferPointer());
        ok(hr, "serialize root");
        ok(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(),
                                        IID_PPV_ARGS(&root)), "create root");
        D3D12_DEPTH_STENCIL_DESC depth{};
        depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        depth.FrontFace = depth.BackFace = {D3D12_STENCIL_OP_KEEP, D3D12_STENCIL_OP_KEEP,
                                           D3D12_STENCIL_OP_KEEP, D3D12_COMPARISON_FUNC_ALWAYS};
        for (U t = 0; t < 2; ++t) for (U arm = 0; arm < arms; ++arm) {
            auto binary = code[t][arm];
            Stream stream{
                {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.Get()},
                {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, {binary.data(), binary.size()}},
                {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, depth},
                {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE},
            };
            const D3D12_PIPELINE_STATE_STREAM_DESC s{sizeof(stream), &stream};
            ok(device2->CreatePipelineState(&s, IID_PPV_ARGS(&pso[t][arm])), "create MS PSO");
        }
    }

    D3D12_CPU_DESCRIPTOR_HANDLE host(const Heap& h, U id) const {
        return {h->GetCPUDescriptorHandleForHeapStart().ptr + SIZE_T(id) * step};
    }
    D3D12_GPU_DESCRIPTOR_HANDLE gpu(U id) const {
        return {visible->GetGPUDescriptorHandleForHeapStart().ptr + UINT64(id) * step};
    }

    void done() {
        // Do not release referenced buffers if the device cannot retire this list.
        try { finish(); }
        catch (const std::exception& e) {
            std::cerr << "pending list failure " << e.what() << std::endl;
            std::_Exit(2);
        }
    }

    template<class T>
    static std::vector<T> download(const Resource& r, U count) {
        D3D12_RANGE region{0, sizeof(T) * count}, none{};
        require(region.End <= r->GetDesc().Width, "readback size");
        std::vector<T> out(count);
        void* ptr = nullptr;
        ok(r->Map(0, &region, &ptr), "readback");
        std::memcpy(out.data(), ptr, region.End);
        r->Unmap(0, &none);
        return out;
    }

    // Consume each arm's output before starting the next. Bracket the
    // identical UAV-to-copy dependency, with the transfer outside timing.
    U run(const std::array<Words, jobs>& answers, U first, U count, std::string_view order,
          bool control, bool measured, U block = 0) {
        require(order.size() == arms && first + count <= jobs && (count == batch || count == 1),
                "schedule length");
        const Job j = makeJob(first);
        const U span = j.words() * sizeof(U), total = span * count * arms;
        require(total <= resultBytes && span % 16 == 0 && (!measured || first >= firstTimed), "output size");
        ID3D12DescriptorHeap* active[] = {visible.Get()};
        list->SetDescriptorHeaps(1, active);
        const D3D12_VIEWPORT viewport{0, 0, 1, 1, 0, 1};
        const D3D12_RECT rect{0, 0, 1, 1};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->OMSetRenderTargets(0, nullptr, FALSE, nullptr);
        list->CopyBufferRegion(output.Get(), 0, initial.Get(), 0, total);
        transition(output.Get(), dst, unordered);
        for (U pos = 0; pos < arms; ++pos) {
            const U arm = control ? 0 : U(order[pos] - 'A');
            require(arm < arms, "unknown arm");
            if (measured) list->EndQuery(timer.Get(), stamp, 2 * pos);
            list->SetGraphicsRootSignature(root.Get());
            list->SetPipelineState(pso[j.trace][arm].Get());
            if (!measured) list->BeginQuery(counters.Get(), stats, pos);
            for (U i = 0; i < count; ++i) {
                const U n = first + i;
                const auto args = makeJob(n).constants(slots(n));
                list->SetGraphicsRoot32BitConstants(0, 8, args.data(), 0);
                list->SetGraphicsRootUnorderedAccessView(1,
                    output->GetGPUVirtualAddress() + UINT64(pos * count + i) * span);
                for (U k = 0; k < 3; ++k)
                    list->SetGraphicsRootDescriptorTable(2 + k, gpu(slots(n)[k]));
                graphics->DispatchMesh(j.groupCount, 1, 1);
            }
            if (!measured) list->EndQuery(counters.Get(), stats, pos);
            transition(output.Get(), unordered, src);
            if (measured) list->EndQuery(timer.Get(), stamp, 2 * pos + 1);
            const U bytesInArm = count * span;
            const U at = pos * bytesInArm;
            list->CopyBufferRegion(readback.Get(), at, output.Get(), at, bytesInArm);
            transition(output.Get(), src, pos + 1 == arms ? dst : unordered);
        }
        if (measured) list->ResolveQueryData(timer.Get(), stamp, 0, 2 * arms, receipts.Get(), 0);
        else list->ResolveQueryData(counters.Get(), stats, 0, arms, receipts.Get(), 0);
        done();
        const auto got = download<U>(readback, total / sizeof(U));
        for (U pos = 0; pos < arms; ++pos) {
            for (U i = 0; i < count; ++i) {
                const U n = first + i;
                const auto& ref = answers.at(n);
                const auto* start = got.data() + (pos * count + i) * j.words();
                require(ref.size() == j.words(), "mixed dispatch sizes");
                const auto mismatch = std::mismatch(ref.begin(), ref.end(), start);
                if (mismatch.first != ref.end()) {
                    std::cerr << "case=" << n << " slot=" << pos << " word=" << (mismatch.first - ref.begin())
                              << " expected=" << *mismatch.first << " got=" << *mismatch.second << "\n";
                    throw std::runtime_error("output mismatch");
                }
            }
        }
        if (measured) {
            const auto ticks = download<UINT64>(receipts, arms * 2);
            std::cout << "domain=" << j.mode << " block=" << block << " null=" << control
                      << " order=" << order << " arms=" << (control ? "AAA" : order)
                      << " fence=" << sent << " verified_words=" << got.size() << " ticks=";
            for (U p = 0; p < 2 * arms; ++p)
                std::cout << (p ? "," : "") << ticks[p];
            for (U p = 0; p < arms; ++p) {
                require(ticks[2*p] >= last && ticks[2*p+1] > ticks[2*p], "timestamp sequence");
                last = ticks[2*p+1];
            }
            std::cout << "\n";
        } else {
            const auto draws = download<Stats>(receipts, arms);
            for (const auto& s : draws) {
                require(s.MSInvocations == j.groupCount * lanes && s.MSPrimitives == j.groupCount &&
                        s.PSInvocations == 0 && s.ASInvocations == 0 && s.VSInvocations == 0, "mesh statistics");
            }
            std::cout << "checked=" << first << " order=" << order << " fence=" << sent
                      << " invocations=" << draws[0].MSInvocations << " primitives=" << draws[0].MSPrimitives
                      << " verified_words=" << got.size() << " sha256=" << digest(bytes(answers[first])) << "\n";
        }
        return total / sizeof(U);
    }
};

void run(bool gpu, bool measure) {
    std::cout << "packed_cursor=1 baseline=A cursor=B unroll=C\n";
    std::set<std::string> binaries;
    for (U t = 0; t < 2; ++t) for (U i = 0; i < arms; ++i) {
        const auto hash = digest(code[t][i]);
        require(binaries.insert(hash).second, "duplicate program");
        std::cout << "shader=ms" << t << i << " sha256=" << hash << "\n";
    }
    Inputs data;
    const auto answers = preflight(data);
    if (!gpu) return;
    Device trial(data);
    UINT64 checked = 0;
    for (U n = 0; n < jobs; ++n)
        checked += trial.run(answers, n, 1, orders[n % 6], false, false);
    std::cout << "preflight_words=" << checked << " complete=1\n" << std::flush;
    if (!measure) return;
    UINT64 words = 0;
    for (U block = 0; block < 12; ++block) {
        for (U d = 0; d < 2; ++d) {
            const U domain = d ^ (block & 1u);
            const auto order = orders[(block + 3 * domain) % 6];
            for (U k = 0; k < 2; ++k) {
                const bool control = (k ^ (block / 6) ^ domain) != 0;
                words += trial.run(answers, firstTimed + batch * domain, batch, order, control, true, block);
            }
        }
    }
    std::cout << "timed_words=" << words << " blocks=48 draws=576 complete=1\n";
}
} // namespace packed_cursor

int wmain(int argc, wchar_t** argv) try {
    using namespace packed_cursor;
    const std::wstring_view action = argc == 2 ? argv[1] : L"";
    require(action == L"--cpu" || action == L"--gpu" || action == L"--time",
            "usage: replay --cpu | --gpu | --time");
    run(action != L"--cpu", action == L"--time");
    return 0;
} catch (const std::exception& e) {
    std::cerr << "packed_cursor error " << e.what() << "\n";
    return 1;
}
