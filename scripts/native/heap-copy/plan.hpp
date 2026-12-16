#pragma once
#include "archive.hpp"

namespace sparse_copy {
enum class Arm : U { Copy, Scatter, Split, Direct };
constexpr Arm arms[] = {Arm::Copy, Arm::Scatter, Arm::Split, Arm::Direct};
constexpr char tag(Arm a) { return char('A' + U(a)); }
constexpr bool copy_queue(Arm a) { return a == Arm::Copy || a == Arm::Split; }

struct Entry { U offset, at, words, reserved; };
static_assert(sizeof(Entry) == 16);
struct Group { U src{}; std::vector<Entry> entries; };
struct Packet { std::vector<Row> copies; std::vector<Group> groups; };
struct Costs {
    N copies{}, bytes{}, entries{}, sparse{}, dispatches{};
    bool operator==(const Costs&) const = default;
};

// Same 16-KiB chunks, grouping by first source encounter and byte
// addresses as host::heap_scatter_send. C and D classify after clipping.
inline Packet packet(const Batch& b, Arm arm) {
    Packet result;
    if (arm == Arm::Copy) {
        result.copies = b.canonical;
        return result;
    }
    std::array<U, 5> index{};
    for (Row r : b.canonical) {
        if (arm != Arm::Scatter && r.size > limit) {
            result.copies.push_back(r);
            continue;
        }
        if (index[r.src] == 0) {
            result.groups.push_back({r.src, {}});
            index[r.src] = U(result.groups.size());
        }
        Group& g = result.groups[index[r.src] - 1];
        for (U used = 0; used < r.size; ) {
            const U size = std::min(16384u, r.size - used);
            g.entries.push_back({r.offset + used, r.at + used, size / 4, 0});
            used += size;
        }
    }
    return result;
}

inline Costs costs(const Packet& p) {
    Costs sum;
    sum.copies = p.copies.size();
    sum.dispatches = p.groups.size();
    for (Row r : p.copies) sum.bytes += r.size;
    for (const auto& g : p.groups) {
        sum.entries += g.entries.size();
        for (Entry e : g.entries) sum.sparse += 4 * e.words;
    }
    return sum;
}
inline void add(Costs& a, Costs b) {
    a.copies += b.copies;
    a.bytes += b.bytes;
    a.entries += b.entries;
    a.sparse += b.sparse;
    a.dispatches += b.dispatches;
}

// Independent proof over a compressed partition of every source and
// destination cut. Each segment is either untouched or has the original
// final writer's rank and affine source mapping, exactly once.
inline void certify(const Batch& b, const Packet& p, Arm arm) {
    std::vector<Row> operations;
    std::array<bool, 5> seen_source{};
    for (Row r : p.copies) {
        check(arm == Arm::Copy || (arm != Arm::Scatter && r.size > limit), "wrong copy partition");
        operations.push_back(r);
    }
    for (const Group& group : p.groups) {
        check(group.src < seen_source.size() && !seen_source[group.src] && !group.entries.empty() &&
              group.entries.size() <= 65535 && arm != Arm::Copy, "scatter group");
        seen_source[group.src] = true;
        for (const Entry e : group.entries) {
            check(!e.reserved && e.words && e.words <= (arm == Arm::Scatter ? 4096u : limit / 4),
                  "scatter size");
            operations.push_back({group.src, e.at, e.offset, e.words * 4});
        }
    }
    std::vector<U> boundaries{0, destination_size};
    for (const std::vector<Row>* rows : {&b.raw, static_cast<const std::vector<Row>*>(&operations)}) {
        for (Row r : *rows) {
            check(r.src && r.src < b.extent.size() && r.size && !((r.at | r.offset | r.size) & 3) &&
                  N(r.at) + r.size <= destination_size && N(r.offset) + r.size <= b.extent[r.src],
                  "unsafe projected address");
            boundaries.push_back(r.at);
            boundaries.push_back(r.at + r.size);
        }
    }
    std::sort(boundaries.begin(), boundaries.end());
    boundaries.erase(std::unique(boundaries.begin(), boundaries.end()), boundaries.end());
    struct Label {
        U rank, offset;
        bool operator==(const Label&) const = default;
    };
    using Map = std::vector<Label>;
    auto paint = [&](const std::vector<Row>& rows, bool exclusive) {
        Map map(boundaries.size() - 1);
        for (Row r : rows) {
            auto pos = std::lower_bound(boundaries.begin(), boundaries.end(), r.at);
            for (; *pos < r.at + r.size; ++pos) {
                Label& entry = map[std::size_t(pos - boundaries.begin())];
                check(!exclusive || !entry.rank, "overlapping emissions");
                entry = {r.src, r.offset + (*pos - r.at)};
            }
        }
        return map;
    };
    check(paint(b.raw, false) == paint(operations, true), "wrong last-writer mapping");
}

inline constexpr Costs expected[] = {
    {12380, 223253592, 0, 0, 0},
    {0, 0, 24580, 223253592, 87},
    {2668, 222377416, 9712, 876176, 34},
    {2668, 222377416, 9712, 876176, 34},
};

template<class Test> void rejects(Test fn) {
    try { fn(); }
    catch (const std::runtime_error&) { return; }
    throw std::runtime_error("negative control passed");
}

inline void audit(const Archive& archive) {
    N source_bytes = 0, n = 0, input_bytes = 0;
    U furthest = 0;
    for (const auto& b : archive) {
        for (U extent : b.extent) source_bytes += extent;
        for (Row r : b.raw) {
            ++n;
            input_bytes += r.size;
            furthest = std::max(furthest, r.at + r.size);
        }
    }
    check(n == 12380 && input_bytes == 223277784 && source_bytes == 885488280 &&
          furthest == destination_size, "selected footprint changed");
    for (const Arm a : arms) {
        Costs all;
        for (const auto& b : archive) {
            const Packet p = packet(b, a);
            certify(b, p, a);
            check(costs(p).entries <= 2048 && (a == Arm::Scatter || !p.copies.empty()), "packet limits");
            add(all, costs(p));
        }
        check(all == expected[U(a)], "selected cost changed");
    }
    // Require a nontrivial last writer even independently of this trace.
    const std::vector<Row> overlap{{1, 0, 0, 128}, {2, 16, 64, 16}, {1, 24, 128, 8}};
    check(resolve(overlap) == std::vector<Row>{{1,0,0,16},{2,16,64,8},{1,24,128,8},{1,32,32,96}},
          "nested overwrite");
    std::vector<Raw> raw(64, {0, 0, 1, 0, 0, 92});
    check(eligible(raw, false) && !eligible(raw, true), "pair exclusion");
    for (Raw invalid : std::array<Raw, 6>{{
        {1,0,1,0,0,92}, {0,2,1,0,0,92}, {0,0,0,0,0,92},
        {0,0,1,0,1,92}, {0,0,1,UINT32_MAX-3u,0,92}, {0,0,1,0,0,0}
    }}) {
        raw[31] = invalid;
        check(!eligible(raw, false), "invalid heap geometry admitted");
    }
    const Batch& b = archive.front();
    const auto corrupt = [&](auto mutate) {
        auto p = packet(b, Arm::Split);
        mutate(p);
        rejects([&] { certify(b, p, Arm::Split); });
    };
    corrupt([](Packet& p) { p.copies.pop_back(); });
    corrupt([](Packet& p) { const Row first = p.copies.front(); p.copies.push_back(first); });
    corrupt([](Packet& p) { p.groups.front().entries.front().offset ^= 4; });
    corrupt([](Packet& p) { p.groups.front().entries.front().at = destination_size; });
    corrupt([](Packet& p) { p.groups.front().entries.front().words = 65; });
    corrupt([](Packet& p) { p.groups.front().src = 0; });
}
} // namespace sparse_copy
