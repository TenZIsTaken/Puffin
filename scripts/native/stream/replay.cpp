// Private allocation-only replay. The Python reader validates the source
// PFSTRM01 timeline first. Work is serialized in begin/final release order.
// Include the production pool selector, configuration and statistics logic.
#define NOMINMAX
#include "../../../crates/larp-gpu/d3d12ma/shim.cpp"
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <cstdio>
#include <fcntl.h>
#include <io.h>
#include <map>
#include <memory>
#include <stdexcept>

using Microsoft::WRL::ComPtr;
using U = UINT64;
constexpr U MiB = 1ULL << 20;
constexpr U max_capacity = 4096 * MiB;
struct Row { UINT op, id; U a, b; };
static_assert(sizeof(Row) == 24);
static void check(bool valid, const char* what) {
    if (!valid) throw std::runtime_error(what);
}
static void ok(HRESULT result, const char* what) {
    if (FAILED(result)) {
        std::fprintf(stderr, "%s 0x%08lx\n", what, static_cast<unsigned long>(result));
        throw std::runtime_error(what);
    }
}

#ifndef PUFFIN_STREAM_COHORTS
#define PUFFIN_STREAM_COHORTS 0
#endif
#ifndef PUFFIN_STREAM_BORROW
#define PUFFIN_STREAM_BORROW 0
#endif
#if PUFFIN_STREAM_COHORTS
#include "cohorts.hpp"
#endif

struct ReleaseHeaps {
    void operator()(Heaps* h) const noexcept {
        for (auto* p : h->pools) p->Release();
        h->allocator->Release();
        delete h;
    }
};

struct Occupant {
    ComPtr<D3D12MA::Allocation> piece;
    U size = 0;
    int pool = -1;
#if PUFFIN_STREAM_COHORTS
    CohortLocation location;
#endif
};

