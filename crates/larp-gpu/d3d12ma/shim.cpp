// The layer's use of D3D12 Memory Allocator (D3D12MemAlloc.h, D3D12MemAlloc.cpp: AMD's, v3.3.0, as
// released; LICENSE.txt, NOTICES.txt), as C functions for `larp_gpu::texheap`.
//
// A texture is placed in a piece of a heap in one of the allocator's pools. Render and depth
// targets have a separate pool for the lowest resource heap tier. The non-target pools are
// separated by size and alignment.
// The pools have a fixed heap size. That is what keeps the allocator's own budget rule out: in its
// default pools, and in a pool that sizes its heaps itself, an allocation made while the process is
// over the system's budget gets a heap of its own before the heaps there are looked at
// (`CalcAllocationParams`, `AllocateMemory`), so their free space is never taken again and every
// texture is a heap. A pool with a fixed heap size has no such path. Whether a pool may make a heap
// is the caller's word (`grow`).
//
// A small texture is placed on 4 KiB where the host allows it (`on_4k`): at the default alignment
// every texture takes a multiple of 64 KiB, and most streamed textures are smaller than that. The
// allocator asks for it only on its own `CreateResource` path, which would own the texture; here
// the caller's `AllocateMemory` is given the sizes the device answers. These textures have heaps of
// their own: tens of thousands of pieces of a few KiB, taken and given back among pieces of
// megabytes, leave free space in which no large texture fits, and a heap is then made for one with
// hundreds of megabytes free (a drive as a Series S: 12 heaps made so with 600 to 870 MB free).
//
// The piece is the texture's private data, so it goes back to the allocator when the host destroys
// the texture, whoever held it last. It is held through a `Piece` of this file's, which counts what
// each heap of the pools holds: a heap goes back to the system only once it is empty, so the layer
// moves the textures out of the heaps that hold little (`larp_d3d12ma_sparse`,
// `larp_d3d12ma_relocate`, `crate::mips` `compact`), and those heaps empty. (LarpCity PR #5691.)
//
// No exception leaves this file: its functions are called from Rust, and an exception unwound
// across that boundary ends the process. The counts of the heaps grow a map and a vector, which may
// throw `std::bad_alloc` when the process is short of memory, as it is when the card is past its
// budget; each exported function catches what is thrown, gives back what it took (the allocator's
// allocation of a piece not yet held), and answers `E_OUTOFMEMORY` (`E_FAIL` for anything else),
// or for those that answer nothing, the empty answer. (LarpCity PR #5691.)
#include "D3D12MemAlloc.h"
#include "stream_trace.h"
#include "water.hpp"

#include <algorithm>
#include <atomic>
#include <mutex>
#include <shared_mutex>
#include <cstring>
#include <new>
#include <unordered_map>
#include <vector>

// For the tests (`texheap`): the next this many growths of the heaps' counts throw as an
// allocation that fails would. Zero otherwise. (LarpCity PR #5691.)
static std::atomic<int> fail_growths{0};

extern "C" void larp_d3d12ma_fail_growths(int count) { fail_growths = count; }

// Before each growth of the heaps' counts: throws where the tests asked it to.
static void growth() {
    int left = fail_growths.load();
    while (left > 0) {
        if (fail_growths.compare_exchange_weak(left, left - 1)) throw std::bad_alloc();
    }
}

// What `body` answers, or what it threw, as an HRESULT.
template <class Body>
static HRESULT guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return E_OUTOFMEMORY;
    } catch (...) {
        return E_FAIL;
    }
}

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

namespace D3D12MA {
// D3D12MemAlloc.cpp: the TLSF worst-case search narrowed to the lists that can hold the allocation.
extern std::atomic<bool> g_LarpTlsfNarrowSearch;
}

// `larp_d3d12ma_create`'s flags.
static const UINT32 LARP_D3D12MA_INFO_CACHE = 1;
static const UINT32 LARP_D3D12MA_NARROW_SEARCH = 2;
static const UINT32 LARP_D3D12MA_SHARED_TEXTURES = 4;
static const UINT32 LARP_D3D12MA_SHARED_LARGE = 8;
static const UINT32 LARP_D3D12MA_SEPARATE_XL = 16;
static const UINT32 LARP_D3D12MA_HIGH_WATER = 32;
static const UINT32 LARP_D3D12MA_BORROW = 64;

// A description as a key: every field, no padding.
struct InfoKey {
    UINT64 words[6];
    bool operator==(const InfoKey& other) const { return std::memcmp(words, other.words, sizeof words) == 0; }
};

struct InfoKeyHash {
    size_t operator()(const InfoKey& key) const {
        UINT64 h = 0xcbf29ce484222325ull;
        for (UINT64 w : key.words) {
            h ^= w;
            h *= 0x100000001b3ull;
            h ^= h >> 29;
        }
        return static_cast<size_t>(h);
    }
};

static InfoKey key_of(const D3D12_RESOURCE_DESC* d) {
    InfoKey k;
    k.words[0] = static_cast<UINT64>(d->Dimension) | static_cast<UINT64>(d->Layout) << 32;
    k.words[1] = d->Alignment;
    k.words[2] = d->Width;
    k.words[3] = static_cast<UINT64>(d->Height) | static_cast<UINT64>(d->DepthOrArraySize) << 32 |
                 static_cast<UINT64>(d->MipLevels) << 48;
    k.words[4] = static_cast<UINT64>(d->Format) | static_cast<UINT64>(d->Flags) << 32;
    k.words[5] = static_cast<UINT64>(d->SampleDesc.Count) | static_cast<UINT64>(d->SampleDesc.Quality) << 32;
    return k;
}

// The most descriptions kept; past it the cache starts again.
static const size_t INFO_KEPT = 16384;

