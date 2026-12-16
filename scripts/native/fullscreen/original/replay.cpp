// Independent Windows reconstruction of one *original* grading draw.
// No candidate shaders, timing, window, game loader or guest address space.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include "device.hpp"
#include "pipeline.hpp"
#include "target.hpp"
#include "texture.hpp"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <fcntl.h>
#include <io.h>
#include <iostream>
#include <map>
#include <set>

extern "C" {
__declspec(dllexport) extern const UINT D3D12SDKVersion = 620;
__declspec(dllexport) extern const char* D3D12SDKPath = ".\\D3D12\\";
}

namespace {
using U = uint32_t;
using L = uint64_t;
using Bytes = std::vector<uint8_t>;
using Resource = Microsoft::WRL::ComPtr<ID3D12Resource>;
constexpr U fed = 606783, nullSlot = 999999;
constexpr U lookupPositions[] = {42,41,40,4,6,3,38,4,36,21,37,29,39,22,18,32,24,35,6,31,0,8,14,1,5,33};
constexpr U dimensions[] = {1,1,1,4,4,4,5,8,4,4,2,8,4,8,4,8,8,1,4,2,1,2,4};
constexpr U constantLengths[] = {1360,80,64};

void require(bool good, const char* why) {
    if (!good) throw std::runtime_error(why);
}

struct Reader {
    L room = 640ull << 20;
    void take(void* out, size_t n) {
        require(n && n <= room, "input size");
        room -= n;
        require(bool(std::cin.read(static_cast<char*>(out), n)), "short private input");
    }
    template<class T> void numbers(T& dest) {
        static_assert(std::is_trivially_copyable_v<T>);
        take(&dest, sizeof(dest));
    }
    Bytes segment(U expected = 0) {
        U n;
        numbers(n);
        require(n && n <= (128u<<20) && n <= room && (!expected || n == expected), "segment size");
        Bytes b(n);
        take(b.data(), n);
        return b;
    }
    original::TextureInput source(U dim, bool vertex) {
        original::TextureInput source{};
        numbers(source.resource);
        numbers(source.view);
        source.texel = vertex;
        auto& v = source.view;
        auto& r = source.resource;
        require(r[0] > fed && r[0] < nullSlot && r[1] && r[2] <= 23 && r[3] <= 12
                && v[1] == dim && v[2] == 5768 && !v[3], "invalid physical descriptor");
        const U n = dim == 5 ? v[7] : 1;
        require(n && n <= 64, "slice count");
        for (U i=0; i<n; ++i) source.parts.push_back(segment());
        return source;
    }
};

struct Inputs {
    U width, height, indexed, stride, stencil, flags{5};
    std::array<float,4> blend;
    std::array<U,12> vertex, pixel;
    std::array<U,26> indices, table;
    std::array<U,3> shifts;
    Bytes before, expected, ia, vs;
    std::array<Bytes,3> constants;
    std::map<U, original::TextureInput> slots;
    U vsSlot{};
    U fedBytes{};
    U tableBytes{};

