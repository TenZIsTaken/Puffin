// Private standalone translation unit. prepare.py freezes the original
// fixture with one friend declaration. Nothing links into the runtime.
#include <frozen.hpp>
#include "tiles.hpp"
#include "kernel.hpp"

namespace sparse_copy {
constexpr U fixed_seed = 20261216;
constexpr std::string_view final_digest =
    "ffc9aef1094f264422bfcf286dbf0072f3d6ebad85b8789fe4fa4692463accf0";

static Arm original(Trial t) {
    return t == Trial::Mixed ? Arm::Direct : Arm::Scatter;
}

static void cpu_plan(const Archive& data) {
    tile_controls();
    report(Arm::Scatter, expected[U(Arm::Scatter)]);
    report(Arm::Direct, expected[U(Arm::Direct)]);
    Projection vector_stats, packed_stats;
    N n = 0, tiny = 0;
    for (const Batch& b : data) {
        const Table t(b);
        prove_vector(b, vector_stats);
        prove_packed(b, t, packed_stats);
        n += t.layout.count();
        tiny += t.layout.tiny;
        std::cout << "list=" << b.list << " frame=" << b.frame
                  << " canonical=" << b.canonical.size() << " tiny=" << t.layout.tiny
                  << " bulk=" << t.layout.bulk << " packed_groups=" << t.layout.groups() << '\n';
    }
    const Costs c = expected[U(Arm::Scatter)];
    check(n == c.entries && tiny == expected[U(Arm::Direct)].entries &&
          vector_stats.groups == n && vector_stats.payload() == c.sparse &&
          packed_stats.payload() == c.sparse && packed_stats.short_tails,
          "new plans differ from frozen coverage");
    const auto row = [&](Trial t, const Projection& p, N dispatches) {
        std::cout << "plan=" << label(t) << " copies=0 copy_bytes=0 entries=" << n
                  << " shader_bytes=" << p.payload() << " table_bytes=" << n * sizeof(Entry)
                  << " dispatches=" << dispatches << " copy_lists=0 direct_lists=" << jobs
                  << " groups=" << p.groups << " vectors=" << p.vectors
                  << " unaligned_vectors=" << p.unaligned_vectors
                  << " scalar_words=" << p.scalar_words << " tails=" << p.short_tails
                  << " vacant_tiles=" << p.vacant_tiles << '\n';
    };
    row(Trial::Vector, vector_stats, c.dispatches);
    row(Trial::Packed, packed_stats, jobs);
}

class TileSuite {
    // Destroy the fixture first. Its error path waits for all outstanding
    // commands or fail-stops before these additional PSOs can be released.
    ComPtr<ID3D12RootSignature> packed_root;
    ComPtr<ID3D12PipelineState> alternate, packed_pso;
    bool vector_bound{};
    Fixture f;

