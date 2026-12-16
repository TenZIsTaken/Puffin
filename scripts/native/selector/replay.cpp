// One headless compute experiment. Only the reviewed private shader set.
// No game resources, window, shared queues, titles or externally supplied addresses.
#include "oracle.hpp"
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <io.h>
#pragma comment(lib, "dxgi.lib")
#pragma comment(lib, "d3d12.lib")
#pragma comment(lib, "bcrypt.lib")
extern "C" {
__declspec(dllexport) extern const UINT D3D12SDKVersion = 620;
__declspec(dllexport) extern const char* D3D12SDKPath = ".\\D3D12\\";
}

namespace decision {
constexpr char core[] = "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0";
constexpr std::string_view schedule[] = {"ABDC","BCAD","CDBA","DACB","DACB","CDBA","BCAD","ABDC"};
using Stats = D3D12_QUERY_DATA_PIPELINE_STATISTICS;
using Jobs = std::vector<Work>;
constexpr auto copyDest = D3D12_RESOURCE_STATE_COPY_DEST;
constexpr auto copySource = D3D12_RESOURCE_STATE_COPY_SOURCE;
constexpr auto writeState = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
static_assert(sizeof(Stats)>=2*sizeof(L));

inline L qpc() {
    LARGE_INTEGER now{};
    require(QueryPerformanceCounter(&now) && now.QuadPart > 0,"QPC");
    return L(now.QuadPart);
}
inline fs::path modulePath(HMODULE handle) {
    std::array<wchar_t,32768> path{};
    const auto n = GetModuleFileNameW(handle,path.data(),DWORD(path.size()));
    require(n && n<path.size(),"module location");
    return fs::path(path.data());
}
[[noreturn]] void pending(unsigned code) noexcept {
    TerminateProcess(GetCurrentProcess(),code);
    std::_Exit(static_cast<int>(code));
}

struct Runtime : Context {
    Resource raw[profiles], seedData[profiles], output[arms], readback, counters;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> kernels[2][3];
    ComPtr<ID3D12QueryHeap> stats, times;
    L qpf{}, previous{};
    fs::path actualCore;
    explicit Runtime(const Programs& programs,const Jobs& jobs) {
        auto module = GetModuleHandleW(L"D3D12Core.dll");
        require(module!=nullptr,"missing D3D12Core");
        actualCore = modulePath(module);
        require(fs::equivalent(actualCore,modulePath(nullptr).parent_path()/"D3D12"/"D3D12Core.dll") &&
                digest(safe(actualCore,128u<<20))==core, "different D3D12Core");
        D3D12_FEATURE_DATA_SHADER_MODEL sm{D3D_SHADER_MODEL_6_6};
        ok(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL,&sm,sizeof(sm)),"SM query");
        require(sm.HighestShaderModel >= D3D_SHADER_MODEL_6_6,"SM6.6 required");
        LARGE_INTEGER rate{};
        require(QueryPerformanceFrequency(&rate) && rate.QuadPart>0 && hz>=100000,"clock resolution");
        qpf = L(rate.QuadPart);
        compile(programs);
        for (auto& r : output) {
            D3D12_RESOURCE_DESC desc{};
            desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
            desc.Width = maxBytes;
            desc.Height = desc.SampleDesc.Count = 1;
            desc.DepthOrArraySize = desc.MipLevels = 1;
            desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
            r = make(D3D12_HEAP_TYPE_DEFAULT, desc, D3D12_RESOURCE_STATE_COMMON);
            require(r->GetGPUVirtualAddress()!=0,"output address");
        }
        readback = buffer(arms*maxBytes,D3D12_HEAP_TYPE_READBACK,copyDest);
        counters = buffer(arms*sizeof(Stats),D3D12_HEAP_TYPE_READBACK,copyDest);
        const D3D12_QUERY_HEAP_DESC counts{D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS,arms,0};
        const D3D12_QUERY_HEAP_DESC ticks{D3D12_QUERY_HEAP_TYPE_TIMESTAMP,2*arms,0};
        ok(device->CreateQueryHeap(&counts,IID_PPV_ARGS(&stats)),"statistics heap");
        ok(device->CreateQueryHeap(&ticks,IID_PPV_ARGS(&times)),"timestamp heap");