    Inputs(Reader& r, bool fixture) {
        std::array<char,8> magic;
        r.numbers(magic);
        require(std::string_view(magic.data(),8) == (fixture ? "PFFIX001" : "PFGOR001"),
                "private original format");
        r.numbers(width); r.numbers(height); r.numbers(indexed); r.numbers(stride);
        r.numbers(stencil); r.numbers(blend);
        if (!fixture) r.numbers(flags);
        require(flags == 1 || flags == 5, "unsupported target allocation");
        r.numbers(vertex); r.numbers(pixel);
        r.numbers(indices); r.numbers(table); r.numbers(shifts);
        require(width && height && width <= 4096 && height <= 2160 && indexed <= 1
                && stride >= 8 && stride <= 2048 && !(stride%4) && stencil <= 255, "draw geometry");
        for (auto b : blend) require(std::isfinite(b), "invalid blend factor");
        before = r.segment(4*width*height);
        expected = r.segment(4*width*height);
        require(before != expected, "unexercised output");
        if (fixture)
            require(std::all_of(expected.begin(), expected.end(), [](auto b){ return b == 0; }),
                    "fixture placeholder");
        ia = r.segment(24);
        vs = r.segment(48);
        auto texel = r.source(4, true);
        original::validate_texture(texel);
        vsSlot = U(texel.resource[0]);
        require(!indexed || (vertex[1] == 0 && vertex[2] == vsSlot
                && std::all_of(vertex.begin()+4, vertex.end(), [](U n){return !n;})), "VS selector");
        std::set<U> occupied;
        require(!(pixel[8]%32) && !(pixel[9]%32), "bad table base");
        for (U i=0; i<26; ++i) {
            U base = (i==3 || i==4 || i==9) ? pixel[8] : pixel[9];
            require(indices[i] == base/32 + lookupPositions[i] && indices[i] < (1u<<20)
                    && occupied.insert(indices[i]).second, "bad t252 lookup");
            tableBytes = std::max(tableBytes, (indices[i]+1)*4);
            if (i < 3) {
                U off = table[i] << 4;
                require(table[i] == (0x80000000u | (off >> 4)) &&
                        off <= 0x7fff0000u - constantLengths[i], "invalid fed range");
                constants[i] = r.segment(constantLengths[i]);
                for (U k=0; k<i; ++k) {
                    U previous = table[k] << 4;
                    U lo = std::max(off, previous);
                    U hi = std::min(off + constantLengths[i], previous + constantLengths[k]);
                    if (hi > lo)
                        require(!std::memcmp(constants[i].data() + (lo - off),
                                             constants[k].data() + (lo - previous), hi - lo),
                                "conflicting constants");
                }
                fedBytes = std::max(fedBytes, off + constantLengths[i]);
                continue;
            }
            auto item = r.source(dimensions[i-3], false);
            const auto& v = item.view;
            const auto& d = item.resource;
            require(table[i] == d[0] && d[3] == (i<6 ? shifts[i-3] : 0), "lookup disagrees");
            if (v[1] == 1) {
                const bool raw = i<6;
                const U size = raw ? 4 : 16;
                const L offset = (L(v[5])<<32)|v[4];
                const L bytes = item.parts[0].size();
                constexpr U minimum[] = {4,1524,56};
                require(v[0] == (raw?39u:2u) && !v[7] && v[8] == U(raw) && !v[9]
                        && !(d[3]%4) && d[4]==1 && d[5] >= bytes && (d[13]==0 || d[13]==4)
                        && bytes <= (16u<<20) && L(v[6])*size==bytes && offset <= (d[5]-bytes)/size
                        && !(offset*size%16) && bytes >= d[3] + (raw ? minimum[i-3] : i==23 ? 32u : 16u),
                        "unverified buffer subrange");
            }
            auto [it, fresh] = slots.try_emplace(table[i], std::move(item));
            if (!fresh) require(it->second.view == item.view && it->second.resource == item.resource
                                && it->second.parts == item.parts, "conflicting repeated slot");
        }
        require(std::cin.peek()==EOF && !std::cin.bad(), "trailing or invalid input");
        auto [it, fresh] = slots.try_emplace(vsSlot, std::move(texel));
        if (!fresh) {
            const auto& full = it->second;
            auto desc = texel.resource;
            desc[2] = full.resource[2]; // resource numbers are stage local
            require(desc == full.resource && texel.view==full.view
                    && full.parts[0].size() >= texel.parts[0].size()
                    && std::equal(texel.parts[0].begin(), texel.parts[0].end(), full.parts[0].begin()),
                    "conflicting vertex SRV");
        }
        L total = fedBytes;
        for (auto& [slot, s] : slots)
            total += s.view[1] == 1 ? s.parts[0].size() : original::validate_texture(s);
        require(total <= (3ull<<30), "replay allocation cap");
    }
};

struct Bindings {
    Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap, samplers;
    std::vector<Resource> buffers;
    std::vector<original::Texture> textures;
    U step{};
    D3D12_VERTEX_BUFFER_VIEW ia{};
    D3D12_GPU_VIRTUAL_ADDRESS cbv{}, shifts{};

