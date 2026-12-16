// A deliberately single-trace reader. The caller must pin the complete file
// with SHA-256 before it is parsed, including the capture's BLAKE3 trailer.
#pragma once

#include <algorithm>
#include <array>
#include <bit>
#include <cstdint>
#include <cstring>
#include <limits>
#include <set>
#include <span>
#include <stdexcept>
#include <string_view>
#include <tuple>
#include <vector>

namespace sparse_copy {
using Byte = std::uint8_t;
using U = std::uint32_t;
using N = std::uint64_t;
using Bytes = std::vector<Byte>;
static_assert(std::endian::native == std::endian::little && sizeof(std::size_t) == 8);

constexpr std::string_view seal = "0c3374cc9f60256e59ab758b13448d47f93ca45bb701934c2be12b1eeba7c1ee";
constexpr std::string_view trailer = "a8667a6b1fd7e4e1d61f4402e92b0d7525c78d33b776791b9b91b46852160ac2";
constexpr N file_size = 1'374'336;
constexpr U source_limit = 16'777'216, destination_size = 178'242'048;
constexpr U limit = 256, minimum = 64, jobs = 32;
constexpr std::array<U, jobs> selected = {
    13,59,108,153,237,319,349,359,394,522,541,559,606,680,719,739,
    808,860,909,975,1061,1122,1149,1180,1205,1219,1285,1309,1326,1363,1411,1434
};

inline void check(bool good, const char* message) {
    if (!good) throw std::runtime_error(message);
}

class Reader {
    std::span<const Byte> bytes;
public:
    explicit Reader(std::span<const Byte> input) : bytes(input) {}
    template<class T> T read() {
        check(bytes.size() >= sizeof(T), "truncated archive");
        T word{};
        std::memcpy(&word, bytes.data(), sizeof(T));
        bytes = bytes.subspan(sizeof(T));
        return word;
    }
    void finish() {
        constexpr char hex[] = "0123456789abcdef";
        check(bytes.size() == 32, "trailing archive bytes");
        for (U i = 0; i < 32; ++i) {
            check(trailer[2*i] == hex[bytes[i] >> 4] && trailer[2*i+1] == hex[bytes[i] & 15],
                  "wrong stored BLAKE3");
        }
    }
};

struct Raw {
    U kind, dst, src;
    N at, offset, size;
};
struct Row {
    U src, at, offset, size;
    bool operator==(const Row&) const = default;
};
struct Batch {
    U list{}, frame{};
    std::array<U, 5> extent{}; // Rank zero is the destination on this frozen subset.
    std::vector<Row> raw, canonical;
};
using Archive = std::vector<Batch>;

// The planner uses the latest active writer at each event. Only eligible
// batches with one destination are considered for device work.
inline std::vector<Row> resolve(const std::vector<Row>& writes) {
    struct Event { U point, writer; bool start; };
    std::vector<Event> events;
    events.reserve(writes.size() * 2);
    for (U i = 0; i < writes.size(); ++i) {
        const Row& r = writes[i];
        events.push_back({r.at, i, true});
        events.push_back({r.at + r.size, i, false});
    }
    std::sort(events.begin(), events.end(), [](Event a, Event b) { return a.point < b.point; });
    std::set<U> active;
    std::vector<Row> out;
    U last = 0;
    for (Event e : events) {
        if (last < e.point && !active.empty()) {
            const Row& r = writes[*active.rbegin()];
            const U source = r.offset + (last - r.at);
            if (!out.empty() && out.back().src == r.src && out.back().at + out.back().size == last &&
                out.back().offset + out.back().size == source) {
                out.back().size += e.point - last;
            } else {
                out.push_back({r.src, last, source, e.point - last});
            }
        }
        if (e.start) active.insert(e.writer);
        else check(active.erase(e.writer) == 1, "bad interval ending");
        last = e.point;
    }
    check(active.empty(), "bad interval sweep");
    return out;
}

inline bool eligible(const std::vector<Raw>& raw, bool paired) {
    if (paired || raw.size() < minimum) return false;
    for (const Raw& r : raw) {
        if (r.kind != 0 || r.dst != raw.front().dst || r.src == r.dst || r.size == 0 ||
            ((r.at | r.offset | r.size) & 3) || r.size > UINT32_MAX ||
            r.offset > UINT32_MAX - r.size || r.at > UINT32_MAX - r.size) return false;
    }
    return true;
}

inline void select_batch(Archive& out, U list, U frame, const std::vector<Raw>& raw) {
    if (!eligible(raw, false)) return;
    Batch b;
    b.list = list;
    b.frame = frame;
    bool ordered = true;
    for (Raw r : raw) {
        if (!b.raw.empty() && r.at < b.raw.back().at + b.raw.back().size) ordered = false;
        b.raw.push_back({r.src, U(r.at), U(r.offset), U(r.size)});
    }
    b.canonical = resolve(b.raw);
    const auto n = std::count_if(b.canonical.begin(), b.canonical.end(), [](Row r) { return r.size <= limit; });
    if (n < 64) return;
    check(out.size() < jobs && list == selected[out.size()] && !ordered && raw.front().dst == 0,
          "selection changed");
    for (Row r : b.raw) {
        check(r.src > 0 && r.src < b.extent.size() && r.at + r.size <= destination_size &&
              r.offset + r.size <= source_limit, "selected range or source");
        b.extent[r.src] = std::max(b.extent[r.src], r.offset + r.size);
    }
    out.push_back(std::move(b));
}

// Structural reader. Never call directly on a file that has not passed seal.
inline Archive parse(std::span<const Byte> data) {
    check(data.size() == file_size, "archive size");
    Reader input(data);
    check(input.read<N>() == 0x3130303050434650ull && input.read<N>() == 3444 &&
          input.read<U>() == 64, "archive header");
    Archive out;
    U rows = 0, batches = 0, previous = 0;
    N total = 0;
    for (U i = 0; i < 1569; ++i) {
        const U frame = input.read<U>(), count = input.read<U>(), ids = input.read<U>();
        check(frame < 64 && (!i ? frame == 0 : (frame >= previous && frame <= previous + 1)) &&
              (count == 1 || count == 2) && ids >= 2 && ids <= 131072 * count, "list header");
        previous = frame;
        std::vector<Byte> roles(ids);
        std::array<std::vector<Raw>, 2> groups;
        batches += count;
        for (U j = 0; j < count; ++j) {
            const U n = input.read<U>();
            check(n != 0 && n <= 65536 && n <= 37457 - rows, "batch size");
            rows += n;
            auto& group = groups[j];
            group.reserve(n);
            for (U k = 0; k < n; ++k) {
                Raw r{input.read<U>(), input.read<U>(), input.read<U>(),
                      input.read<N>(), input.read<N>(), input.read<N>()};
                check(r.kind < 4 && r.src < ids && r.dst < ids && r.src != r.dst &&
                      roles[r.src] != 1 && roles[r.dst] != 2, "aliased rank or unknown role");
                check(r.size && r.size <= UINT64_MAX - std::max(r.at, r.offset)
                      && r.size <= UINT64_MAX - total, "empty or overflowing copy");
                total += r.size;
                roles[r.src] = 2;
                roles[r.dst] = 1;
                group.push_back(r);
            }
        }
        check(std::find(roles.begin(), roles.end(), 0) == roles.end(), "unused resource rank");
        if (count == 2) {
            const U heap = groups[1].front().dst;
            check(groups[0].size() * groups[1].size() <= 4096, "pair limit");
            for (Raw r : groups[0]) check((r.kind == 1 || r.kind == 2) && r.dst != heap, "owned pair");
            for (Raw r : groups[1]) check(r.kind == 0 && r.dst == heap, "heap pair");
        } else {
            select_batch(out, i, frame, groups[0]);
        }
    }
    check(previous == 63 && batches == 1748 && rows == 37457 && total == 3'714'590'352ull &&
          input.read<U>() == UINT32_MAX && input.read<U>() == 1569 && input.read<U>() == rows,
          "incomplete archive");
    input.finish();
    check(out.size() == jobs, "missing selected batch");
    return out;
}
} // namespace sparse_copy
