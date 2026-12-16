// Compile only this file. The existing standalone experiment owns the
// canonical pack, resources, SRV recipes, A/C/D pipelines, CPU and GPU
// binding checks, mutation controls and exact-image verifier. Keep its two
// entry points in a private namespace. Include SDK/STL headers globally.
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
namespace standalone {
#include "../standalone/compare.cpp"
}

namespace direct {
using namespace standalone;
constexpr const char* bundleHash = "021e3cfb92a1ee65b73f7962cdf96b3cd9b61be1d8fd32b8124c3568aa2e803b";
constexpr U32 slots = 23, ring = 8, beginSlot = negative + slots;
constexpr U32 packedShift = 4u | (12u << 8) | (8u << 16);
constexpr U32 shapes[slots] = {11,11,11,2,2,2,7,4,2,2,1,4,2,4,2,4,4,10,2,1,10,1,2};
constexpr U32 shapeOfKind[] = {0,11,10,1,2,7,4};
constexpr auto viewType = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
static_assert(beginSlot == 72 && beginSlot + slots * ring <= heapSlot && count == slots + 3);

using Sources = std::array<D3D12_CPU_DESCRIPTOR_HANDLE, count>;
using Gather = std::array<D3D12_CPU_DESCRIPTOR_HANDLE, slots>;

// Sources are owned by this one immutable fixture. Zero means never
// published. Never copy from a shader-visible heap. For the challenge
// only, the scene input is replaced by the original compatible blur view.
bool gather(const Payload& words, const Sources& sources, bool challenge, Gather& result) {
    if (!valid(words,challenge)) return false;
    for (U32 t=0; t<slots; ++t) {
        const U32 i = words[t];
        if (i < 3 || i >= count || !sources[i].ptr ||
            kinds[i] >= std::size(shapeOfKind) || shapeOfKind[kinds[i]] != shapes[t]) return false;
        result[t] = sources[i];
    }
    return true;
}

bool accepts(const Pack& pack, U32 bias) {
    if (bias >> 24) return false;
    constexpr U32 ends[] = {4,1524,56};
    for (U32 i=0; i<3; ++i) {
        const auto amount = (bias >> (8*i)) & 255;
        if (amount > 12 || amount % 4 || amount != shifts[3+i] ||
            amount+ends[i] > pack.payload[3+i].size()) return false;
    }
    return true;
}

struct Inputs : Fixture {
    Bytes bundle;
    explicit Inputs(const std::filesystem::path& path) : Fixture(path),
        bundle(readSidecar(path.parent_path()/"bundle.dxil",15984)) {
        require(hex(digest(bundle)) == bundleHash, "unreviewed direct pixel shader");
        require(accepts(pack,packedShift), "raw offset bounds");
        for (U32 i=0; i<32; ++i)
            require(!accepts(pack,packedShift ^ (1u << i)), "wrong packed offset accepted");

        // Exercise the actual gather without touching any native API.
        Sources fake{};
        for (U32 i=3; i<count; ++i) fake[i].ptr = size_t(257)*i;
        Gather h{};
        require(gather(good,fake,false,h),"missing nominal descriptors");
        for (U32 i=0; i<slots; ++i) {
            require(h[i].ptr == fake[3+i].ptr, "nominal range order");
            Gather rejected{};
            auto absent = fake;
            absent[3+i] = {};
            require(!gather(good,absent,false,rejected), "accepted missing descriptor");
            auto mutated = good;
            mutated[i] = good[(i+1)%slots];
            require(!gather(mutated,fake,false,rejected), "accepted mutated descriptor");
        }
        require(gather(bad,fake,true,h) && h[3].ptr == fake[8].ptr &&
            !gather(bad,fake,false,h), "wrong negative control");
    }
};

struct Staged {
    D3D12_GPU_DESCRIPTOR_HANDLE start{};
    U32 bias{};
};

struct Stamp {
    char label;
    U32 batch, position, destination;
    U64 retire, start, resolved, copied;
};

U64 qpc() {
    LARGE_INTEGER x{};
    require(QueryPerformanceCounter(&x) && x.QuadPart > 0, "CPU clock");
    return U64(x.QuadPart);
}

bool usesBundle(char label) {
    return label == 'B' || label == 'F' || (label >= 'I' && label <= 'L');
}

struct Trial : Comparison {
    ComPtr<ID3D12RootSignature> bundleRoot;
    ComPtr<ID3D12PipelineState> bundlePipeline;
    ComPtr<ID3D12DescriptorHeap> sourceHeap;
    Sources sources{};
    U64 retired[ring]{}, qpcHz = 0;
    U32 batches = 0;
    std::vector<Stamp> stamps;