    D3D12_CPU_DESCRIPTOR_HANDLE cpu(U n) const {
        auto handle = heap->GetCPUDescriptorHandleForHeapStart();
        handle.ptr += L(step)*n;
        return handle;
    }
    D3D12_GPU_DESCRIPTOR_HANDLE gpu(U n) const {
        auto handle = heap->GetGPUDescriptorHandleForHeapStart();
        handle.ptr += L(step)*n;
        return handle;
    }
    Resource put(ID3D12Device* device, const Bytes& bytes) {
        auto resource = original::buffer(device, bytes.size(), D3D12_HEAP_TYPE_UPLOAD);
        original::upload(resource.Get(), bytes);
        buffers.push_back(resource);
        return resource;
    }
    void view(ID3D12Device* device, ID3D12Resource* backing, U slot, bool raw) {
        const auto n = backing->GetDesc().Width;
        require(n && n <= 0x7fff0000 && !(n % (raw ? 4 : 16)), "buffer view size");
        D3D12_SHADER_RESOURCE_VIEW_DESC d{};
        d.Format = raw ? DXGI_FORMAT_R32_TYPELESS : DXGI_FORMAT_R32G32B32A32_FLOAT;
        d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        d.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        d.Buffer.NumElements = U(n / (raw ? 4 : 16));
        d.Buffer.Flags = raw ? D3D12_BUFFER_SRV_FLAG_RAW : D3D12_BUFFER_SRV_FLAG_NONE;
        // Each private buffer contains the exact captured view, including
        // leading bytes before a raw bias. The first element is now zero.
        device->CreateShaderResourceView(backing, &d, cpu(slot));
    }
    Bindings(original::Device& context, const Inputs& input) {
        auto* device = context.device.Get();
        auto* list = context.list.Get();
        D3D12_DESCRIPTOR_HEAP_DESC desc{};
        desc.NumDescriptors = nullSlot+1;
        desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        require(SUCCEEDED(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&heap))), "private view heap");
        step = device->GetDescriptorHandleIncrementSize(desc.Type);
        require(step && heap->GetGPUDescriptorHandleForHeapStart().ptr, "view handles");
        // Both direct indexing flags are present. All actual sampling in
        // these pinned programs uses the three static signature samplers.
        desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
        desc.NumDescriptors = 1;
        require(SUCCEEDED(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&samplers))), "sampler heap");

        Bytes positions(6*input.stride);
        for (U i=0; i<3; ++i)
            std::memcpy(positions.data()+(i+3)*input.stride,input.ia.data()+8*i,8);
        ia = {put(device,positions)->GetGPUVirtualAddress(), U(positions.size()), input.stride};
        auto block = input.vs;
        block.resize(256);
        cbv = put(device,block)->GetGPUVirtualAddress();
        require(cbv && !(cbv%256), "VS b128 placement");

        auto shared = original::buffer(device,input.fedBytes,D3D12_HEAP_TYPE_UPLOAD);
        D3D12_RANGE empty{0,0};
        void* ptr = nullptr;
        require(SUCCEEDED(shared->Map(0,&empty,&ptr)) && ptr, "map fed data");
        for (U i=0; i<3; ++i) {
            const auto& bytes = input.constants[i];
            std::memcpy(static_cast<uint8_t*>(ptr)+(input.table[i]<<4),bytes.data(),bytes.size());
        }
        shared->Unmap(0,nullptr);
        view(device,shared.Get(),fed,true);
        buffers.push_back(shared);
        Bytes table(input.tableBytes), offsets(4*2097152);
        for (U i=0; i<26; ++i) std::memcpy(table.data()+input.indices[i]*4,&input.table[i],4);
        for (U i=0; i<3; ++i) std::memcpy(offsets.data()+input.table[i+3]*4,&input.shifts[i],4);
        view(device,put(device,table).Get(),0,true);
        shifts = put(device,offsets)->GetGPUVirtualAddress();
        require(shifts && !(shifts%4), "t253 address");

        for (auto& [slot, s] : input.slots) {
            if (s.view[1] == 1) {
                view(device,put(device,s.parts.front()).Get(),slot,s.view[0] == 39);
            } else {
                textures.push_back(original::texture(device,list,s,cpu(slot)));
            }
        }
        context.run();
        for (auto& t : textures) t.staging.clear();
    }
    void bind(ID3D12GraphicsCommandList* list, const original::Pipeline& p, const Inputs& input) const {
        ID3D12DescriptorHeap* heaps[] = {heap.Get(), samplers.Get()};
        list->SetDescriptorHeaps(2,heaps);
        list->SetGraphicsRootSignature(p.root.Get());
        list->SetPipelineState(p.state.Get());
        list->SetGraphicsRoot32BitConstants(0, p.indexed ? 4 : 12, input.vertex.data(), 0);
        list->SetGraphicsRootConstantBufferView(1,cbv);
        if (!p.indexed) list->SetGraphicsRootDescriptorTable(2,gpu(input.vsSlot));
        U ps = p.indexed ? 2 : 3;
        list->SetGraphicsRoot32BitConstants(ps,12,input.pixel.data(),0);
        list->SetGraphicsRootDescriptorTable(ps+1,gpu(0));
        list->SetGraphicsRootShaderResourceView(ps+2,shifts);
        list->OMSetBlendFactor(input.blend.data());
        list->OMSetStencilRef(input.stencil);
        list->IASetVertexBuffers(0,1,&ia);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    }
};

