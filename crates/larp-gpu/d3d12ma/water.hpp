// Explicit non-target texture heaps for LARP_STREAM_UNIFIED=high_water.
// Only shim.cpp owns this header. No D3D12MA internals or fixed pool
// allocations are shared with these heaps. The same Piece and final COM
// release that own ordinary placements own each occupied range here.
#pragma once

#include <memory>
#include <mutex>

namespace water {
constexpr UINT64 MiB = 1ULL << 20;
constexpr UINT64 unit = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
constexpr UINT64 large = 64 * MiB;
constexpr UINT64 high = 1024 * MiB;
constexpr UINT64 maximum = 4096 * MiB;
constexpr UINT max_pages = 256;
constexpr UINT max_slots = static_cast<UINT>(large / unit);
constexpr UINT absent = max_slots;
constexpr int pool = 5; // Internal only, after the five fixed pools. Dedicated stays -1.
constexpr int trace_pool = 6; // Trace pool 5 already means dedicated.
constexpr UINT64 tag = 1ULL << 63;

constexpr bool eligible(UINT64 block, bool target, bool on_small, UINT samples, UINT64 bytes, UINT64 alignment) {
    return block == 128 * MiB && !target && !on_small && samples == 1 && alignment == unit &&
           bytes != 0 && bytes <= 16 * MiB && bytes % unit == 0;
}

// Same online decision as scripts/native/stream/cohorts.hpp, policy 2.
// The triggering request isn't part of the current live-byte count.
constexpr UINT64 page_bytes(UINT64 live, UINT64 bytes) {
    if (!bytes || bytes > 16 * MiB || bytes % unit) return 0;
    if (live < high) return large;
    const UINT64 n = 8 * MiB / bytes;
    return n ? n * bytes : bytes;
}

static_assert(eligible(128 * MiB, false, false, 1, 16 * MiB, unit));
static_assert(!eligible(64 * MiB, false, false, 1, MiB, unit));
static_assert(!eligible(128 * MiB, true, false, 1, MiB, unit));
static_assert(!eligible(128 * MiB, false, true, 1, MiB, unit));
static_assert(!eligible(128 * MiB, false, false, 4, MiB, unit));
static_assert(!eligible(128 * MiB, false, false, 1, MiB, 4096));
static_assert(!eligible(128 * MiB, false, false, 1, 16 * MiB + unit, unit));
static_assert(page_bytes(high - unit, 5 * MiB) == 64 * MiB);
static_assert(page_bytes(high, 5 * MiB) == 5 * MiB);
static_assert(page_bytes(high, 3 * MiB) == 6 * MiB);
static_assert(page_bytes(high, 16 * MiB) == 16 * MiB);
static_assert(page_bytes(high, unit) == 8 * MiB);
static_assert(!page_bytes(high, 0) && !page_bytes(high, unit - 1));

// Lengths in 64 KiB units at the start of each occupied interval. Walk
// monotonically, skipping the occupied spans. No per-request allocation,
// sorting or resizing. A page has at most 1024 starts and cannot move.
struct Slots {
    UINT16 spans[max_slots] = {};
    UINT units = 0, used = 0;

    constexpr UINT reserve(UINT width) noexcept {
        if (!width || width > units - used) return absent;
        UINT gap = 0;
        for (UINT i = 0; i < units;) {
            if (spans[i]) {
                gap = 0;
                i += spans[i];
            } else {
                ++i;
                if (++gap == width) {
                    spans[i - width] = static_cast<UINT16>(width);
                    used += width;
                    return i - width;
                }
            }
        }
        return absent;
    }

    constexpr bool release(UINT at, UINT width) noexcept {
        if (!width || at >= units || width > units - at || spans[at] != width || used < width)
            return false;
        spans[at] = 0;
        used -= width;
        return true;
    }
};

constexpr bool slot_checks() {
    Slots s{};
    s.units = 12;
    return s.reserve(5) == 0 && s.reserve(2) == 5 && s.reserve(4) == 7 &&
           !s.release(1, 5) && !s.release(0, 4) && s.release(0, 5) &&
           !s.release(0, 5) && s.reserve(6) == absent && s.reserve(3) == 0 &&
           s.reserve(2) == 3 && s.reserve(1) == 11 && s.reserve(1) == absent &&
           s.release(5, 2) && s.release(7, 4) && s.reserve(6) == 5 && s.used == 12;
}
static_assert(slot_checks());

// Share the movement predicate with the sparse scan. More occupied bytes
// and greater density are both required when heap sizes can differ.
constexpr bool fuller(UINT used, UINT units, UINT old_used, UINT old_units) noexcept {
    return old_used && used > old_used && used * old_units > old_used * units;
}

// Bounded summary of one occupied page. No pointer or range survives the
// scan. A spare cannot participate on either side of a relocation.
struct Survey {
    UINT64 heap;
    UINT used, units;
    UINT narrowest = max_slots, widest = 0, pieces = 0, longest_gap = 0;
    bool sparse = false, participates = false, whole = false;