    explicit Trial(const Inputs& files) : Comparison(files) {
        LARGE_INTEGER frequency{};
        require(QueryPerformanceFrequency(&frequency) && frequency.QuadPart > 0, "QPC frequency");
        qpcHz = U64(frequency.QuadPart);
        stamps.reserve(64);
        require(views->GetDesc().NumDescriptors > heapSlot && step, "destination bounds");

        // Replay::srv emits its descriptor into the current views heap.
        // Replay initialization has submitted and completed. Temporarily
        // direct that same writer to a private, non-visible heap. No copy
        // from GPU descriptors or CPU access to resource bytes is involved.
        const D3D12_DESCRIPTOR_HEAP_DESC cpu{viewType,count,D3D12_DESCRIPTOR_HEAP_FLAG_NONE,0};
        ok(device->CreateDescriptorHeap(&cpu,IID_PPV_ARGS(&sourceHeap)), "CPU descriptor heap");
        views.Swap(sourceHeap);
        for (U32 i=3; i<count; ++i) {
            srv(i,i,0); // keep unrebased raw offsets on the same three allocations
            auto h = views->GetCPUDescriptorHandleForHeapStart();
            h.ptr += size_t(i)*step;
            sources[i] = h;
        }
        views.Swap(sourceHeap);
        require(sourceHeap->GetDesc().Flags == D3D12_DESCRIPTOR_HEAP_FLAG_NONE &&
            views->GetDesc().Flags == D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, "descriptor visibility");
        buildBundle(files.bundle);
    }