struct Heaps {
    bool cache = false;
    bool borrow = false;
    UINT32 sharing = 0;
    std::shared_mutex infoLock;
    std::unordered_map<InfoKey, D3D12_RESOURCE_ALLOCATION_INFO, InfoKeyHash> infos;
    D3D12MA::Allocator* allocator;
    // Size-segregated pools to bound external fragmentation:
    // [0] medium non-RT (<= 1 MiB, 64 KiB aligned)       -> block / 2 (16 MiB on 8 GB, 32 MiB on 12+ GB)
    // [1] RT / DS targets (<= block)                      -> block     (32 MiB on 8 GB, 64 MiB on 12+ GB)
    // [2] tiny 4 KiB-aligned non-RT (<= 128 KiB)          -> block / 4 (8 MiB on 8 GB, 16 MiB on 12+ GB)
    // [3] large non-RT (1 MiB < size <= 4 MiB)            -> block / 2 (16 MiB on 8 GB, 32 MiB on 12+ GB)
    // [4] xlarge non-RT (> 4 MiB)                       -> block     (32 MiB on 8 GB, 64 MiB on 12+ GB)
    // In compact mode the xlarge pool still covers a full 4K BC7 mip chain (~21 MiB).
    // With larger blocks, non-RT textures above 16 MiB use dedicated heaps.
    D3D12MA::Pool* pools[5];
    UINT64 block;
    // Each pool's heap size, by pool.
    UINT64 sizes[5];
    // The bytes of pieces taken in each heap of the pools, by heap.
    // (LarpCity PR #5691.)
    std::mutex lock;
    struct Held {
        UINT64 taken;
        int pool;
        UINT32 trace_epoch;
    };
    std::unordered_map<ID3D12Heap*, Held> taken;
    // Under lock, including equal-size replacements and actual destruction
    // after GPU retirement. Rejected trial placements never become pieces.
    UINT64 revision[6] = {};
    // The optional explicit owner has no D3D12MA allocation underneath
    // it. Its capacity and occupancy are added to every budget exactly once.
    water::Arena water_pages;
    std::atomic<UINT64> sparse_scan{0};
    StreamEvent trace = nullptr;
    UINT32 trace_epoch = 0;
};

// Installed before publishing the allocator. The process holds the allocator
// and callback throughout the run. Snapshot calls run only on the trace worker.
extern "C" void larp_d3d12ma_trace(Heaps* heaps, StreamEvent callback) noexcept {
    heaps->trace = callback;
}

extern "C" HRESULT larp_d3d12ma_trace_stats(Heaps* heaps, UINT64* pairs) noexcept {
    return guarded([&]() -> HRESULT {
        for (int i = 0; i < 5; ++i) {
            D3D12MA::Statistics s = {};
            heaps->pools[i]->GetStatistics(&s);
            pairs[2*i] = s.BlockBytes;
            pairs[2*i+1] = s.AllocationBytes;
        }
        D3D12MA::Budget own = {};
        heaps->allocator->GetBudget(&own, nullptr);
        pairs[10] = own.Stats.BlockBytes;
        pairs[11] = own.Stats.AllocationBytes;
        if (heaps->water_pages.active) {
            std::lock_guard<std::mutex> g(heaps->lock);
            // PFSTRM03 folds explicit heaps into the physical pool 0
            // census. The requests and page events have their own IDs.
            pairs[0] += heaps->water_pages.capacity;
            pairs[1] += heaps->water_pages.live;
            pairs[10] += heaps->water_pages.capacity;
            pairs[11] += heaps->water_pages.live;
        }
        return S_OK;
    });
}

static const UINT64 MEDIUM_MOST = 1ULL << 20;   // 1 MiB
static const UINT64 LARGE_MOST  = 4ULL << 20;   // 4 MiB
static const UINT64 XLARGE_MOST = 16ULL << 20;  // 16 MiB

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

// The pool of a non-committed texture: targets apart, then by 4 KiB
// alignment and size.
static constexpr int pool_for(bool target, bool on_small, UINT64 size) {
    if (target) return 1;
    if (on_small) return 2;
    if (size <= MEDIUM_MOST) return 0;
    if (size <= LARGE_MOST) return 3;
    return 4;
}

// A single physical D3D12MA pool for compatible 64 KiB placements. Always
// use the selected pool for accounting, sparse scans and later relocations.
// Never reinterpret a target heap, a dedicated allocation or a 4 KiB page.
static constexpr int placement_pool(UINT64 block, UINT32 shared, bool target, bool on_small,
                                    UINT32 samples, UINT64 size, UINT64 alignment) {
    const UINT64 dedicated_above = target || block <= (32ULL << 20) ? block : XLARGE_MOST;
    if (size > dedicated_above || samples > 1) return -1;
    if (!target && !on_small && block >= (64ULL << 20) && alignment == D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT) {
        if (shared == LARP_D3D12MA_SHARED_TEXTURES) return 0;
        if (shared == LARP_D3D12MA_SHARED_LARGE && size > MEDIUM_MOST) return 3;
    }
    return pool_for(target, on_small, size);
}

static_assert(placement_pool(128ULL<<20, 4, false, false, 1, 16ULL<<20, 65536) == 0);
static_assert(placement_pool(128ULL<<20, 8, false, false, 1, 16ULL<<20, 65536) == 3);
static_assert(placement_pool(128ULL<<20, 8, false, false, 1, 1ULL<<20, 65536) == 0);
static_assert(placement_pool(128ULL<<20, 4, false, false, 1, 17ULL<<20, 65536) == -1);
static_assert(placement_pool(128ULL<<20, 4, false, false, 4, 8ULL<<20, 4194304) == -1);
static_assert(placement_pool(128ULL<<20, 4, false, true, 1, 65536, 4096) == 2);
static_assert(placement_pool(128ULL<<20, 4, true, false, 1, 8ULL<<20, 65536) == 1);
static_assert(placement_pool(32ULL<<20, 4, false, false, 1, 20ULL<<20, 65536) == 4);
static_assert(placement_pool(64ULL<<20, 0, false, false, 1, 2ULL<<20, 65536) == 3);

// A pool's heap size for pools of `block` bytes.
static UINT64 block_for_pool(UINT64 block, int pool) {
    const UINT64 tiny_block = block >= (16ULL << 20) ? (block / 4) : block;
    const UINT64 med_block  = block >= (16ULL << 20) ? (block / 2) : block;
    const UINT64 sizes[5] = { med_block, block, tiny_block, med_block, block };
    return sizes[pool];
}