    void make_pipeline(bool packed, ID3D12RootSignature* signature, ComPtr<ID3D12PipelineState>& result) {
        const D3D_SHADER_MACRO macros[] = {{"PACKED", packed ? "1" : "0"}, {nullptr, nullptr}};
        ComPtr<ID3DBlob> code, errors;
        const auto hr = D3DCompile(tile_kernel, sizeof(tile_kernel) - 1, "tile", macros, nullptr,
                                   "main", "cs_5_1", 0, 0, &code, &errors);
        if (errors) std::cerr.write(static_cast<const char*>(errors->GetBufferPointer()),
                                    std::streamsize(errors->GetBufferSize()));
        ok(hr, "compile vector shader");
        D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = signature;
        desc.CS = {code->GetBufferPointer(), code->GetBufferSize()};
        ok(f.device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&result)), "vector PSO");
        std::cout << "kernel=" << (packed ? 'F' : 'E') << " sha256="
                  << sha256(desc.CS.pShaderBytecode, desc.CS.BytecodeLength) << '\n';
    }

    void select(Trial t) {
        // Swapping local ownership does not record or change GPU state.
        // B, D and E go through the identical original fixture recorder.
        check(!f.pending, "still executing");
        if ((t == Trial::Vector) != vector_bound) {
            f.pso.Swap(alternate);
            vector_bound = !vector_bound;
        }
    }

    void packed_record(U i, const Table* negative_table = nullptr) {
        auto& job = f.work[i];
        Byte* target = f.entries + i * entry_pitch;
        Layout layout;
        if (negative_table) {
            layout = negative_table->layout;
            std::memcpy(target, negative_table->entries.data(), layout.count() * sizeof(Entry));
        } else {
            layout = pack(f.archive[i], [&](U slot, Entry e) {
                std::memcpy(target + slot * sizeof(Entry), &e, sizeof(e));
            });
        }
        List* list = job.direct.begin();
        transition(list, f.output.Get(), D3D12_RESOURCE_STATE_COMMON,
                   D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->SetComputeRootSignature(packed_root.Get());
        list->SetPipelineState(packed_pso.Get());
        const U constants[] = {layout.tiny, layout.bulk};
        list->SetComputeRoot32BitConstants(0, 2, constants, 0);
        list->SetComputeRootShaderResourceView(1, f.table->GetGPUVirtualAddress() + i * entry_pitch);
        // source rank 1 is present on every selected list. Give any
        // unused root its valid address. No packet names absent ranks.
        check(job.sources[1] != nullptr, "missing first source");
        const N fallback = job.sources[1]->GetGPUVirtualAddress() + guard;
        for (U rank = 1; rank <= 4; ++rank) {
            const auto& src = job.sources[rank];
            list->SetComputeRootShaderResourceView(1 + rank, src ? src->GetGPUVirtualAddress() + guard : fallback);
        }
        list->SetComputeRootUnorderedAccessView(6, f.output->GetGPUVirtualAddress() + guard);
        list->Dispatch(layout.groups(), 1, 1);
        transition(list, f.output.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                   D3D12_RESOURCE_STATE_COMMON);
        D3D12_RESOURCE_BARRIER alias{};
        alias.Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
        list->ResourceBarrier(1, &alias);
        job.direct.close();
    }

    void record(U i, Trial t) {
        if (t == Trial::Packed) packed_record(i);
        else f.record(i, original(t));
    }

public:
    TileSuite(const Archive& archive, const Words& base) : f(archive, fixed_seed, base) {
        // Same root signature and PSO creation flags as scalar for E.
        make_pipeline(false, f.root.Get(), alternate);
        D3D12_ROOT_PARAMETER params[7]{};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].Constants = {0, 0, 2};
        for (U i = 0; i <= 4; ++i) {
            params[1 + i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
            params[1 + i].Descriptor.ShaderRegister = i;
        }
        params[6].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        D3D12_ROOT_SIGNATURE_DESC root{};
        root.NumParameters = 7;
        root.pParameters = params;
        ComPtr<ID3DBlob> serialized;
        ok(D3D12SerializeRootSignature(&root, D3D_ROOT_SIGNATURE_VERSION_1, &serialized, nullptr),
           "serialize packed root");
        ok(f.device->CreateRootSignature(0, serialized->GetBufferPointer(), serialized->GetBufferSize(),
                                        IID_PPV_ARGS(&packed_root)), "packed root");
        std::cout << "packed_root_sha256="
                  << sha256(serialized->GetBufferPointer(), serialized->GetBufferSize()) << '\n';
        make_pipeline(true, packed_root.Get(), packed_pso);
    }

    void negatives() {
        f.negative(); // Existing D control on the first batch.
        // Suppress only the last word of a non-vector-sized F record.
        // This is an in-range omission, never a deliberate invalid access.
        for (U i = 0; i < jobs; ++i) {
            const auto& b = f.archive[i];
            Table changed(b);
            for (U j = changed.layout.tiny; j < changed.layout.count(); ++j) {
                Entry& e = changed.entries[j];
                if (e.words % 4 == 0) continue;
                const U word = (guard + e.at) / 4 + e.words - 1;
                if (f.base[word] == payload(fixed_seed, b.list, e.reserved, e.offset + 4 * (e.words - 1)))
                    continue;
                Words expected_image = f.base;
                apply(expected_image, b, fixed_seed);
                check(expected_image[word] != f.base[word], "missing poisoned tail");
                const U before = e.words--;
                rejects([&] {
                    Projection ignored;
                    prove_packed(b, changed, ignored);
                });
                expected_image[word] = f.base[word];
                f.reset();
                packed_record(i, &changed);
                f.pending = true;
                f.submit(i, Arm::Scatter);
                f.compare(expected_image, i, Arm::Scatter);
                std::cout << "negative_tail=pass list=" << b.list << " words=" << before
                          << " omitted_dword=" << word << " changed=1\n";
                return;
            }
        }
        throw std::runtime_error("no partial vector tail");
    }

    void preflight(Trial t) {
        select(t);
        f.reset();
        Words image = f.base;
        f.compare(image, UINT32_MAX, original(t));
        for (U i = 0; i < jobs; ++i) {
            record(i, t);
            apply(image, f.archive[i], fixed_seed);
            f.pending = true;
            f.submit(i, original(t));
            f.compare(image, i, original(t));
        }
        std::cout << "verified=" << label(t) << " lists=" << jobs << " bytes=" << N(width) * (jobs + 1)
                  << " final_sha256=" << sha256(image.data(), width) << '\n';
    }

    void sweep(Trial t, int round, U slot, const Words& image) {
        select(t);
        f.reset();
        const N t0 = now();
        for (U i = 0; i < jobs; ++i) record(i, t);
        const N t1 = now();
        f.pending = true;
        f.start.submit(f.graphics.queue.Get());
        for (U i = 0; i < jobs; ++i) f.submit(i, original(t));
        f.finish.submit(f.graphics.queue.Get());
        f.drain();
        const N t2 = now();
        const N gpu = f.elapsed();
        check(t2 > t1 && t1 > t0 && t2 - t0 < 30 * f.qpf, "host timer");
        f.compare(image, jobs, original(t));
        std::cout << "round=" << round << " slot=" << slot << " arm=" << label(t)
                  << " record_qpc=" << t1 - t0 << " submit_wait_qpc=" << t2 - t1
                  << " gpu_ticks=" << gpu << " checked=" << width << '\n';
    }
};

