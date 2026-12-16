// Dedicated synthetic grading experiment. Compile only this translation
// unit. Leave FSR1, FSP1 and the digest-pinned hoisted adapter untouched.
#define wmain original_fullscreen_entry
#include "../replay.cpp"
#undef wmain

namespace {
using Payload = std::array<U32,24>;
using Block = std::array<U64,8>;
constexpr const char* orders[] = {"ABDC", "BCAD", "CDBA", "DACB"};
constexpr const char* modes[] = {
    "4932024b0e30dad02e0021938512f5dd21b4043776c1bcf6861592247d042aab",
    "d232f020cd9365ef255073774824fff5332ea202fb9d6a4bbe009021cb6b00c3"
};
constexpr const char* programs[] = {
    "8ec8687e66db55588e56fac421a900955e8c04c2151ef53a5ae6cf1d6de92e40",
    "3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c",
    "d19bd15493e848942477799f91ff90e70df2492ec2e47ab87d59b4b3e2be0faa",
    "feb9de2a5845b07b7c99e7d156852258407cfa370544cfcdf7199f1cd969a7ab",
    "9f2c42f524c9eee3ae5b75c292049670e3f9171520c95c4c3ec47570006f01f8"
};

Bytes readSidecar(const std::filesystem::path& file, U32 size) {
    std::ifstream input(file, std::ios::binary | std::ios::ate);
    require(std::streamoff(input.tellg()) == size, "sidecar length");
    Bytes result(size);
    require(bool(input.seekg(0).read(reinterpret_cast<char*>(result.data()), size)), "sidecar read");
    return result;
}

Span packetBytes(const Payload& data) {
    return {reinterpret_cast<const uint8_t*>(data.data()), sizeof(data)};
}

// Enforce the actual compact layout even on --check. Every index is the
// pre-clamp shader-visible slot used by the original FSP1 direct heap.
bool valid(const Payload& data, bool substitute) {
    for (U32 i=0; i<23; ++i) {
        if (data[i] != (substitute && i == 3 ? 8u : i+3)) return false;
    }
    return data.back() == 0;
}

struct Fixture {
    Pack pack;
    Bytes compact, fixed;
    Payload good{}, bad{};

    explicit Fixture(const std::filesystem::path& path) :
        pack(path), compact(readSidecar(path.parent_path() / "compact.dxil",15116)),
        fixed(readSidecar(path.parent_path() / "native.dxil",15744)) {
        require(pack.variant == 1 && pack.inlineCb == 1 && pack.width == 2560 &&
                pack.height == 1440 && pack.seed == 517 && hex(pack.hash) == modes[pack.filmic],
                "expected the reviewed full-resolution synthetic FSP1 inline pack");
        for (size_t i=0; i<3; ++i) require(hex(digest(pack.shaders[i])) == programs[i], "wrong baseline");
        require(hex(digest(compact)) == programs[3] && hex(digest(fixed)) == programs[4],
                "wrong compact or native program");
        const auto bytes = readSidecar(path.parent_path() / "lanes.bin", sizeof(good));
        std::memcpy(good.data(),bytes.data(),bytes.size());
        require(valid(good,false), "compact lanes or padding");
        bad = good;
        bad[3] = good[5]; // replace scene with the type-compatible blur view
        require(!valid(bad,false) && valid(bad,true) && kinds[bad[3]] == kinds[good[3]], "wrong scene control");
        for (U32 i=0; i<24; ++i) {
            auto changed = good;
            changed[i] ^= 1;
            require(!valid(changed,false), "mutated lane accepted");
        }
        for (U32 i=3; i<=5; ++i) {
            require(shifts[i] != 0 && std::all_of(pack.payload[i].begin(),
                pack.payload[i].begin()+shifts[i], [](uint8_t b) { return b == 0x7f; }), "missing shift challenge");
        }
    }
};

struct Comparison : Replay {
    const Fixture& f;
    ComPtr<ID3D12RootSignature> extraRoot[2];
    ComPtr<ID3D12PipelineState> extraPipeline[2];
    Resource packet[2], proof;
    Bytes challenge;
    std::array<Hash,5> controlsSeen{};
    std::array<U64,5> changed{};
    U32 verified = 0, rounds = 0;