// A texture's piece, as its private data: the allocator's allocation, and for a piece of a pool's
// heap its count in `Heaps::taken`, given back with the piece. (LarpCity PR #5691.)
struct Piece final : IUnknown {
    std::atomic<ULONG> refs{1};
    Heaps* heaps;
    union {
        D3D12MA::Allocation* allocation;
        water::Page* page;
    };
    ID3D12Heap* heap;
    UINT64 size;
    // The pool it is of; -1: a heap of its own.
    INT16 pool;
    UINT16 first = 0; // Explicit heap only, in 64 KiB units.
    UINT32 trace_id;

    explicit Piece(Heaps* h) noexcept
        : heaps(h), page(nullptr), heap(nullptr), size(0), pool(water::pool), trace_id(0) {}

    void attach(water::Page* p, UINT at, UINT64 bytes, StreamAttempt& attempt) noexcept {
        page = p;
        heap = p->heap;
        first = static_cast<UINT16>(at);
        size = bytes;
        if (heaps->revision[water::pool] != UINT64_MAX) ++heaps->revision[water::pool];
        trace_id = attempt.id;
        attempt.claimed(water::tag | p->serial, first * water::unit);
    }

    UINT64 offset() const noexcept {
        return pool == water::pool ? first * water::unit : allocation->GetOffset();
    }

    Piece(Heaps* h, D3D12MA::Allocation* a, int p, StreamAttempt& attempt)
        : heaps(h), allocation(a), heap(a->GetHeap()), size(a->GetSize()), pool(static_cast<INT16>(p)), trace_id(attempt.id) {
        if (pool >= 0) {
            std::lock_guard<std::mutex> g(heaps->lock);
            growth();
            Heaps::Held& held = heaps->taken[heap];
            held.taken += size;
            held.pool = pool;
            ++heaps->revision[pool];
            if (trace_id) {
                // An epoch ends when a heap becomes empty. The allocator can
                // retain an empty block. Only its own statistics count capacity.
                if (!held.trace_epoch) held.trace_epoch = ++heaps->trace_epoch;
                attempt.claimed(held.trace_epoch, a->GetOffset());
            }
        } else if (trace_id) {
            attempt.claimed(0, a->GetOffset());
        }
    }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** out) override {
        if (IsEqualIID(riid, IID_IUnknown)) {
            *out = static_cast<IUnknown*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG left = --refs;
        if (left == 0) {
            if (pool == water::pool) {
                water::Page* gone;
                {
                    std::lock_guard<std::mutex> g(heaps->lock);
                    if (trace_id) heaps->trace(5, trace_id, 0, 0);
                    gone = heaps->water_pages.release(page, first, size);
                    if (heaps->revision[water::pool] != UINT64_MAX) ++heaps->revision[water::pool];
                    if (trace_id && gone) heaps->trace(11, gone->serial, gone->bytes(), water::unit);
                }
                delete gone;
            } else {
                if (trace_id) heaps->trace(5, trace_id, 0, 0);
                if (pool >= 0) {
                    std::lock_guard<std::mutex> g(heaps->lock);
                    auto it = heaps->taken.find(heap);
                    if (it != heaps->taken.end()) {
                        it->second.taken -= (std::min)(it->second.taken, size);
                        if (it->second.taken == 0) heaps->taken.erase(it);
                        ++heaps->revision[pool];
                    }
                }
                allocation->Release();
            }
            if (trace_id) heaps->trace(6, trace_id, 0, 0);
            delete this;
        }
        return left;
    }
};

// The piece holding `allocation`, of `pool`; none where it could not be made (its count in
// `Heaps::taken`, or the piece itself, wanted memory there was not), and the allocation is then
// given back, as nothing holds it. Throws nothing.
static Piece* piece_for(Heaps* heaps, D3D12MA::Allocation* allocation, int pool, StreamAttempt& attempt) noexcept {
    try {
        return new Piece(heaps, allocation, pool, attempt);
    } catch (...) {
        // A constructor that throws leaves no count behind: the map's growth is the last step.
        allocation->Release();
        return nullptr;
    }
}

// The piece `texture` holds, with a reference; none for a texture not placed here.
static Piece* piece_of(ID3D12Resource* texture) {
    IUnknown* held = nullptr;
    UINT size = sizeof(held);
    if (FAILED(texture->GetPrivateData(PIECE, &size, &held)) || size != sizeof(held) || !held) return nullptr;
    return static_cast<Piece*>(held);
}

// The allocator and its size-segregated pools of heaps.
static HRESULT create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, UINT32 flags, Heaps** heaps) {
    D3D12MA::ALLOCATOR_DESC desc = {};
    desc.pDevice = device;
    desc.pAdapter = adapter;
    // A heap is not zeroed at its making: a piece holds what the texture before it held anyway.
    desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
    Heaps* made = new Heaps();
    made->allocator = nullptr;
    for (D3D12MA::Pool*& pool : made->pools) pool = nullptr;
    made->block = block;
    made->cache = (flags & LARP_D3D12MA_INFO_CACHE) != 0;
    made->sharing = flags & (LARP_D3D12MA_SHARED_TEXTURES | LARP_D3D12MA_SHARED_LARGE);
    made->borrow = (flags & LARP_D3D12MA_BORROW) && block == 32 * water::MiB && !made->sharing;
    made->water_pages.active = (flags & LARP_D3D12MA_HIGH_WATER) && !made->sharing &&
                               !(flags & LARP_D3D12MA_SEPARATE_XL) && block == 128 * water::MiB;
    D3D12MA::g_LarpTlsfNarrowSearch.store((flags & LARP_D3D12MA_NARROW_SEARCH) != 0, std::memory_order_relaxed);
    for (int i = 0; i < 5; ++i) made->sizes[i] = block_for_pool(block, i);
    // Independent control for the role of growth granularity. Keep the
    // original size segregation, spare policy and RT/depth block size.
    if ((flags & LARP_D3D12MA_SEPARATE_XL) && block == (128ULL << 20))
        made->sizes[4] = 64ULL << 20;
    HRESULT hr = D3D12MA::CreateAllocator(&desc, &made->allocator);
    for (int i = 0; SUCCEEDED(hr) && i < 5; ++i) {
        D3D12MA::POOL_DESC pool = {};
        pool.Flags = D3D12MA_RECOMMENDED_POOL_FLAGS;
        pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        pool.HeapFlags = holds(i == 1) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        pool.BlockSize = made->sizes[i];
        hr = made->allocator->CreatePool(&pool, &made->pools[i]);
    }
    if (FAILED(hr)) {
        for (D3D12MA::Pool* pool : made->pools)
            if (pool) pool->Release();
        if (made->allocator) made->allocator->Release();
        delete made;
        return hr;
    }
    *heaps = made;
    return S_OK;
}

extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, UINT32 flags, Heaps** heaps) {
    *heaps = nullptr;
    return guarded([&] { return create(device, adapter, block, flags, heaps); });
}

// The most a texture takes at the default alignment for the small alignment to be asked for it.
// The host allows 4 KiB for a texture whose most detailed level is 64 KiB at most, and such a
// texture with all its levels takes under 128 KiB; the device says whether one asked is allowed.
static const UINT64 SMALL_MOST = 128 << 10;

// DirectX-Headers exposes the COM return buffer explicitly on Windows GNU.
static D3D12_RESOURCE_ALLOCATION_INFO ask_device(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info;
    return *device->GetResourceAllocationInfo(&info, 0, 1, desc);
#endif
}

// What `desc` takes: kept by description with the cache (answers the device refused are not kept).
static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(Heaps* heaps, ID3D12Device* device,
                                                      const D3D12_RESOURCE_DESC* desc) {
    if (!heaps->cache) return ask_device(device, desc);
    const InfoKey key = key_of(desc);
    {
        std::shared_lock<std::shared_mutex> read(heaps->infoLock);
        auto found = heaps->infos.find(key);
        if (found != heaps->infos.end()) return found->second;
    }
    const D3D12_RESOURCE_ALLOCATION_INFO info = ask_device(device, desc);
    if (info.SizeInBytes == UINT64_MAX) return info;
    try {
        std::unique_lock<std::shared_mutex> write(heaps->infoLock);
        if (heaps->infos.size() >= INFO_KEPT) heaps->infos.clear();
        heaps->infos.emplace(key, info);
    } catch (...) {
        // Not kept: asked again next time.
    }
    return info;
}

// The cache's answer for `desc` against the device's: for the layer's tests.
extern "C" int larp_d3d12ma_info_key_equal(const D3D12_RESOURCE_DESC* a, const D3D12_RESOURCE_DESC* b) {
    return key_of(a) == key_of(b) ? 1 : 0;
}