static void compare_tiles(std::string_view mode, const Archive& data) {
    std::cout << "heap_tiles=1 seed=" << fixed_seed << " sha256=" << seal
              << " stored_blake3=" << trailer << " selected=" << data.size() << " guarded_bytes=" << width << '\n';
    cpu_plan(data);
    const Words initial = poison(fixed_seed);
    Words image = initial;
    for (const Batch& b : data) apply(image, b, fixed_seed);
    const auto digest = sha256(image.data(), width);
    check(digest == final_digest, "guarded CPU receipt changed");
    std::cout << "cpu=pass final_sha256=" << digest << '\n';
    if (mode == "--cpu") return;
    TileSuite suite(data, initial);
    suite.negatives();
    for (Trial t : trials) suite.preflight(t);
    if (mode == "--time") {
        constexpr U order[][4] = {{0,1,3,2}, {1,2,0,3}, {2,3,1,0}, {3,0,2,1}};
        for (U i = 0; i < 4; ++i) suite.sweep(trials[i], -1, i, image);
        for (U r = 0; r < 4; ++r)
            for (U i = 0; i < 4; ++i) suite.sweep(trials[order[r][i]], int(r), i, image);
    }
    std::cout << "complete=1 timed=" << (mode == "--time" ? 16 : 0) << '\n';
}
} // namespace sparse_copy

int main(int argc, char** argv) {
    using namespace sparse_copy;
    try {
        check(argc == 4, "usage: tiled --cpu|--gpu|--time FILE 20261216");
        const std::string_view mode(argv[1]);
        check(mode == "--cpu" || mode == "--gpu" || mode == "--time", "mode");
        check(std::string_view(argv[3]) == "20261216", "fixed seed");
        std::cout << std::unitbuf;
        compare_tiles(mode, load(argv[2]));
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "refused: " << e.what() << '\n';
        return 1;
    }
}