struct Result {
    std::array<L,2> different{}, changed{};
    bool varying = false;
};

Result verify(original::Device& context, const original::Pipeline& p, const Inputs& inputs, bool fixture) {
    require(p.indexed == bool(inputs.indexed), "program variant");
    Bindings bound(context,inputs);
    original::Target target(context.device.Get(),inputs.width,inputs.height,inputs.before,inputs.flags);
    target.begin(context.list.Get());
    target.finish(context.list.Get());
    context.run();
    require(!target.compare(inputs.before), "seed preservation");
    Result result;
    Bytes first;
    if (fixture) {
        first = inputs.before;
        first.back() ^= 1;
        require(target.compare(first) == 1, "failed single-byte negative control");
    }
    for (U i=0; i<2; ++i) {
        auto* list = context.list.Get();
        target.begin(list);
        bound.bind(list,p,inputs);
        list->DrawInstanced(3,1,3,0);
        target.finish(list);
        context.run();
        if (fixture) {
            result.changed[i] = target.compare(inputs.before, i ? std::span<uint8_t>{} : std::span(first));
            if (!i)
                result.varying = !std::equal(first.begin()+4, first.end(), first.begin());
            else
                result.different[i] = target.compare(first);
        } else {
            result.different[i] = target.compare(inputs.expected);
        }
    }
    return result;
}
} // namespace

int wmain(int argc, wchar_t** argv) try {
    require(argc == 3, "use check.py with a reviewed grading inventory");
    bool creation = std::wstring_view(argv[1]) == L"--pso";
    bool fixture = std::wstring_view(argv[1]) == L"--fixture";
    require(creation || fixture || std::wstring_view(argv[1]) == L"--original", "unknown mode");
    std::filesystem::path dir(argv[2]);
    require(dir.is_absolute(), "absolute directory required");
    require(_setmode(_fileno(stdin),_O_BINARY) != -1, "binary input");
    std::unique_ptr<Inputs> inputs;
    if (!creation) {
        Reader in;
        inputs = std::make_unique<Inputs>(in,fixture);
    } else {
        require(std::cin.peek() == EOF && !std::cin.bad(), "unexpected input");
    }
    original::Device context;
    auto pipeline = original::make(context.device.Get(), dir);
    Result result;
    if (inputs) result = verify(context, pipeline, *inputs, fixture);
    std::cout << "{\"vendor\":" << context.vendor << ",\"adapter\":" << context.adapter
              << ",\"indexed\":" << std::boolalpha << pipeline.indexed
              << ",\"draws\":" << (creation ? 0 : 2) << ",\"bytes\":"
              << (creation ? 0 : inputs->expected.size()) << ",\"fixture\":" << fixture;
    if (fixture)
        std::cout << ",\"changed_bytes\":[" << result.changed[0] << "," << result.changed[1]
                  << "],\"varying\":" << result.varying;
    std::cout << ",\"different\":[" << result.different[0] << "," << result.different[1] << "]}\n";
    return result.different[0] || result.different[1] ||
           (fixture && (!result.changed[0] || !result.varying)) ? 2 : 0;
} catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