        // Upload once. Retain every recording reference until completion.
        std::vector<Resource> hold;
        const auto stage = [&](const Words& data) {
            auto bytes = asBytes(data);
            auto dst = buffer(bytes.size(),D3D12_HEAP_TYPE_DEFAULT,copyDest);
            hold.push_back(upload(bytes));
            list->CopyBufferRegion(dst.Get(),0,hold.back().Get(),0,bytes.size());
            return dst;
        };
        for (const auto& item : jobs) {
            raw[item.profile] = stage(item.input);
            seedData[item.profile] = stage(item.seed);
            require(raw[item.profile]->GetGPUVirtualAddress()!=0, "input address");
        }
        retire(); // Buffers decay to COMMON across the execution boundary.
    }
    void compile(const Programs& programs) {
        D3D12_ROOT_PARAMETER p[2]{};
        p[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
        p[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        for (auto& r : p) {
            r.Descriptor = {0,1};
            r.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        }
        const D3D12_ROOT_SIGNATURE_DESC signature{2,p,0,nullptr,D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> image;
        ok(D3D12SerializeRootSignature(&signature,D3D_ROOT_SIGNATURE_VERSION_1,&image,nullptr),"signature");
        ok(device->CreateRootSignature(0,image->GetBufferPointer(),image->GetBufferSize(),
                                       IID_PPV_ARGS(&root)),"signature creation");
        for (U kind=0;kind<2;++kind) for (U n=0;n<3;++n) {
            const auto& bytes = programs.code[kind][n];
            D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
            desc.pRootSignature = root.Get();
            desc.CS = {bytes.data(),bytes.size()};
            ok(device->CreateComputePipelineState(&desc,IID_PPV_ARGS(&kernels[kind][n])),"compute PSO");
        }
    }

    struct Clock {
        L lo{}, gpu{}, host{}, hi{};
        void emit(std::ostream& out) const { out << lo << ',' << gpu << ',' << host << ',' << hi; }
    };
    Clock calibration() const {
        Clock c{};
        c.lo = qpc();
        ok(queue->GetClockCalibration(&c.gpu,&c.host),"calibration");
        c.hi = qpc();
        require(c.gpu && c.lo<=c.host && c.host<=c.hi,"calibration bracket");
        return c;
    }
    void submit(L point) noexcept {
        ID3D12CommandList* commands[] = {list.Get()};
        queue->ExecuteCommandLists(1,commands);
        if (queue->Signal(fence.Get(),point)!=S_OK) pending(71);
        if (WaitForSingleObject(event.get(),30000)!=WAIT_OBJECT_0) pending(72);
        if (fence->GetCompletedValue()!=point || device->GetDeviceRemovedReason()!=S_OK) pending(73);
    }
    void retire() {
        ok(list->Close(),"close");
        ok(device->GetDeviceRemovedReason(),"device before submission");
        require(fence->GetCompletedValue()==sent,"unexpected fence");
        ok(fence->SetEventOnCompletion(++sent,event.get()),"completion event");
        submit(sent);
        ok(allocator->Reset(),"allocator reset");
        ok(list->Reset(allocator.Get(),nullptr),"list reset");
    }
    template<class T> T query() {
        void* p = nullptr;
        T values{};
        const D3D12_RANGE readRange{0,sizeof(T)}, empty{};
        ok(counters->Map(0,&readRange,&p),"query readback");
        require(p!=nullptr,"null counter mapping");
        std::memcpy(&values,p,sizeof(T));
        counters->Unmap(0,&empty);
        return values;
    }
    void verify(const Work& item,std::string_view order) {
        const D3D12_RANGE range{0,arms*maxBytes}, empty{};
        void* p = nullptr;
        ok(readback->Map(0,&range,&p),"output readback");
        require(p!=nullptr,"null output mapping");
        for (U i=0;i<arms;++i) {
            auto* actual = static_cast<const unsigned char*>(p)+i*maxBytes;
            if (std::memcmp(actual,item.reference.data(),item.bytes())!=0) {
                U bad = 0;
                const auto ref = asBytes(item.reference);
                while (bad<item.bytes() && actual[bad]==ref[bad]) ++bad;
                readback->Unmap(0,&empty);
                std::ostringstream msg;
                msg << "output mismatch job=" << names[item.profile] << " arm=" << order[i]
                    << " word=" << bad/4 << " guard="
                    << (bad<guard*4 || bad>=item.bytes()-guard*4);
                throw std::runtime_error(msg.str());
            }
        }
        readback->Unmap(0,&empty);
    }

    // Statistics are deliberately absent from measured dispatches.
    // Each arm has a separately seeded allocation at its temporal slot.
    void block(const Work& item,std::string_view order,std::ostream& out,int sweep=-1) {
        const bool timed = sweep>=0;
        const U job = item.profile;
        std::array<L,2*arms> cpu{};
        for (U i=0;i<arms;++i) {
            auto* dst = output[i].Get();
            list->CopyBufferRegion(dst,0,seedData[job].Get(),0,item.bytes());
            transition(dst,copyDest,writeState);
            const U id = order[i]=='D' ? 0 : U(order[i]-'A');
            require(id<3, "bad PSO");
            auto* pso = kernels[item.kind][id].Get();
            if (timed) {
                list->EndQuery(times.Get(),D3D12_QUERY_TYPE_TIMESTAMP,2*i);
                cpu[2*i] = qpc();
            } else list->BeginQuery(stats.Get(),D3D12_QUERY_TYPE_PIPELINE_STATISTICS,i);
            list->SetComputeRootSignature(root.Get());
            list->SetPipelineState(pso);
            list->SetComputeRootShaderResourceView(0,raw[job]->GetGPUVirtualAddress()+4*guard);
            list->SetComputeRootUnorderedAccessView(1,dst->GetGPUVirtualAddress()+4*guard);
            list->Dispatch(groups,1,1);
            if (timed) {
                cpu[2*i+1] = qpc();
                list->EndQuery(times.Get(),D3D12_QUERY_TYPE_TIMESTAMP,2*i+1);
            } else list->EndQuery(stats.Get(),D3D12_QUERY_TYPE_PIPELINE_STATISTICS,i);
            transition(dst,writeState,copySource);
            list->CopyBufferRegion(readback.Get(),i*maxBytes,dst,0,item.bytes());
        }
        if (timed) list->ResolveQueryData(times.Get(),D3D12_QUERY_TYPE_TIMESTAMP,0,2*arms,counters.Get(),0);
        else list->ResolveQueryData(stats.Get(),D3D12_QUERY_TYPE_PIPELINE_STATISTICS,0,arms,counters.Get(),0);
        const Clock pre = timed ? calibration() : Clock{};
        const L start = timed ? qpc() : 0;
        retire();
        const L end = timed ? qpc() : 0;
        const Clock post = timed ? calibration() : Clock{};
        verify(item,order);
        if (!timed) {
            const auto counts = query<std::array<Stats,arms>>();
            for (const auto& row : counts) require(row.CSInvocations==threads,"missing threads");
            out << "checked=" << names[job] << " order=" << order << " fence=" << sent
                << " cs_each=" << counts[0].CSInvocations << " exact_words=" << arms*item.seed.size()
                << " different=0\n";
            return;
        }
        const auto ticks = query<std::array<L,2*arms>>();
        L current = 0;
        ok(queue->GetTimestampFrequency(&current),"clock check");
        require(current==hz && pre.gpu>previous && start<end && pre.gpu<post.gpu,
                "time discontinuity");
        out << "sweep=" << sweep << " job=" << names[job] << " order=" << order
            << " fence=" << sent << " pre=";
        pre.emit(out);
        out << " batch=" << start << ',' << end << " post=";
        post.emit(out);
        out << " different=0\n";
        L last = pre.gpu;
        for (U i=0;i<arms;++i) {
            U j = 2*i;
            require(last<ticks[j] && ticks[j]<ticks[j+1] && ticks[j+1]-ticks[j]>=16 &&
                    ticks[j+1]<post.gpu && cpu[j]<=cpu[j+1],"unresolved timer or bad order");
            last = ticks[j+1];
            out << "arm=" << order[i] << " cpu=" << cpu[j] << ',' << cpu[j+1]
                << " gpu=" << ticks[j] << ',' << ticks[j+1] << '\n';
        }
        previous = post.gpu;
    }
};
} // namespace decision

int wmain(int argc,wchar_t** argv) try {
    using namespace decision;
    require(argc==4 || argc==6,"--cpu|--verify|--measure EXPORT NATIVE [VERIFY_LOG SHA256]");
    const std::wstring_view mode(argv[1]);
    const bool measure = mode==L"--measure";
    require((measure && argc==6) || (!measure && argc==4 && (mode==L"--cpu" || mode==L"--verify")),
            "unsupported mode or missing proof");
    require(_setmode(_fileno(stdout),_O_BINARY)!=-1,"binary log");
    std::string prior;
    if (measure) {
        const auto data = safe(argv[4],32768);
        require(digest(data)==parsePin(argv[5]),"changed prior correctness receipt");
        prior.assign(data.begin(),data.end());
    }
    const Programs programs(argv[2],argv[3]);
    Jobs jobs;
    jobs.reserve(profiles);
    std::ostringstream cpu;
    cpu << "selector=1 seal=" << seal << " groups=" << groups << " threads=" << threads
        << " guard_words=" << guard << " arms=4 profiles=5\n";
    for (U j=0;j<profiles;++j) {
        jobs.emplace_back(j,programs.table);
        jobs.back().report(cpu);
    }
    cpu << "cpu=pass\n";
    std::cout << cpu.str();
    if (mode==L"--cpu") return 0;
    Runtime gpu(programs,jobs); // Context emits the adapter/clock line.
    std::ostringstream controls;
    controls << "sdk=620 core=" << core << " qpc_hz=" << gpu.qpf << '\n';
    for (auto order : {"ABCD","DCBA"})
        for (const auto& item : jobs) gpu.block(item,order,controls);
    controls << "verified=40 differing_words=0\n";
    std::cout << controls.str() << std::flush;
    if (!measure) return 0;
    auto expected = cpu.str()+"adapter=10de:2c05 wave=32 gpu_hz="+std::to_string(gpu.hz)+"\n"+controls.str();
    require(prior==expected,"prior receipt differs from complete verification");
    for (U sweep=0;sweep<std::size(schedule);++sweep)
        for (U i=0;i<profiles;++i)
            gpu.block(jobs[(i+sweep)%profiles],schedule[sweep],std::cout,int(sweep));
    for (const auto& item : jobs) gpu.block(item,"DCBA",std::cout);
    std::cout << "timed=160 postflight=20 differing_words=0\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