// What `desc` takes placed on 4 KiB, where that is allowed and is less than `whole` (what it takes
// at the default alignment): `desc` then names that alignment, as the placed texture's description
// must. Not for a target (the host allows those only the default) nor a texture of several samples.
// A host that cannot place on 4 KiB answers with the default alignment, with a size made larger so
// that it can align the texture itself (vkd3d-proton, where the driver wants more), or with no
// size: each leaves `desc` as it was.
static bool on_4k(Heaps* heaps, ID3D12Device* device, D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* whole) {
    if (whole->SizeInBytes > SMALL_MOST || desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = allocation_info(heaps, device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

// A texture of `desc` in `state` placed at `piece`, which it holds from then on; the piece is given
// back where it cannot be made. (LarpCity PR #5691.)
static HRESULT made_at(Heaps* heaps, ID3D12Device* device, Piece* piece, const D3D12_RESOURCE_DESC* desc,
                       D3D12_RESOURCE_STATES state, ID3D12Resource** texture) {
    (void)heaps;
    *texture = nullptr;
    HRESULT hr = device->CreatePlacedResource(piece->heap, piece->offset(), desc, state, nullptr,
                                              IID_PPV_ARGS(texture));
    if (SUCCEEDED(hr)) hr = (*texture)->SetPrivateDataInterface(PIECE, piece);
    if (piece->trace_id) heaps->trace(SUCCEEDED(hr) ? 3 : 4, piece->trace_id, 0, 0);
    if (FAILED(hr) && *texture) {
        // A failed private-data attachment must not free a range until
        // the unpublished resource over that range is gone.
        (*texture)->Release();
        *texture = nullptr;
    }
    piece->Release();
    return hr;
}

// Reserve the interval before the resource is made. A movement never
// reaches the growth path. All operations after claiming a slot under
// the lock are nonthrowing, including the ownership transfer to Piece.
static HRESULT water_reserve(Heaps* heaps, ID3D12Device* device, Piece& piece,
                             StreamAttempt& attempt, UINT64 bytes, const water::Page* from,
                             BOOL grow, UINT32& how) {
    auto& arena = heaps->water_pages;
    auto reuse = [&]() noexcept {
        UINT at = 0;
        if (auto* page = arena.reserve(bytes, at, from)) {
            piece.attach(page, at, bytes, attempt);
            return true;
        }
        return false;
    };
    {
        std::lock_guard<std::mutex> g(heaps->lock);
        if (reuse()) return S_OK;
        if (from) return S_FALSE;
    }

    // A competing maker can have supplied room while this one waited.
    // Never enter D3D while holding the occupancy lock. Declare the
    // temporary owner first so even failed validation releases after
    // the growth lock, including on an exception.
    std::unique_ptr<water::Page> fresh;
    std::lock_guard<std::mutex> maker(arena.growth_lock);
    UINT64 size;
    {
        std::lock_guard<std::mutex> g(heaps->lock);
        if (reuse()) return S_OK;
        size = water::page_bytes(arena.live, bytes);
        if (!arena.can_grow(size)) return E_OUTOFMEMORY;
    }
    fresh.reset(new (std::nothrow) water::Page());
    if (!fresh) return E_OUTOFMEMORY;
    HRESULT hr = fresh->make(device, size);
    if (FAILED(hr)) return hr;
    {
        std::lock_guard<std::mutex> g(heaps->lock);
        if (!arena.append(fresh.get(), bytes)) return E_OUTOFMEMORY;
        water::Page* page = fresh.release();
        if (attempt.id) heaps->trace(10, page->serial, size, water::unit);
        piece.attach(page, 0, bytes, attempt);
    }
    // As in the fixed pools: when over budget, first look without
    // creating any heap, then report a necessary growth to cardmem.
    if (!grow) how = 1;
    return S_OK;
}

static HRESULT water_place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                           const D3D12_RESOURCE_ALLOCATION_INFO& info, D3D12_RESOURCE_STATES state,
                           BOOL grow, const water::Page* from, ID3D12Resource** texture, UINT32& how) {
    StreamAttempt attempt(heaps->trace, water::trace_pool, info, from != nullptr);
    growth();
    std::unique_ptr<Piece> piece(new (std::nothrow) Piece(heaps));
    if (!piece) return E_OUTOFMEMORY;
    const HRESULT hr = water_reserve(heaps, device, *piece, attempt, info.SizeInBytes, from, grow, how);
    if (hr != S_OK) return hr;
    // There can be no alias with a live texture. Even a failed creation
    // retains its range until made_at has released its temporary resource.
    return made_at(heaps, device, piece.release(), desc, state, texture);
}

// Do not open a fresh block or use a large free area for a smaller class.
// Accept only a live XL block where the remaining total after the claim
// is smaller than any XL piece. Occupancy is a conservative hint here.
// Concurrent claims or retirements can change the fit, but D3D12MA already
// owns the exact interval and concurrent callers cannot take it again.
static bool near_full(Heaps* heaps, D3D12MA::Allocation* allocation) noexcept {
    ID3D12Heap* heap = allocation->GetHeap();
    const UINT64 bytes = allocation->GetSize();
    return guarded([&]() -> HRESULT {
        std::unique_lock<std::mutex> lock(heaps->lock, std::try_to_lock);
        if (!lock.owns_lock()) return S_FALSE;
        auto it = heaps->taken.find(heap);
        if (it == heaps->taken.end() || it->second.pool != 4) return S_FALSE;
        return it->second.taken + bytes >= heaps->sizes[4] - LARGE_MOST ? S_OK : S_FALSE;
    }) == S_OK;
}

// Under pressure try one compatible non-RT XL placement before mandatory
// growth. The physical pool owns the piece through compaction and release.
static HRESULT allocate_fixed(Heaps* heaps, int source, const D3D12_RESOURCE_ALLOCATION_INFO* info,
                              BOOL grow, D3D12MA::Allocation** allocation, int& physical, UINT32& how) {
    physical = source;
    D3D12MA::ALLOCATION_DESC in = {};
    in.CustomPool = heaps->pools[source];
    in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY |
               (grow ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE);
    HRESULT hr = heaps->allocator->AllocateMemory(&in, info, allocation);
    if (SUCCEEDED(hr) || grow) return hr;
    if (heaps->borrow && hr == E_OUTOFMEMORY && (source == 0 || source == 3) &&
        info->Alignment == D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT) {
        in.CustomPool = heaps->pools[4];
        how |= 8;
        hr = heaps->allocator->AllocateMemory(&in, info, allocation);
        if (SUCCEEDED(hr)) {
            if (near_full(heaps, *allocation)) {
                physical = 4;
                return hr;
            }
            (*allocation)->Release();
            *allocation = nullptr;
            how |= 16;
        }
        in.CustomPool = heaps->pools[source];
    }
    in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY;
    how |= 1;
    return heaps->allocator->AllocateMemory(&in, info, allocation);
}

// Aggregate the tracked nonempty XL heaps. The number includes pieces
// not yet published and excludes transient reservations before piece_for.
// Never walk D3D12MA, invoke callbacks, or wait for a producer here.
extern "C" UINT32 larp_d3d12ma_borrow_space(Heaps* heaps, UINT64* active, UINT64* holes, UINT64* pinned) noexcept {
    return guarded([&]() -> HRESULT {
        if (!heaps->borrow) return S_FALSE;
        std::unique_lock<std::mutex> lock(heaps->lock, std::try_to_lock);
        if (!lock.owns_lock()) return S_FALSE;
        *active = *holes = *pinned = 0;
        for (const auto& row : heaps->taken) {
            const auto& held = row.second;
            if (held.pool != 4) continue;
            *active += heaps->sizes[held.pool];
            *holes += heaps->sizes[held.pool] - held.taken;
            // Every native XL piece exceeds LARGE_MOST. This lower bound
            // misses blocks with more than 4 MiB in borrowers alone.
            if (held.taken <= LARGE_MOST) ++*pinned;
        }
        return S_OK;
    }) == S_OK;
}

// A texture of `desc` in `state`, placed in a piece of `info`'s size and alignment (what the device
// answered for `desc`) of a heap, of the pool of the textures on 4 KiB with `on_small`; `how` as
// `larp_d3d12ma_texture`'s, without the 4.
static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, D3D12_RESOURCE_STATES state, BOOL grow,
                     ID3D12Resource** texture, UINT32* how) {
    *texture = nullptr;
    *how = 0;
    const bool target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* allocation = nullptr;
    HRESULT hr;
    const int pool = placement_pool(heaps->block, heaps->sharing, target, on_small,
                                    desc->SampleDesc.Count, info->SizeInBytes, info->Alignment);
    if (heaps->water_pages.active && pool >= 0 &&
        water::eligible(heaps->block, target, on_small, desc->SampleDesc.Count, info->SizeInBytes, info->Alignment)) {
        hr = guarded([&] {
            return water_place(heaps, device, desc, *info, state, grow, nullptr, texture, *how);
        });
        if (hr == S_OK) return S_OK;
        // Finish the failed attempt completely before retrying in its
        // normal physical class. No change to the mandatory fallback.
        *how = 0;
    }
    StreamAttempt attempt(heaps->trace, pool, *info);
    if (pool < 0) {
        D3D12MA::ALLOCATION_DESC own = {};
        own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
        own.ExtraHeapFlags = holds(target);
        own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
        hr = heaps->allocator->AllocateMemory(&own, info, &allocation);
        *how = 2;
    } else {
        int physical;
        hr = allocate_fixed(heaps, pool, info, grow, &allocation, physical, *how);
        if (SUCCEEDED(hr) && physical != pool) {
            // Keep the primary attempt pending throughout. On success its
            // destructor records cancellation and the physical claim is
            // the only live owner in the trace and occupancy table.
            StreamAttempt borrowed(heaps->trace, physical, *info);
            Piece* piece = piece_for(heaps, allocation, physical, borrowed);
            if (piece && SUCCEEDED(made_at(heaps, device, piece, desc, state, texture))) return S_OK;
            // The unpublished resource and its piece have been released.
            // Preserve the ordinary mandatory allocation on any failure.
            allocation = nullptr;
            *how |= 1 | 32;
            hr = allocate_fixed(heaps, pool, info, TRUE, &allocation, physical, *how);
        }
    }
    if (FAILED(hr)) return hr;
    Piece* piece = piece_for(heaps, allocation, pool, attempt);
    if (!piece) return E_OUTOFMEMORY;
    return made_at(heaps, device, piece, desc, state, texture);
}

// A texture of `asked` in `state`, placed in a piece of a heap; `bytes` is the piece's size. With
// `grow` its pool may make a heap for it; without, it is placed in the heaps there are, and only
// where none has room is a heap made all the same (`how` 1: the texture is needed). A texture
// larger than a heap gets a heap of its own (`how` 2). `how` has 4 added for a texture placed on
// 4 KiB, and `saved` is what that took less than the default alignment would have. A texture the
// device said it places on 4 KiB and then does not is placed at the default alignment.
// Bits 3..5 mark a no-growth probe, rejected fit, failed borrowed publication.
static HRESULT texture_placed(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                              D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                              UINT64* bytes, UINT32* how, UINT64* saved) {
    D3D12_RESOURCE_DESC desc = *asked;
    const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(heaps, device, &desc);
    if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
    D3D12_RESOURCE_ALLOCATION_INFO info = whole;
    if (on_4k(heaps, device, &desc, &info)) {
        *bytes = info.SizeInBytes;
        if (SUCCEEDED(place(heaps, device, &desc, &info, true, state, grow, texture, how))) {
            *how += 4;
            *saved = whole.SizeInBytes - info.SizeInBytes;
            return S_OK;
        }
        desc.Alignment = 0;
    }
    *bytes = whole.SizeInBytes;
    return place(heaps, device, &desc, &whole, false, state, grow, texture, how);
}

extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                                           UINT64* bytes, UINT32* how, UINT64* saved) {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    *bytes = 0;
    return guarded([&] { return texture_placed(heaps, device, asked, state, grow, texture, bytes, how, saved); });
}