    explicit Comparison(const Fixture& input) : Replay(input.pack), f(input) {
        for (U32 i=0; i<2; ++i) {
            Bytes data(256,0);
            const auto bytes = packetBytes(i ? f.bad : f.good);
            std::copy(bytes.begin(),bytes.end(),data.begin());
            // Use directly shader-readable UPLOAD, as for a list-local record.
            packet[i] = upload(data);
            require(packet[i]->GetGPUVirtualAddress() != 0 &&
                packet[i]->GetGPUVirtualAddress() % 256 == 0, "packet CBV alignment");
        }
        proof = buffer(2048,D3D12_HEAP_TYPE_READBACK);
        buildExtra(0,f.compact);
        buildExtra(1,f.fixed);
    }

    void buildExtra(U32 which, Span ps) {
        const bool direct = which == 0;
        D3D12_ROOT_PARAMETER params[7]{};
        D3D12_DESCRIPTOR_RANGE range{D3D12_DESCRIPTOR_RANGE_TYPE_SRV,23,0,0,0};
        for (auto& param : params) param.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        if (direct) {
            // Keep the whole three-CBV prefix, including the now-unused
            // user words and t252. Only append b131,space1.
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            params[0].Constants = {0,0,12};
            for (U32 i=0; i<2; ++i) {
                params[i+1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
                params[i+1].Descriptor = {252+i,1};
            }
            for (U32 i=0; i<4; ++i) {
                params[i+3].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
                params[i+3].Descriptor = {128+i,1};
            }
        } else {
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[0].DescriptorTable = {1,&range};
            for (U32 i=0; i<3; ++i) {
                params[i+1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
                params[i+1].Descriptor = {i,0};
            }
        }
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
        D3D12_ROOT_SIGNATURE_DESC layout{direct ? 7u : 4u,params,3,samplers,
            direct ? D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED : D3D12_ROOT_SIGNATURE_FLAG_NONE};
        ComPtr<ID3DBlob> code, errors;
        ok(D3D12SerializeRootSignature(&layout,D3D_ROOT_SIGNATURE_VERSION_1,&code,&errors),"extra root serialization");
        ok(device->CreateRootSignature(0,code->GetBufferPointer(),code->GetBufferSize(),
            IID_PPV_ARGS(&extraRoot[which])),"extra root");
        D3D12_GRAPHICS_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = extraRoot[which].Get();
        desc.VS = {p.shaders[0].data(),p.shaders[0].size()};
        desc.PS = {ps.data(),ps.size()};
        desc.SampleMask = UINT_MAX;
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        desc.RasterizerState.DepthClipEnable = TRUE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = rgba;
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        desc.SampleDesc.Count = 1;
        ok(device->CreateGraphicsPipelineState(&desc,IID_PPV_ARGS(&extraPipeline[which])),"extra pipeline");
    }

    // Compare actual GPU-visible bytes before and after a timed session.
    // The default buffers decay to COMMON on the preceding completed
    // submission. Their next read promotes them to COPY_SOURCE. Both packet
    // sources are immutable UPLOAD resources in GENERIC_READ throughout.
    void checkBindings() {
        U64 used = 0;
        auto copy = [&](const Resource& r, U64 n) {
            require(r->GetDesc().Width == n && used+n <= proof->GetDesc().Width, "proof range");
            list->CopyBufferRegion(proof.Get(),used,r.Get(),0,n);
            used += n;
        };
        copy(table,76*4);
        copy(wrongTable,76*4);
        copy(shift,sizeof(shifts));
        copy(packet[0],256);
        copy(packet[1],256);
        submit();
        std::array<U32,512> words{};
        D3D12_RANGE read{0,size_t(used)}, empty{};
        void* data = nullptr;
        ok(proof->Map(0,&read,&data),"binding readback");
        std::memcpy(words.data(),data,size_t(used));
        proof->Unmap(0,&empty);
        const U32* bias = words.data()+152;
        require(std::equal(bias,bias+count,shifts), "shift buffer mismatch");
        for (U32 wrong=0; wrong<2; ++wrong) {
            const auto* src = words.data()+wrong*76;
            const auto* cb = bias+count+wrong*64;
            const auto& lanes = wrong ? f.bad : f.good;
            U32 base = 16;
            for (U32 i=0; i<3; ++i) {
                require(src[offsets[i]] == (0x80000000u | (base/16)), "inline CBV order");
                base += U32(p.payload[i].size());
            }
            for (U32 i=0; i<23; ++i) {
                require(cb[i] == lanes[i] && cb[i] == src[offsets[i+3]], "GPU table/packet mismatch");
            }
            require(std::all_of(cb+23,cb+64,[](U32 n) { return n == 0; }), "nonzero packet padding");
        }
    }

    // A original, B three CBVs, C four CBVs, D fixed native. E..H
    // substitute the scene once in A..D. I..L and M..P exercise exactly
    // the same four constant mutations in B and C respectively.
    void issue(char label) {
        require(label >= 'A' && label <= 'P', "unknown arm");
        const U32 id = label <= 'H' ? U32(label-'A') % 4 : (label <= 'L' ? 1u : 2u);
        const bool wrong = label >= 'E' && label <= 'H';
        const U32 edit = label >= 'I' ? U32(label-'I') % 4 : UINT_MAX;
        list->SetGraphicsRootSignature((id < 2 ? root[id] : extraRoot[id-2]).Get());
        list->SetPipelineState((id < 2 ? pipeline[id] : extraPipeline[id-2]).Get());
        if (id == 3) {
            auto gpu = views->GetGPUDescriptorHandleForHeapStart();
            gpu.ptr += U64(wrong ? negative : native)*step;
            list->SetGraphicsRootDescriptorTable(0,gpu);
            for (U32 i=0; i<3; ++i) list->SetGraphicsRootConstantBufferView(i+1,inputs[i]->GetGPUVirtualAddress());
        } else {
            U32 user[12]{};
            user[9] = 32*32;
            list->SetGraphicsRoot32BitConstants(0,12,user,0);
            // For the compact negative control t252 stays correct. Only
            // lane 3 of the b131 payload changes.
            const auto& slots = wrong && id < 2 ? wrongTable : table;
            list->SetGraphicsRootShaderResourceView(1,slots->GetGPUVirtualAddress());
            list->SetGraphicsRootShaderResourceView(2,shift->GetGPUVirtualAddress());
            if (id) {
                for (U32 i=0; i<3; ++i) {
                    const auto& source = edit == i || (edit == 3 && i == 2) ? alteredCb[edit] : inputs[i];
                    list->SetGraphicsRootConstantBufferView(i+3,source->GetGPUVirtualAddress());
                }
                if (id == 2) list->SetGraphicsRootConstantBufferView(6,packet[wrong]->GetGPUVirtualAddress());
            }
        }
        list->DrawInstanced(3,1,0,0);
    }

    void exact(const Bytes& actual, const Bytes& reference, char label) const {
        require(actual.size() == reference.size(), "image size");
        if (actual == reference) return;
        const auto pos = size_t(std::mismatch(actual.begin(),actual.end(),reference.begin()).first-actual.begin());
        throw std::runtime_error("arm " + std::string(1,label) + " mismatch at x=" +
            std::to_string((pos/8)%p.width) + " y=" + std::to_string((pos/8)/p.width) +
            " channel=" + std::to_string((pos%8)/2));
    }

    void verifyImage(char label, const Bytes& actual) {
        if (expected.empty()) {
            require(label == 'A', "reference must run first");
            std::set<U64> colors;
            for (size_t i=0; i<actual.size(); i+=8) {
                U64 pixel;
                std::memcpy(&pixel,actual.data()+i,8);
                for (unsigned c=0; c<4; ++c) {
                    const auto bits = (pixel >> (16*c)) & 65535;
                    require(bits != 0xcc00 && (bits&0x7c00) != 0x7c00, "uncleared or nonfinite output");
                }
                if (colors.size() < 128) colors.insert(pixel);
            }
            require(colors.size() == 128, "degenerate output");
            expected = actual;
        } else if (label <= 'D') {
            exact(actual,expected,label);
        } else if (label == 'E' || (label >= 'I' && label <= 'L')) {
            const U32 id = label == 'E' ? 0u : U32(label-'I')+1;
            U64 pixels = 0;
            for (size_t i=0; i<actual.size(); i+=8)
                pixels += std::memcmp(expected.data()+i,actual.data()+i,8) != 0;
            const bool active = id == 0 || id == 1 || id == 3 || id == (p.filmic ? 2u : 4u);
            require((pixels != 0) == active, "unexpected scene or CBV sensitivity");
            const auto hash = digest(actual);
            if (rounds) require(hash == controlsSeen[id] && changed[id] == pixels, "changed postflight control");
            controlsSeen[id] = hash;
            changed[id] = pixels;
            challenge = actual;
        } else {
            exact(actual,challenge,label);
        }
        ++verified;
    }

    void verifyBlock(const std::string& order) {
        const size_t row = size_t(p.width)*8;
        const size_t used = size_t(dst.Footprint.RowPitch)*(p.height-1)+row;
        require(used <= blockSize, "readback bounds");
        Bytes actual(row*p.height);
        D3D12_RANGE read{0,3*size_t(blockSize)+used}, empty{};
        void* data = nullptr;
        ok(back->Map(0,&read,&data), "render readback");
        try {
            for (U32 i=0; i<4; ++i) {
                const auto* start = static_cast<const uint8_t*>(data)+i*blockSize;
                for (U32 y=0; y<p.height; ++y)
                    std::memcpy(actual.data()+row*y,start+size_t(y)*dst.Footprint.RowPitch,row);
                verifyImage(order[i],actual);
            }
        } catch (...) {
            back->Unmap(0,&empty);
            throw;
        }
        back->Unmap(0,&empty);
    }

    Block submitBlock(const std::string& order, bool timed = false) {
        require(order.size() == 4, "order length");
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
            issue(order[i]);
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
        std::cout << "{\"format\":\"compact-grading-1\",\"synthetic\":true,\"filmic\":" << p.filmic
            << ",\"width\":" << p.width << ",\"height\":" << p.height << ",\"seed\":" << p.seed
            << ",\"frequency_hz\":" << hz << ",\"blocks\":" << blocks << ",\"payload_sha256\":\""
            << hex(p.hash) << "\",\"programs\":[";
        for (U32 i=0; i<5; ++i) std::cout << (i ? "," : "") << '"' << programs[i] << '"';
        std::cout << "],\"output_sha256\":\"" << hex(digest(expected)) << "\",\"controls\":[";
        for (U32 i=0; i<5; ++i) std::cout << (i ? "," : "") << "{\"changed\":" << changed[i]
            << ",\"sha256\":\"" << hex(controlsSeen[i]) << "\"}";
        std::cout << "],\"packet_sha256\":\"" << hex(digest(packetBytes(f.good)))
            << "\",\"raw_shifts\":[4,12,8],\"binding_checks\":" << rounds << ",\"verified_images\":" << verified
            << ",\"exact_match\":true,\"samples\":[" << rows.str() << "]}\n";
    }
};
}

int wmain(int argc, wchar_t** argv) {
    try {
        require(argc == 3 || argc == 4,"expected --check file.fsr or --run file.fsr [blocks]");
        const std::wstring command = argv[1];
        const Fixture f{std::filesystem::path(argv[2])};
        if (command == L"--check" && argc == 3) {
            std::cout << "checked compact synthetic " << hex(f.pack.hash)
                << " 23 slots, zero padding and 24 mutation refusals\n";
            return 0;
        }
        require(command == L"--run","device use requires --run");
        U32 blocks = 0;
        if (argc == 4) {
            const std::wstring n = argv[3];
            require(n == L"8" || n == L"16" || n == L"24" || n == L"32","expected 8,16,24 or 32 blocks");
            blocks = U32(std::stoul(n));
        }
        Comparison(f).compare(blocks);
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "compact standalone: " << e.what() << '\n';
        return 1;
    }
}