class Trial {
    std::unique_ptr<Heaps, ReleaseHeaps> owner;
    std::unordered_map<UINT, Occupant> live;
    struct Ranges {
        int pool;
        std::map<U,U> occupied;
    };
    std::unordered_map<ID3D12Heap*, Ranges> pages;
    U demand[6] = {};
    UINT next = 1, marks = 0;
    U dedicated = 0;
    UINT shared;
#if PUFFIN_STREAM_BORROW
    U retries = 0, probes = 0, hits = 0, borrowed = 0;
#endif
#if PUFFIN_STREAM_COHORTS
    std::unique_ptr<Cohorts> cohorts;
#endif
    U total() const {
        U n = 0;
        for (auto d : demand) n += d;
#if PUFFIN_STREAM_COHORTS
        if (cohorts) n += cohorts->live;
#endif
        return n;
    }
    void allocate(const Row& r) {
        const int source = int(r.op - 1);
        check(r.id == next++ && live.size() < (1u<<17) && r.a && r.a <= max_capacity &&
              r.a % 4096 == 0 && total() <= max_capacity - r.a, "request size or order");
        check(r.b == 4096 || r.b == 65536 || r.b == 4*MiB, "unsupported alignment");
        auto& slot = live[r.id];
        slot.size = r.a;
        // Dedicated heaps never interact with a placement. The trace omits
        // their resource type. Account their exact charge without guessing.
        if (source == 5) {
            ++dedicated;
            demand[5] += slot.size;
            return;
        }
        check(r.a % r.b == 0 && (source == 2 ? r.b == 4096 : r.b == 65536), "pool alignment");
        int pool = placement_pool(owner->block, owner->sharing, source == 1,
                                  source == 2, 1, r.a, r.b);
        const int expected = (shared == 1 || shared == 2) && owner->block >= 64*MiB && (source == 3 || source == 4)
            ? (shared == 1 ? 0 : 3) : source;
        check(pool == expected && r.a <= owner->sizes[pool], "unexpected production pool");
#if PUFFIN_STREAM_COHORTS
        if (cohorts && (pool == 0 || pool == 3 || pool == 4)) {
            slot.pool = -2;
            cohorts->allocate(r, slot.location, total() - cohorts->live);
            return;
        }
#endif
        D3D12_RESOURCE_ALLOCATION_INFO info = {r.a, r.b};
#if PUFFIN_STREAM_BORROW
        // The trace has no growth gate observations. Replay both a denial
        // on every request and a gate that closes at 1 GiB of live demand.
        const BOOL grow = shared >= 2 && total() < 1024 * MiB;
        UINT32 how = 0;
        int physical;
        ok(allocate_fixed(owner.get(), pool, &info, grow, slot.piece.GetAddressOf(), physical, how), "fixed placement");
        const UINT tries = (how >> 3) & 1;
        check(!tries || (!grow && (shared & 1)), "unexpected probe");
        retries += how & 1;
        probes += tries;
        if (pool != physical) {
            check(tries && !(how & 1) && r.b == 65536 && (pool == 0 || pool == 3) &&
                  physical == 4, "invalid borrowed placement");
            ++hits;
            borrowed += r.a;
            pool = physical;
        }
#else
        D3D12MA::ALLOCATION_DESC config = {};
        config.CustomPool = owner->pools[pool];
        config.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY;
        ok(owner->allocator->AllocateMemory(&config, &info, slot.piece.GetAddressOf()), "AllocateMemory");
#endif
        slot.pool = pool;
        auto* heap = slot.piece->GetHeap();
        const U at = slot.piece->GetOffset();
        check(heap && at % r.b == 0 && slot.piece->GetSize() == r.a &&
              at <= owner->sizes[pool] - r.a, "D3D12MA placement bounds");
        auto& page = pages.try_emplace(heap, Ranges{pool, {}}).first->second;
        check(page.pool == pool, "incompatible pool alias");
        auto after = page.occupied.lower_bound(at);
        check(after == page.occupied.end() || after->first >= at + r.a, "next allocation overlaps");
        check(after == page.occupied.begin() || std::prev(after)->second <= at, "previous allocation overlaps");
        page.occupied.emplace_hint(after, at, at + r.a);
#if PUFFIN_STREAM_BORROW
        // No ID3D12Resource in allocation replay. Mirror Piece tracking and
        // check admission independently from the per-heap interval map.
        auto& held = owner->taken[heap];
        held.pool = pool;
        held.taken += r.a;
        if (pool != source) {
            U active = 0;
            for (const auto& [begin, end] : page.occupied) active += end - begin;
            check(active == held.taken && active > r.a && owner->sizes[pool] - active <= 4 * MiB,
                  "borrowed into a sparse heap");
        }
#endif
        demand[pool] += r.a;
    }
    void retire(UINT key) {
        auto found = live.find(key);
        check(found != live.end(), "retirement of unknown allocation");
        const auto& slot = found->second;
#if PUFFIN_STREAM_COHORTS
        if (slot.pool == -2) {
            cohorts->retire(key, slot.location, slot.size);
            live.erase(found);
            return;
        }
#endif
        if (slot.pool >= 0) {
            auto* heap = slot.piece->GetHeap();
            auto& index = pages.at(heap).occupied;
            check(index.erase(slot.piece->GetOffset()) == 1, "retirement mismatch");
            if (index.empty()) pages.erase(heap);
#if PUFFIN_STREAM_BORROW
            auto& held = owner->taken.at(heap);
            check(held.pool == slot.pool && held.taken >= slot.size, "retirement pool mismatch");
            held.taken -= slot.size;
            if (!held.taken) owner->taken.erase(heap);
#endif
            demand[slot.pool] -= slot.size;
        } else {
            demand[5] -= slot.size;
        }
        live.erase(found);
    }
    void sample(const Row& row) {
        U stats[12] = {};
        ok(larp_d3d12ma_trace_stats(owner.get(), stats), "allocator statistics");
        U capacity = demand[5], count = 0;
        for (int i = 0; i < 5; ++i) {
            const U block = owner->sizes[i];
            check(stats[2*i+1] == demand[i] && stats[2*i] % block == 0 &&
                  demand[i] <= stats[2*i], "per-pool accounting");
            capacity += stats[2*i];
            count += stats[2*i] / block;
        }
#if PUFFIN_STREAM_COHORTS
        if (cohorts) {
            check(row.id == ++marks && total() == row.b && capacity == stats[10]+demand[5] &&
                  total() == stats[11]+demand[5]+cohorts->live, "fixed allocator census");
            cohorts->sample(shared, row, capacity, count, dedicated, live.size());
            return;
        }
#endif
        check(row.id == ++marks && total() == row.b && capacity == stats[10]+demand[5] &&
              total() == stats[11]+demand[5] && capacity <= max_capacity, "allocator census");
#if PUFFIN_STREAM_BORROW
        std::printf("%llu %llu %llu %llu ", retries, probes, hits, borrowed);
#endif
        std::printf("%u %u %llu %llu %llu %llu %llu %zu\n", unsigned(shared), marks, row.a,
                    row.b, capacity, count, dedicated, live.size());
    }
public:
    Trial(ID3D12Device* device, IDXGIAdapter* adapter, U block, UINT enabled) : shared(enabled) {
        Heaps* h = nullptr;
#if PUFFIN_STREAM_BORROW
        check(block == 32 * MiB, "borrowing requires compact heaps");
        const UINT flags[] = {0, LARP_D3D12MA_BORROW, 0, LARP_D3D12MA_BORROW};
#else
        const UINT flags[] = {0, LARP_D3D12MA_SHARED_TEXTURES, LARP_D3D12MA_SHARED_LARGE, LARP_D3D12MA_SEPARATE_XL};
#endif
        UINT config = shared;
#if PUFFIN_STREAM_COHORTS
        if (shared >= 4) {
            check(block == 128*MiB, "cohorts require 128 MiB top block");
            cohorts = std::make_unique<Cohorts>(device, shared - 4);
            config = 0;
        }
#endif
        ok(larp_d3d12ma_create(device, adapter, block, flags[config], &h), "allocator creation");
        owner.reset(h);
    }
    void play(const std::vector<Row>& rows) {
        for (const Row& row : rows) {
            if (row.op >= 1 && row.op <= 6) allocate(row);
            else if (row.op == 7 && row.a == 0 && row.b == 0) retire(row.id);
            else if (row.op == 8) sample(row);
            else throw std::runtime_error("bad operation");
        }
        check(marks >= 2 && rows.back().op == 8, "missing final checkpoint");
        while (!live.empty()) retire(live.begin()->first);
#if PUFFIN_STREAM_COHORTS
        if (cohorts) cohorts->finish();
#endif
        U all = 0, used = 0;
        larp_d3d12ma_bytes(owner.get(), &all, &used);
        check(!used && !total() && pages.empty() && owner->taken.empty(), "leaked allocation");
    }
};