// The bytes of the allocator's heaps of the card's own memory, and those of them in pieces taken (the
// allocator's own counts; no pass over its heaps).
extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) {
    D3D12MA::Budget own = {};
    heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
    if (heaps->water_pages.active) {
        guarded([&]() -> HRESULT {
            std::lock_guard<std::mutex> g(heaps->lock);
            *all += heaps->water_pages.capacity;
            *taken += heaps->water_pages.live;
            return S_OK;
        });
    }
}

// Where `texture`'s piece lies: its heap (as a number; 0 for a texture with a heap of its own or not
// placed here), the bytes taken in that heap, and the heap's size. (LarpCity PR #5691.)
extern "C" void larp_d3d12ma_where(Heaps* heaps, ID3D12Resource* texture, UINT64* heap, UINT64* taken, UINT64* size) {
    *heap = 0;
    *taken = 0;
    *size = 0;
    Piece* piece = piece_of(texture);
    if (!piece) return;
    // A lock that cannot be taken answers as for a texture not placed here.
    guarded([&]() -> HRESULT {
        if (piece->heaps != heaps) return E_FAIL;
        if (piece->pool == water::pool) {
            std::lock_guard<std::mutex> g(heaps->lock);
            *heap = reinterpret_cast<UINT64>(piece->heap);
            *taken = piece->page->taken();
            *size = piece->page->bytes();
        } else if (piece->pool >= 0) {
            std::lock_guard<std::mutex> g(heaps->lock);
            auto it = heaps->taken.find(piece->heap);
            *heap = reinterpret_cast<UINT64>(piece->heap);
            *taken = it == heaps->taken.end() ? 0 : it->second.taken;
            *size = heaps->sizes[piece->pool];
        }
        return S_OK;
    });
    piece->Release();
}

// Read-only high_water survey. The numeric heap identity matches the
// existing Hosted::heap() token. It is compared only between two matching
// revisions, never dereferenced, retained between calls or logged. Serial
// numbers, unlike pointer values, are never reused. No device or trace
// calls while holding the occupancy lock.
struct WaterSurvey {
    UINT64 identity;
    UINT32 serial;
    UINT16 units, used;
    UINT16 spans[water::max_slots];
};
static_assert(sizeof(WaterSurvey) == 2064);

extern "C" UINT32 larp_d3d12ma_water_survey(
    Heaps* heaps, WaterSurvey* rows, UINT32 capacity, UINT64* revision, UINT32* count) noexcept {
    const HRESULT result = guarded([&]() -> HRESULT {
        if (!heaps || !revision || !count || !heaps->water_pages.active) return E_FAIL;
        std::unique_lock<std::mutex> lock(heaps->lock, std::try_to_lock);
        if (!lock.owns_lock()) return S_FALSE;
        const auto& arena = heaps->water_pages;
        if (arena.count > water::max_pages || (rows && capacity < arena.count)) return E_FAIL;
        if (rows) {
            for (UINT i = 0; i < arena.count; ++i) {
                const water::Page* p = arena.pages[i];
                if (!p || !p->heap || !p->serial || !p->slots.units ||
                    p->slots.units > water::max_slots || p->slots.used > p->slots.units)
                    return E_FAIL;
                auto& row = rows[i];
                row.identity = reinterpret_cast<UINT64>(p->heap);
                row.serial = p->serial;
                row.units = static_cast<UINT16>(p->slots.units);
                row.used = static_cast<UINT16>(p->slots.used);
                std::memcpy(row.spans, p->slots.spans, sizeof(row.spans));
            }
        }
        *revision = heaps->revision[water::pool];
        *count = arena.count;
        return S_OK;
    });
    return result == S_OK ? 1u : 0u;
}