    constexpr Survey(UINT64 id, const Slots& slots, UINT64 most) noexcept
        : heap(id), used(slots.used), units(slots.units),
          sparse(used && used * 1000 <= units * most) {
        UINT gap = 0;
        for (UINT i = 0; i < units;) {
            const UINT width = slots.spans[i];
            if (width) {
                if (width < narrowest) narrowest = width;
                if (width > widest) widest = width;
                ++pieces;
                gap = 0;
                i += width;
            } else {
                ++i;
                if (++gap > longest_gap) longest_gap = gap;
            }
        }
    }
};

// Rust can drop kept textures as soon as it sees a sparse heap, before
// attempting a move. Require a legal first placement of at least one
// current interval. Whole-heap priority uses a stronger sufficient test:
// one hole holds all bytes, or even padding every piece to the widest
// size fits in the largest hole of each eligible destination combined.
// Neither hint reserves a range. The final placement rechecks everything.
constexpr void match_pages(Survey* pages, UINT count) noexcept {
    for (UINT i = 0; i < count; ++i) {
        auto& src = pages[i];
        if (!src.sparse || !src.widest) continue;
        UINT room = 0;
        for (UINT j = 0; j < count; ++j) {
            auto& dst = pages[j];
            if (dst.sparse || dst.longest_gap < src.narrowest ||
                !fuller(dst.used, dst.units, src.used, src.units)) continue;
            src.participates = dst.participates = true;
            room += dst.longest_gap / src.widest;
            if (dst.longest_gap >= src.used || room >= src.pieces) src.whole = true;
        }
    }
}

constexpr bool sparse_checks() {
    // MiB shapes in 64 KiB units. Eight 5/8 MiB destinations have
    // 24 MiB free, yet none is fuller by bytes than a 20/64 MiB source.
    Slots big{}, dense{};
    big.units = 1024;
    dense.units = 128;
    for (UINT i = 0; i < 10; ++i)
        if (big.reserve(32) != i * 32) return false;
    if (dense.reserve(80) != 0) return false;
    Survey many[] = {{1, big, 500}, {2, dense, 500}, {3, dense, 500}, {4, dense, 500},
                     {5, dense, 500}, {6, dense, 500}, {7, dense, 500}, {8, dense, 500}, {9, dense, 500}};
    match_pages(many, 9);
    for (const auto& p : many)
        if (p.participates || p.whole) return false;

    // Three free units split into singletons cannot hold a two-unit piece.
    Slots src{}, split{}, spare{};
    src.units = split.units = spare.units = 8;
    if (src.reserve(2) || src.reserve(2) != 2) return false;
    for (UINT i = 0; i < 8; ++i)
        if (split.reserve(1) != i) return false;
    if (!split.release(1, 1) || !split.release(3, 1) || !split.release(5, 1)) return false;
    Survey holes[] = {{1, src, 500}, {2, split, 500}, {3, spare, 500}};
    match_pages(holes, 3);
    if (holes[0].participates || holes[1].participates || holes[2].participates) return false;
    // One legal move is different from a whole-page priority hint.
    Slots sink{};
    sink.units = 8;
    if (sink.reserve(6)) return false;
    Survey one[] = {{1, src, 500}, {2, sink, 500}};
    match_pages(one, 2);
    if (!one[0].participates || one[0].whole || !one[1].participates) return false;
    Survey two[] = {{1, src, 500}, {2, sink, 500}, {3, sink, 500}};
    match_pages(two, 3);
    return two[0].whole && two[1].participates && two[2].participates;
}
static_assert(sparse_checks());

// A watch starts at an exact cold-only census. A new placement ends
// attribution immediately, even if that placement subsequently fails.
// Emptying onto the spare list is distinct from disowning an entire page.
struct Watches {
    enum Event { Begin, Reused, Spared, Disposed };
    UINT64 totals[8] = {};