    void buildBundle(Span program) {
        D3D12_ROOT_PARAMETER params[5]{};
        const D3D12_DESCRIPTOR_RANGE range{D3D12_DESCRIPTOR_RANGE_TYPE_SRV,slots,0,2,0};
        for (auto& param : params) param.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[0].DescriptorTable = {1,&range};
        for (U32 i=0; i<3; ++i) {
            params[i+1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
            params[i+1].Descriptor = {128+i,1};
        }
        params[4].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[4].Constants = {131,1,1};
        D3D12_STATIC_SAMPLER_DESC samplers[3]{};
        for (U32 i=0; i<3; ++i) {
            auto& s = samplers[i];
            s.Filter = i ? D3D12_FILTER_MIN_MAG_MIP_LINEAR : D3D12_FILTER_MIN_MAG_MIP_POINT;
            s.AddressU = s.AddressV = s.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            s.MaxAnisotropy = 1;
            s.ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS;
            s.MaxLOD = D3D12_FLOAT32_MAX;
            s.ShaderRegister = i;
            s.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        }
        D3D12_ROOT_SIGNATURE_DESC layout{5,params,3,samplers,D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> code, errors;
        ok(D3D12SerializeRootSignature(&layout,D3D_ROOT_SIGNATURE_VERSION_1,&code,&errors),"bundle layout");
        ok(device->CreateRootSignature(0,code->GetBufferPointer(),code->GetBufferSize(),
            IID_PPV_ARGS(&bundleRoot)), "bundle root");
        D3D12_GRAPHICS_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = bundleRoot.Get();
        desc.VS = {p.shaders[0].data(),p.shaders[0].size()};
        desc.PS = {program.data(),program.size()};
        desc.SampleMask = UINT_MAX;
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        desc.RasterizerState.DepthClipEnable = TRUE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = rgba;
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        desc.SampleDesc.Count = 1;
        ok(device->CreateGraphicsPipelineState(&desc,IID_PPV_ARGS(&bundlePipeline)), "bundle pipeline");
    }

    Staged stage(char label, U32 position) {
        // One fresh range per B draw. submit() only returns after the
        // preceding fence. Reject any premature reuse even within a list.
        const U32 index = U32(stamps.size() % ring);
        require(fence->GetCompletedValue() == serial && retired[index] <= serial, "live descriptor range");
        const U64 start = qpc();
        const U32 offset = beginSlot + index*slots;
        Gather src{};
        const auto& words = label == 'F' ? f.bad : f.good;
        require(gather(words,sources,label == 'F',src), "unpublished or wrong descriptor");
        const U32 bias = shifts[words[0]] | (shifts[words[1]] << 8) | (shifts[words[2]] << 16);
        require(accepts(p,bias), "unverified shift word");
        auto dstCpu = views->GetCPUDescriptorHandleForHeapStart();
        auto dstGpu = views->GetGPUDescriptorHandleForHeapStart();
        dstCpu.ptr += size_t(offset)*step;
        dstGpu.ptr += U64(offset)*step;
        require(dstCpu.ptr && dstGpu.ptr && offset+slots <= heapSlot, "destination range");
        const U64 resolved = qpc();
        // A null source-size array denotes 23 singleton input ranges.
        device->CopyDescriptors(1,&dstCpu,&slots,slots,src.data(),nullptr,viewType);
        const U64 copied = qpc();
        require(start <= resolved && resolved <= copied, "negative preparation time");
        retired[index] = serial+1;
        stamps.push_back({label,batches,position,offset,serial+1,start,resolved,copied});
        return {dstGpu,bias};
    }

    void bindDraw(char label, const Staged& prepared) {
        if (!usesBundle(label)) {
            Comparison::issue(label);
            return;
        }
        require(prepared.start.ptr && prepared.bias == packedShift, "unprepared direct draw");
        list->SetGraphicsRootSignature(bundleRoot.Get());
        list->SetPipelineState(bundlePipeline.Get());
        list->SetGraphicsRootDescriptorTable(0,prepared.start);
        const U32 edit = label >= 'I' ? U32(label-'I') : UINT_MAX;
        for (U32 i=0; i<3; ++i) {
            const auto& src = edit == i || (edit == 3 && i == 2) ? alteredCb[edit] : inputs[i];
            list->SetGraphicsRootConstantBufferView(i+1,src->GetGPUVirtualAddress());
        }
        list->SetGraphicsRoot32BitConstant(4,prepared.bias,0);
        list->DrawInstanced(3,1,0,0);
    }

    // Keep standalone's clear, draw, readback, waits, timing scope and
    // schedule. Prepare CPU copies before recording the first command.
    Block submitBlock(const std::string& order, bool timed = false) {
        require(order.size() == 4, "order length");
        std::array<Staged,4> ranges{};
        for (U32 pos=0; pos<4; ++pos)
            if (usesBundle(order[pos])) ranges[pos] = stage(order[pos],pos);
        ++batches;
        const auto rtv = targets->GetCPUDescriptorHandleForHeapStart();
        const D3D12_VIEWPORT vp{0,0,float(p.width),float(p.height),0,1};
        const D3D12_RECT rect{0,0,LONG(p.width),LONG(p.height)};
        ID3D12DescriptorHeap* heaps[]{views.Get()};
        list->SetDescriptorHeaps(1,heaps);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->RSSetViewports(1,&vp);
        list->RSSetScissorRects(1,&rect);
        list->OMSetRenderTargets(1,&rtv,FALSE,nullptr);
        for (U32 i=0; i<4; ++i) {
            const float sentinel[4]{-16,-16,-16,-16};
            list->ClearRenderTargetView(rtv,sentinel,0,nullptr);
            if (timed) list->EndQuery(queries.Get(),D3D12_QUERY_TYPE_TIMESTAMP,i*2);
            bindDraw(order[i],ranges[i]);
            if (timed) list->EndQuery(queries.Get(),D3D12_QUERY_TYPE_TIMESTAMP,i*2+1);
            barrier(target,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE);
            auto from = texture(target);
            auto footprint = dst;
            footprint.Offset = blockSize*i;
            auto to = placed(back,footprint);
            list->CopyTextureRegion(&to,0,0,0,&from,nullptr);
            barrier(target,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET);
        }
        if (timed) list->ResolveQueryData(queries.Get(),D3D12_QUERY_TYPE_TIMESTAMP,0,8,times.Get(),0);
        if (timed) before = clock.mhz();
        submit();
        if (timed) after = clock.mhz();
        verifyBlock(order);
        Block ticks{};
        if (timed) {
            void* data = nullptr;
            D3D12_RANGE read{0,sizeof(ticks)}, empty{};
            ok(times->Map(0,&read,&data),"timestamps");
            std::memcpy(ticks.data(),data,sizeof(ticks));
            times->Unmap(0,&empty);
            require(std::is_sorted(ticks.begin(),ticks.end()),"nonmonotonic timestamp");
            for (U32 i=0; i<4; ++i) require(ticks[2*i+1] > ticks[2*i],"empty timing");
        }
        return ticks;
    }

    void validateAll() {
        checkBindings();
        for (const auto* labels : {"ABCD","EFGH","IMJN","KOLP"}) submitBlock(labels);
        ++rounds;
    }

    void compare(U32 blocks) {
        validateAll();
        std::ostringstream rows;
        if (blocks) {
            clock.start(adapter.Get());
            for (const auto* order : orders) submitBlock(order);
            for (U32 b=0; b<blocks; ++b) {
                for (U32 j=0; j<2; ++j) {
                    // Every order occurs before and after the all-A null.
                    const bool active = (b/4+b+j)%2 != 0;
                    const std::string order = orders[b%4];
                    const auto ticks = submitBlock(active ? order : "AAAA",true);
                    DXGI_QUERY_VIDEO_MEMORY_INFO memory{};
                    if (FAILED(adapter->QueryVideoMemoryInfo(0,DXGI_MEMORY_SEGMENT_GROUP_LOCAL,&memory))) memory = {};
                    if (b || j) rows << ",\n";
                    rows << "{\"block\":" << b << ",\"labels\":\"" << order << "\",\"issued\":\""
                         << (active ? order : "AAAA") << "\",\"mhz\":[" << before << ',' << after
                         << "],\"local_used\":" << memory.CurrentUsage << ",\"local_budget\":" << memory.Budget
                         << ",\"timestamps\":[";
                    for (size_t k=0; k<ticks.size(); ++k) rows << (k ? "," : "") << ticks[k];
                    rows << "]}";
                }
            }
            validateAll();
        }
        require(verified == (blocks ? 48+8*blocks : 16), "incomplete comparisons");
        require(stamps.size() == (blocks ? 16 + blocks : 6) && batches * 4 == verified,
            "staging or draw count");
        std::cout << "{\"format\":\"direct-grading-1\",\"synthetic\":true,\"filmic\":" << p.filmic
            << ",\"width\":" << p.width << ",\"height\":" << p.height << ",\"seed\":" << p.seed
            << ",\"frequency_hz\":" << hz << ",\"blocks\":" << blocks << ",\"payload_sha256\":\""
            << hex(p.hash) << "\",\"programs\":[";
        for (U32 i=0; i<5; ++i) std::cout << (i ? "," : "") << '"' << (i == 2 ? bundleHash : programs[i]) << '"';
        std::cout << "],\"output_sha256\":\"" << hex(digest(expected)) << "\",\"controls\":[";
        for (U32 i=0; i<5; ++i) std::cout << (i ? "," : "") << "{\"changed\":" << changed[i]
            << ",\"sha256\":\"" << hex(controlsSeen[i]) << "\"}";
        std::cout << "],\"packet_sha256\":\"" << hex(digest(packetBytes(f.good)))
            << "\",\"raw_shifts\":[4,12,8],\"binding_checks\":" << rounds << ",\"verified_images\":" << verified
            << ",\"exact_match\":true,\"samples\":[" << rows.str() << "]"
            << ",\"shift_word\":" << packedShift << ",\"cpu_hz\":" << qpcHz
            << ",\"staged\":[";
        for (size_t i=0; i<stamps.size(); ++i) {
            const auto& s = stamps[i];
            std::cout << (i ? "," : "") << "{\"batch\":" << s.batch << ",\"position\":"
                << s.position << ",\"label\":\"" << s.label << "\",\"slot\":" << s.destination
                << ",\"retire\":" << s.retire << ",\"qpc\":[" << s.start << ',' << s.resolved
                << ',' << s.copied << "]}";
        }
        std::cout << "]}\n";
    }
};
}

int wmain(int argc, wchar_t** argv) {
    using namespace direct;
    try {
        require(argc == 3 || argc == 4,"expected --check file.fsr or --run file.fsr [blocks]");
        const std::wstring command = argv[1];
        const Inputs f{std::filesystem::path(argv[2])};
        if (command == L"--check" && argc == 3) {
            std::cout << "checked direct synthetic " << hex(f.pack.hash)
                << " 23 slots, immutable gather, raw extents, all 32 shift-bit mutations refused\n";
            return 0;
        }
        require(command == L"--run","device use requires --run");
        U32 blocks = 0;
        if (argc == 4) {
            const std::wstring n = argv[3];
            require(n == L"8" || n == L"16" || n == L"24" || n == L"32","expected 8,16,24 or 32 blocks");
            blocks = U32(std::stoul(n));
        }
        Trial(f).compare(blocks);
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "direct standalone: " << e.what() << '\n';
        return 1;
    }
}