// Passive cold-page forecast. Rust owns MIPS exclusively at admission. This
// single try_lock is the final closure check, never a wait for a producer.
// No callbacks, allocation, device calls or releases under this lock.
// Serial 0 reads counters only, outside MIPS. Never reserve or move a slot.
extern "C" UINT32 larp_d3d12ma_water_watch(
    Heaps* heaps, UINT64 revision, UINT32 serial, UINT64 identity,
    UINT32 units, UINT32 used, UINT64* totals) noexcept {
    const HRESULT result = guarded([&]() -> HRESULT {
        if (!heaps || !heaps->water_pages.active) return E_FAIL;
        std::unique_lock<std::mutex> lock(heaps->lock, std::try_to_lock);
        if (!lock.owns_lock()) return S_FALSE;
        auto& arena = heaps->water_pages;
        if (!serial && totals) {
            std::memcpy(totals, arena.watches.totals, sizeof(arena.watches.totals));
            return S_OK;
        }
        if (!serial || totals || !used || !units || used > units || !identity ||
            !arena.spare || arena.spare->slots.used || revision == UINT64_MAX ||
            revision != heaps->revision[water::pool]) return S_FALSE;
        for (UINT i = 0; i < arena.count; ++i) {
            auto* p = arena.pages[i];
            if (p->serial == serial && reinterpret_cast<UINT64>(p->heap) == identity &&
                p->slots.units == units && p->slots.used == used &&
                arena.watches.record(p->watched, water::Watches::Begin, p->bytes()))
                return S_OK;
        }
        return S_FALSE;
    });
    return result == S_OK ? 1u : 0u;
}

// Supplemental results for the synchronous texheap calls. Keep their ABI
// intact. Each caller (submission or worker) copies its own snapshot before
// another scan. No resource or allocator pointers escape in the snapshot.
struct SparseStats {
    UINT64 pooled, taken, page;
    UINT64 revisions[64]; // one per returned heap, up to mips::COMPACT_HEAPS
    UINT64 evacuable[64]; // occupied bytes, or zero if fuller heaps lack aggregate space
};
static thread_local SparseStats last_sparse;
extern "C" BOOL larp_d3d12ma_sparse_stats(UINT64* pooled, UINT64* taken, UINT64* page, UINT64* revisions, UINT64 count) noexcept {
    if (count > 64) return FALSE;
    *pooled = last_sparse.pooled;
    *taken = last_sparse.taken;
    *page = last_sparse.page;
    std::copy_n(last_sparse.revisions, count, revisions);
    return TRUE;
}

// A priority hint only. The destination still needs an actual contiguous
// allocation and a fresh density check in relocate().
extern "C" void larp_d3d12ma_sparse_occupancy(UINT64* occupied, UINT64 count) noexcept {
    if (count <= 64) std::copy_n(last_sparse.evacuable, count, occupied);
}

struct PoolSpace {
    UINT64 pooled, taken, elsewhere, revision;
    bool sparse;
    constexpr bool movable() const { return sparse && elsewhere != 0; }
};
static_assert(!PoolSpace{100, 20, 0, 0, true}.movable());
static_assert(!PoolSpace{100, 80, 20, 0, false}.movable());
static_assert(PoolSpace{200, 100, 20, 0, true}.movable());

// The last page can be short. Keep it separate so a permanently blocked
// prefix cannot consume the refusal budget again before the tail is tried.
extern "C" UINT64 larp_d3d12ma_sparse_page(UINT64 scan, UINT64 count, UINT64 cap) noexcept {
    if (!cap || count <= cap) return 0;
    return scan % (1 + (count - 1) / cap);
}

// JamesCicada #1675 and hodenbaer #1580. Only a pool with both a sparse
// source and space in a fuller heap can contribute to the fragmentation
// gate. Empty retained heaps are absent from taken and cannot absorb moves.
extern "C" void larp_d3d12ma_sparse(Heaps* heaps, UINT64 most, UINT64* sparse, UINT64 cap, UINT64* count, UINT64* free) {
    *count = 0;
    *free = 0;
    last_sparse = {};
    guarded([&]() -> HRESULT {
        struct Candidate { UINT64 taken, heap; int pool; bool whole = false; };
        std::vector<Candidate> found;
        std::vector<water::Survey> pages;
        if (heaps->water_pages.active) {
            growth();
            pages.reserve(water::max_pages);
        }
        PoolSpace pools[6] = {};
        {
            std::lock_guard<std::mutex> g(heaps->lock);
            auto include = [&](int index, ID3D12Heap* heap, UINT64 taken, UINT64 size) {
                auto& pool = pools[index];
                pool.pooled += size;
                pool.taken += taken;
                pool.revision = heaps->revision[index];
                if (taken * 1000 <= size * most) {
                    growth();
                    found.push_back({taken, reinterpret_cast<UINT64>(heap), index});
                    pool.sparse = true;
                } else {
                    pool.elsewhere += size - (std::min)(taken, size);
                }
            };
            for (const auto& [heap, held] : heaps->taken) {
                if (held.pool != 1) include(held.pool, heap, held.taken, heaps->sizes[held.pool]);
            }
            // Capture immutable geometry with its revision, then compare
            // pages without holding up placements or COM releases.
            pools[water::pool].revision = heaps->revision[water::pool];
            for (UINT i = 0; i < heaps->water_pages.count; ++i) {
                const auto* page = heaps->water_pages.pages[i];
                if (page->slots.used)
                    pages.emplace_back(reinterpret_cast<UINT64>(page->heap), page->slots, most);
            }
        }
        // Only pages joined by a possible transfer contribute to the
        // explicit fragmentation gate. Count each sink's free bytes once,
        // even if it could take pieces from multiple sparse sources.
        water::match_pages(pages.data(), static_cast<UINT>(pages.size()));
        for (const auto& page : pages) {
            if (!page.participates) continue;
            auto& pool = pools[water::pool];
            pool.pooled += page.units * water::unit;
            pool.taken += page.used * water::unit;
            if (page.sparse) {
                growth();
                found.push_back({page.used * water::unit, page.heap, water::pool, page.whole});
                pool.sparse = true;
            } else {
                pool.elsewhere += (page.units - page.used) * water::unit;
            }
        }
        std::sort(found.begin(), found.end(), [](const Candidate& a, const Candidate& b) {
            return a.taken < b.taken || (a.taken == b.taken && a.heap < b.heap);
        });
        for (const auto& pool : pools) {
            if (!pool.movable()) continue;
            *free += pool.elsewhere;
            last_sparse.pooled += pool.pooled;
            last_sparse.taken += pool.taken;
        }
        // Page only eligible sources. Preserve the diagnostic list when
        // no pool has room (Rust requires nonzero free space to proceed).
        if (*free) {
            found.erase(std::remove_if(found.begin(), found.end(), [&](const Candidate& c) {
                return !pools[c.pool].movable();
            }), found.end());
        }
        if (cap && found.size() > cap) {
            const auto scan = heaps->sparse_scan.fetch_add(1, std::memory_order_relaxed);
            last_sparse.page = larp_d3d12ma_sparse_page(scan, found.size(), cap);
        }
        for (UINT64 i = last_sparse.page * cap; i < found.size() && *count < cap; ++i) {
            const auto& c = found[i];
            if (*count < 64) {
                last_sparse.revisions[*count] = pools[c.pool].revision;
                if (c.pool == water::pool ? c.whole : c.taken <= pools[c.pool].elsewhere)
                    last_sparse.evacuable[*count] = c.taken;
            }
            sparse[(*count)++] = c.heap;
        }
        return S_OK;
    });
}

