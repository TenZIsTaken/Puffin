#pragma once

#include "oracle.hpp"

namespace objects {
struct Span {
    N id, begin, end;
    bool device;
    N size() const { return end - begin; }
    N source() const { return offset[id] + begin; }
    bool operator==(const Span&) const = default;
};

struct Plan {
    std::vector<Span> patches, writes;
    bool operator==(const Plan&) const = default;
};

// No address maps or staging allocator in this isolated problem. IDs are
// fixed per stream, each with a dedicated device source interval. 'fixed'
// never mutates a valid template, even after a direct fallback.
class Planner {
    Arm arm;
    Bytes image;
    std::array<bool, count> valid{};
    std::vector<Span> runs;

    void addPatch(Plan& p, Byte* staging, const Bytes& body, const Span& s) {
        std::memcpy(staging + s.source(), body.data() + s.begin, s.size());
        std::memcpy(image.data() + s.source(), body.data() + s.begin, s.size());
        p.patches.push_back(s);
    }

    void fixed(Plan& p, Byte* staging, const Bytes& body, N id, N dirty) {
        // Each public byte is written once from either the immutable seed
        // or this event. Avoid small alternating copies and near-dense work.
        if (runs.size() > 16 || dirty * 4 >= body.size() * 3) {
            std::memcpy(staging + offset[id], body.data(), body.size());
            p.writes.push_back({id, 0, body.size(), false});
            return;
        }
        for (const auto& r : runs) {
            if (!r.device) std::memcpy(staging + r.source(), body.data() + r.begin, r.size());
            p.writes.push_back(r);
        }
    }

    void changing(Plan& p, Byte* staging, const Bytes& body) {
        // Retain only dirty runs. Merge the cheapest gap first, preferring
        // later gaps on ties. A 4 KiB gap does not merit an extra command.
        std::erase_if(runs, [](const Span& s) { return s.device; });
        while (runs.size() > 1) {
            N k = 0, minGap = body.size();
            for (N i = 1; i < runs.size(); ++i) {
                const N gap = runs[i].begin - runs[i - 1].end;
                if (gap <= minGap) { minGap = gap; k = i; }
            }
            if (runs.size() <= 8 && minGap > 4096) break;
            runs[k - 1].end = runs[k].end;
            runs.erase(runs.begin() + static_cast<std::ptrdiff_t>(k));
        }
        for (const auto& r : runs) addPatch(p, staging, body, r);
    }

public:
    explicit Planner(Arm a) : arm(a), image(a == Arm::Direct ? 0 : extent) {
        if (arm != Arm::Direct) runs.reserve(1025);
    }

    // The input is an ordered set of already frozen CPU snapshots. No arm
    // may inspect a public resource. The only mapping used here is write-only.
    Plan prepare(const Drain& d, Byte* staging) {
        struct Last { const Event* event = nullptr; N n = 0, copies = 0; };
        std::array<Last, count> jobs{};
        for (const auto& e : d) {
            auto& job = jobs.at(e.id);
            job.event = &e;
            job.n = std::max(job.n, e.data.size());
            ++job.copies;
        }
        Plan p;
        p.writes.reserve(count);
        if (arm != Arm::Direct) p.patches.reserve(8 * count);
        for (N id = 0; id < count; ++id) {
            const auto& job = jobs[id];
            check(job.event && job.n <= width(id), "invalid prefix writes");
            const auto& body = job.event->data;
            const auto n = body.size();
            if (arm == Arm::Direct || job.copies > 1 || job.n != lengths[id] ||
                n < unit || job.event->fault) {
                std::memcpy(staging + offset[id], body.data(), n);
                // The only longer earlier event allowed is a zero-padded
                // first use. Retain that suffix through the last close.
                if (job.n > n) std::memset(staging + offset[id] + n, 0, job.n - n);
                p.writes.push_back({id, 0, job.n, false});
                continue;
            }
            if (!valid[id]) {
                addPatch(p, staging, body, {id, 0, n, false});
                valid[id] = true;
            } else {
                N dirty = 0;
                runs.clear();
                for (N i = 0; i < n; i += 4096) {
                    const N size = std::min<N>(4096, n - i);
                    const bool same = !std::memcmp(image.data() + offset[id] + i, body.data() + i, size);
                    if (!same) dirty += size;
                    if (runs.empty() || runs.back().device != same) runs.push_back({id, i, i + size, same});
                    else runs.back().end += size;
                }
                if (arm == Arm::Fixed) {
                    fixed(p, staging, body, id, dirty);
                    continue;
                }
                changing(p, staging, body);
            }
            p.writes.push_back({id, 0, n, true});
        }
        return p;
    }
};

struct Control {
    Plan plan;
    Cost cost;
};
using Controls = std::array<std::array<Control, epochs>, std::size(arms)>;

// Validate command coverage, independent volume estimates and every byte
// without a device. Save the complete checked commands for GPU comparisons.
inline Controls cpu(const Stream& stream) {
    Controls controls;
    Bytes upload(extent), arena(extent);
    for (Arm a : arms) {
        Planner planner(a);
        Ledger ledger;
        std::fill(arena.begin(), arena.end(), Byte(0xb7));
        for (N e = 0; e < epochs; ++e) {
            const auto& drain = stream[e];
            const Expected expected(drain, e);
            const Cost forecast = ledger.forecast(a, drain, expected);
            std::fill(upload.begin(), upload.end(), Byte(e + 0xf0));
            auto plan = planner.prepare(drain, upload.data());
            auto result = expected.poison;
            Cost actual;
            actual.executes = 1;
            if (!plan.patches.empty()) {
                if (a == Arm::Split) ++actual.executes;
                else ++actual.barriers;
            }
            N high = 0;
            for (const auto& s : plan.patches) {
                check(!s.device && s.id < count && s.begin < s.end && s.end <= lengths[s.id]
                      && s.source() >= high, "private patch overlap or bounds");
                high = s.source() + s.size();
                std::memcpy(arena.data() + s.source(), upload.data() + s.source(), s.size());
                actual.patch.add(s.size());
            }
            std::array<N, count> cursor{};
            for (const auto& s : plan.writes) {
                check(s.id < count && s.begin == cursor[s.id] && s.begin < s.end
                      && s.end <= expected.written[s.id], "public overlap, gap or bounds");
                cursor[s.id] = s.end;
                const auto& source = s.device ? arena : upload;
                std::memcpy(result.data() + s.source(), source.data() + s.source(), s.size());
                (s.device ? actual.restore : actual.direct).add(s.size());
            }
            check(cursor == expected.written, "missing public writes");
            check(actual == forecast, "copy counts or bytes disagree with independent ledger");
            check(result == expected.final, "CPU plan disagrees with chronological events");
            controls[N(a)][e] = {std::move(plan), actual};
        }
    }
    check(controls[1][0].cost.patch.bytes != 0, "missing seed");
    for (N e = 0; e < epochs; ++e) {
        check(controls[1][e].plan == controls[2][e].plan, "split and barrier streams differ");
    }
    return controls;
}
} // namespace objects