int main() {
    try {
        check(_setmode(_fileno(stdin), _O_BINARY) != -1, "binary stdin");
        Row header = {};
        check(std::fread(&header, sizeof(Row), 1, stdin) == 1 && header.op == 0x31525453 &&
              header.id > 1 && header.id <= (1u<<22) && header.a >= 8*MiB &&
              header.a <= 256*MiB && header.a % MiB == 0 && !header.b, "bad header");
        std::vector<Row> rows(header.id);
        check(std::fread(rows.data(), sizeof(Row), rows.size(), stdin) == rows.size() &&
              std::fgetc(stdin) == EOF && !std::ferror(stdin), "bad input length");
        ComPtr<IDXGIFactory4> factory;
        ComPtr<IDXGIAdapter> adapter;
        ComPtr<ID3D12Device> device;
        ok(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "DXGI");
        ok(factory->EnumWarpAdapter(IID_PPV_ARGS(&adapter)), "WARP");
        ok(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)), "device");
        for (UINT shared = 0; shared < 4; ++shared)
            Trial(device.Get(), adapter.Get(), header.a, shared).play(rows);
#if PUFFIN_STREAM_COHORTS
        for (UINT mode = 4; mode < 8; ++mode)
            Trial(device.Get(), adapter.Get(), header.a, mode).play(rows);
#endif
        return 0;
    } catch (const std::exception& e) {
        std::fprintf(stderr, "stream replay failed: %s\n", e.what());
        return 1;
    }
}