// Only the two expected allocator outcomes are safe to remember.
// Everything else (including driver OOM during resource creation) retries.
enum class Refusal : UINT32 { Other = 0, NoFit = 1, Rejected = 2 };
static thread_local Refusal last_refusal;
extern "C" UINT32 larp_d3d12ma_last_refusal() noexcept {
    return static_cast<UINT32>(last_refusal);
}

static constexpr bool fuller(UINT64 there, UINT64 here) { return here != 0 && there > here; }
static_assert(!fuller(10, 10) && !fuller(0, 10) && fuller(11, 10));

// A texture like `old` (its description and pool) in `state`, placed in the free space of a heap
// there is that holds more than `old`'s heap holds: no heap is made for it. `old` is left as it is;
// the caller copies it into the new texture and lets it go. Fails (E_FAIL) where there is no such
// place, or `old` was not placed in a pool's heap. (LarpCity PR #5691.)
static HRESULT relocate(Heaps* heaps, ID3D12Device* device, ID3D12Resource* old, D3D12_RESOURCE_STATES state,
                       ID3D12Resource** texture, UINT64* bytes, Refusal& refusal) {
    // Keep the source Piece pinned across the size query and reservation,
    // independently of the caller's reference to the source texture.
    auto release = [](Piece* p) { p->Release(); };
    std::unique_ptr<Piece, decltype(release)> from(piece_of(old), release);
    if (!from || from->heaps != heaps) return E_FAIL;
    const int pool = from->pool;
    ID3D12Heap* const old_heap = from->heap;
    if (pool < 0 || pool == 1) return E_FAIL;
#if defined(_MSC_VER) || !defined(_WIN32)
    const D3D12_RESOURCE_DESC desc = old->GetDesc();
#else
    D3D12_RESOURCE_DESC desc;
    old->GetDesc(&desc);
#endif
    const D3D12_RESOURCE_ALLOCATION_INFO info = allocation_info(heaps, device, &desc);
    if (info.SizeInBytes == UINT64_MAX || info.SizeInBytes == 0) return E_FAIL;
    if (pool == water::pool) {
        const bool target = (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET |
                                           D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
        if (!heaps->water_pages.active || info.SizeInBytes != from->size ||
            !water::eligible(heaps->block, target, false, desc.SampleDesc.Count, info.SizeInBytes, info.Alignment))
            return E_FAIL;
        UINT32 how = 0;
        const HRESULT moved = water_place(heaps, device, &desc, info, state, FALSE, from->page, texture, how);
        if (moved == S_FALSE) {
            // A deterministic no-fit for this revision. Driver and
            // bookkeeping failures remain retryable.
            refusal = Refusal::NoFit;
            return E_FAIL;
        }
        if (moved == S_OK) *bytes = info.SizeInBytes;
        return moved;
    }
    D3D12MA::ALLOCATION_DESC in = {};
    in.CustomPool = heaps->pools[pool];
    in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY | D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
    D3D12MA::Allocation* allocation = nullptr;
    StreamAttempt attempt(heaps->trace, pool, info, true);
    HRESULT hr = heaps->allocator->AllocateMemory(&in, &info, &allocation);
    if (FAILED(hr)) {
        if (hr == E_OUTOFMEMORY) refusal = Refusal::NoFit; // NEVER_ALLOCATE
        return hr;
    }
    // Only into a heap that holds more than the one it leaves, or the move frees nothing.
    bool denser = false;
    try {
        if (allocation->GetHeap() != old_heap) {
            std::lock_guard<std::mutex> g(heaps->lock);
            auto at = heaps->taken.find(allocation->GetHeap());
            auto was = heaps->taken.find(old_heap);
            const UINT64 there = at == heaps->taken.end() ? 0 : at->second.taken;
            const UINT64 here = was == heaps->taken.end() ? 0 : was->second.taken;
            denser = fuller(there, here);
        }
    } catch (...) {
        // Nothing holds the allocation yet.
        allocation->Release();
        throw;
    }
    if (!denser) {
        refusal = Refusal::Rejected;
        allocation->Release();
        return E_FAIL;
    }
    *bytes = allocation->GetSize();
    Piece* piece = piece_for(heaps, allocation, pool, attempt);
    if (!piece) {
        *bytes = 0;
        return E_OUTOFMEMORY;
    }
    return made_at(heaps, device, piece, &desc, state, texture);
}

extern "C" HRESULT larp_d3d12ma_relocate(Heaps* heaps, ID3D12Device* device, ID3D12Resource* old,
                                         D3D12_RESOURCE_STATES state, ID3D12Resource** texture, UINT64* bytes) {
    *texture = nullptr;
    *bytes = 0;
    Refusal refusal = Refusal::Other;
    HRESULT hr = guarded([&] { return relocate(heaps, device, old, state, texture, bytes, refusal); });
    last_refusal = refusal;
    if (FAILED(hr)) *bytes = 0;
    return hr;
}

// The pools' heaps: their count and bytes (a pass over them, for a line said now and then). What
// `larp_d3d12ma_bytes` counts beyond these bytes is in heaps of one texture.
extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) {
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        D3D12MA::Statistics s = {};
        pool->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
    if (heaps->water_pages.active) {
        guarded([&]() -> HRESULT {
            std::lock_guard<std::mutex> g(heaps->lock);
            *count += heaps->water_pages.count;
            *bytes += heaps->water_pages.capacity;
            return S_OK;
        });
    }
}