    constexpr bool record(bool& pending, Event event, UINT64 bytes) noexcept {
        if (pending == (event == Begin)) return false;
        pending = event == Begin;
        ++totals[2 * event];
        totals[2 * event + 1] += bytes;
        return true;
    }
};
static_assert([] {
    Watches w{};
    bool a = false, b = false, c = false;
    return !w.record(a, Watches::Disposed, 1) &&
           w.record(a, Watches::Begin, 8) && !w.record(a, Watches::Begin, 8) &&
           w.record(b, Watches::Begin, 16) && w.record(c, Watches::Begin, 32) &&
           w.record(b, Watches::Reused, 16) && !w.record(b, Watches::Disposed, 16) &&
           w.record(a, Watches::Spared, 8) && w.record(c, Watches::Disposed, 32) &&
           !a && !b && !c && w.totals[0] == 3 && w.totals[1] == 56 &&
           w.totals[3] == 16 && w.totals[5] == 8 && w.totals[7] == 32;
}());

struct Page {
    Slots slots;
    ID3D12Heap* heap = nullptr;
    UINT32 serial = 0;
    bool watched = false;
    Page() = default;
    Page(const Page&) = delete;
    Page& operator=(const Page&) = delete;
    ~Page() { if (heap) heap->Release(); } // Only outside the allocator locks.

    UINT64 bytes() const noexcept { return slots.units * unit; }
    UINT64 taken() const noexcept { return slots.used * unit; }
    HRESULT make(ID3D12Device* device, UINT64 size) {
        if (!size || size % unit || size > large) return E_INVALIDARG;
        D3D12_HEAP_DESC desc = {};
        desc.SizeInBytes = size;
        desc.Alignment = unit;
        desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        desc.Properties.CreationNodeMask = desc.Properties.VisibleNodeMask = 1;
        // Match the measured explicit pages. WARP drops CREATE_NOT_ZEROED
        // from GetDesc, which would reject every page in the check below.
        desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
        HRESULT hr = device->CreateHeap(&desc, IID_PPV_ARGS(&heap));
        if (FAILED(hr)) return hr;
        if (!heap) return E_FAIL;
#if defined(_MSC_VER) || !defined(_WIN32)
        const D3D12_HEAP_DESC actual = heap->GetDesc();
#else
        D3D12_HEAP_DESC actual;
        heap->GetDesc(&actual);
#endif
        if (actual.SizeInBytes != size || actual.Alignment != unit || actual.Flags != desc.Flags ||
            actual.Properties.Type != desc.Properties.Type) return E_FAIL;
        slots.units = static_cast<UINT>(size / unit);
        return S_OK;
    }
};

// All entries, including the one possible spare, are accounted for.
// The publication order is the search order. Heaps::lock protects this
// data. The separate growth lock serializes only misses and is never
// acquired with Heaps::lock held.
struct Arena {
    bool active = false;
    Watches watches;
    std::mutex growth_lock;
    Page* pages[max_pages] = {};
    Page* spare = nullptr;
    UINT count = 0;
    UINT32 serial = 0;
    UINT64 capacity = 0, live = 0;

    bool can_grow(UINT64 size) const noexcept {
        return size && count < max_pages && serial != UINT32_MAX && size <= maximum - capacity;
    }

    // Movements are more restrictive than an ordinary placement. Preserve
    // the original strictly-higher-byte-count requirement, and also require
    // a higher density since the sizes of the two heaps can now differ.
    Page* reserve(UINT64 size, UINT& at, const Page* from = nullptr) noexcept {
        for (UINT i = 0; i < count; ++i) {
            Page* p = pages[i];
            if (from && (p == from || !fuller(p->slots.used, p->slots.units, from->slots.used, from->slots.units)))
                continue;
            at = p->slots.reserve(static_cast<UINT>(size / unit));
            if (at == absent) continue;
            if (p->watched) watches.record(p->watched, Watches::Reused, p->bytes());
            if (spare == p) spare = nullptr;
            live += size;
            return p;
        }
        return nullptr;
    }

    // A successful first reservation and a published page are indivisible.
    bool append(Page* fresh, UINT64 size) noexcept {
        if (!can_grow(fresh->bytes()) || fresh->slots.reserve(static_cast<UINT>(size / unit)) != 0)
            return false;
        fresh->serial = ++serial;
        pages[count++] = fresh;
        capacity += fresh->bytes();
        live += size;
        return true;
    }

    // Only the last Piece reference can return a range. Disown the page
    // under the lock, but defer the heap's final COM Release to the caller.
    Page* release(Page* p, UINT at, UINT64 size) noexcept {
        if (!p->slots.release(at, static_cast<UINT>(size / unit))) return nullptr;
        live -= size;
        if (p->slots.used) return nullptr;
        if (!spare) {
            if (p->watched) watches.record(p->watched, Watches::Spared, p->bytes());
            spare = p;
            return nullptr;
        }
        for (UINT i = 0; i < count; ++i) {
            if (pages[i] != p) continue;
            while (++i < count) pages[i - 1] = pages[i];
            pages[--count] = nullptr;
            capacity -= p->bytes();
            if (p->watched) watches.record(p->watched, Watches::Disposed, p->bytes());
            return p;
        }
        return nullptr;
    }
};
} // namespace water
