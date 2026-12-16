// Included only by the opt-in stream replay. Ages are measured in bytes of
// later eligible requests, never in future lifetimes or sampled wall time.
// The 64 KiB pool owns exact D3D12 heaps. Other classes still use D3D12MA.
struct CohortLocation {
    UINT heap = 0;
    U offset = 0, born = 0;
};

class Cohorts {
    static constexpr U unit = 65536;
    static constexpr U window = 512 * MiB;
    static constexpr U high = 1024 * MiB;
    struct Page {
        ComPtr<ID3D12Heap> heap;
        U bytes = 0, held = 0;
        std::map<U, std::pair<UINT, U>> spans;

        // Ascending heap serial, then lowest address. The model uses a
        // separate bit-run search and checks the whole placement history.
        bool reserve(UINT key, U size, U& at) {
            if (size > bytes-held) return false;
            at = 0;
            for (const auto& [start, occupant] : spans) {
                if (at + size <= start) break;
                at = start + occupant.second;
            }
            if (at + size > bytes) return false;
            check(spans.emplace(at, std::make_pair(key, size)).second, "duplicate slot");
            held += size;
            return true;
        }
    };
    std::map<UINT, Page> pages;
    ID3D12Device* device;
    const UINT policy;
    UINT serial = 0, spare = 0, short_growths = 0, pressure_growths = 0;
    U traffic = 0, last_short[257] = {};
    U capacity = 0, created = 0, peak = 0, probes = 0;
    U fingerprint = 14695981039346656037ULL;

    void record(UINT op, UINT key, const CohortLocation& loc, U size) {
        // Rolling diagnostic for comparison, not source authentication.
        for (U word : {U(op), U(key), U(loc.heap), loc.offset / unit, size / unit})
            fingerprint = (fingerprint ^ word) * 1099511628211ULL;
    }

    void grow(U size, U other) {
        const U last = last_short[size / unit];
        const bool recent = (policy & 1) && last && traffic-last <= window;
        const bool high_water = (policy & 2) && live >= high;
        if (recent) ++short_growths;
        if (high_water) ++pressure_growths;
        const U block = recent || high_water ? (std::max)(size, 8*MiB / size * size) : 64*MiB;
        check(block >= size && capacity + block + other <= max_capacity, "cohort growth limit");
        D3D12_HEAP_DESC desc = {};
        desc.SizeInBytes = block;
        desc.Alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
        desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        desc.Properties.CreationNodeMask = desc.Properties.VisibleNodeMask = 1;
        desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
        auto& page = pages[++serial];
        ok(device->CreateHeap(&desc, IID_PPV_ARGS(&page.heap)), "cohort CreateHeap");
        const auto actual = page.heap->GetDesc();
        check(actual.SizeInBytes == block && actual.Alignment == unit && actual.Flags == desc.Flags &&
              actual.Properties.Type == desc.Properties.Type, "cohort descriptor mismatch");
        page.bytes = block;
        created += block;
        capacity += block;
        peak = (std::max)(peak, capacity);
    }

public:
    U live = 0;
    explicit Cohorts(ID3D12Device* d, UINT mode) : device(d), policy(mode) {
        check(mode < 4, "unknown cohort policy");
    }

    void allocate(const Row& r, CohortLocation& loc, U other) {
        check((r.op == 1 || r.op == 4 || r.op == 5) && r.a && r.a <= 16*MiB &&
              r.a % unit == 0 && r.b == unit, "ineligible cohort allocation");
        for (auto& [number, page] : pages) {
            ++probes;
            if (page.reserve(r.id, r.a, loc.offset)) {
                loc.heap = number;
                if (spare == number) spare = 0;
                break;
            }
        }
        if (!loc.heap) {
            grow(r.a, other);
            loc.heap = serial;
            check(pages.at(serial).reserve(r.id, r.a, loc.offset), "empty page failed");
        }
        traffic += r.a;
        loc.born = traffic;
        live += r.a;
        record(1, r.id, loc, r.a);
    }

    void retire(UINT key, const CohortLocation& loc, U size) {
        auto& page = pages.at(loc.heap);
        check(loc.heap != spare && page.spans.at(loc.offset) == std::make_pair(key, size),
              "stale cohort retirement");
        if (traffic-loc.born <= window) last_short[size / unit] = traffic;
        page.spans.erase(loc.offset);
        page.held -= size;
        live -= size;
        record(7, key, loc, size);
        if (page.spans.empty()) {
            if (!spare) spare = loc.heap;
            else {
                capacity -= page.bytes;
                pages.erase(loc.heap);
            }
        }
    }

    void sample(UINT arm, const Row& row, U fixed, U blocks, U dedicated, size_t held) const {
        U accounted = 0, committed = 0, empty = 0, single = 0;
        for (const auto& [number, page] : pages) {
            U end = 0, demand = 0;
            for (const auto& [at, occupant] : page.spans) {
                check(at >= end && at % unit == 0, "cohort overlap");
                end = at + occupant.second;
                demand += occupant.second;
            }
            check(end <= page.bytes && page.heap->GetDesc().SizeInBytes == page.bytes &&
                  demand == page.held && (demand == 0) == (number == spare), "cohort accounting");
            accounted += demand;
            committed += page.bytes;
            if (!demand) empty += page.bytes;
            if (page.spans.size() == 1) single += page.bytes - demand;
        }
        check(accounted == live && committed == capacity && capacity + fixed <= max_capacity,
              "cohort census");
        std::printf("%u %u %llu %llu %llu %llu %llu %zu %llu %llu %llu %zu %llu %llu %u %llu %llu %llu %u %u %llu\n",
                    arm, row.id, row.a, row.b, fixed, blocks, dedicated, held, live, capacity,
                    empty, pages.size(), single, peak, serial, created, probes, traffic,
                    short_growths, pressure_growths, fingerprint);
    }

    void finish() {
        check(!live && pages.size() == (spare ? 1u : 0u) &&
              (!spare || (pages.at(spare).spans.empty() && pages.at(spare).bytes == capacity)),
              "leaked cohort placement");
        pages.clear();
    }
};
