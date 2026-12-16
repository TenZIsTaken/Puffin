#pragma once

#include <algorithm>
#include <array>
#include <bit>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <iterator>
#include <random>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace objects {
using Byte = std::uint8_t;
using Bytes = std::vector<Byte>;
using U = std::uint32_t;
using U64 = std::uint64_t;
using N = std::size_t;
static_assert(std::endian::native == std::endian::little && sizeof(N) == 8);

inline void check(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}

// Deliberately synthetic. One broad drain near 16.45 decimal MB, with
// unrelated sizes on either side of the 64 KiB eligibility boundary.
constexpr N unit = 65536;
constexpr N lengths[] = {4099, unit - 1, unit, unit + 1, 2 * unit + 137, 4 * unit - 13,
    4 * unit, 6 * unit + 253, 8 * unit, 12 * unit + 1, 12 * unit, 16 * unit, 16 * unit + 79,
    24 * unit, 32 * unit + 7, 48 * unit, 64 * unit + 137};
constexpr N count = std::size(lengths), epochs = 6;
constexpr N width(N id) { return (lengths[id] + unit - 1) / unit * unit; }
constexpr auto offset = [] {
    std::array<N, count + 1> a{};
    for (N i = 0; i < count; ++i) a[i + 1] = a[i] + width(i);
    return a;
}();
constexpr N extent = offset[count];
static_assert(extent == 16973824 && extent <= 32 * 1024 * 1024);

enum class Arm { Direct, Split, Barrier, Fixed };
constexpr Arm arms[] = {Arm::Direct, Arm::Split, Arm::Barrier, Arm::Fixed};
constexpr const char* names[] = {"direct", "split", "barrier", "fixed"};
constexpr const char* profiles[] = {"repeat", "sparse", "dense", "mixed"};

struct Event {
    N id;
    Bytes data; // frozen at the event, including any zeroed suffix
    bool fault;
};
using Drain = std::vector<Event>;
using Stream = std::array<Drain, epochs>;

inline Stream generate(U seed, N profile) {
    check(profile < std::size(profiles), "profile index");
    Stream stream;
    std::mt19937 rng(seed);
    for (N id = 0; id < count; ++id) {
        Bytes body(lengths[id]);
        for (N k = 0; k < body.size(); k += 4) {
            const U word = U(rng());
            std::memcpy(body.data() + k, &word, std::min<N>(4, body.size() - k));
        }
        for (N e = 0; e < epochs; ++e) {
            auto& events = stream[e];
            if (e == 0 && id == 4) {
                // A recycled first use followed by a shorter close. The
                // original zero suffix must survive the second event.
                Bytes earlier(body.size(), 0xee);
                earlier.resize(width(id));
                events.push_back({id, std::move(earlier), false});
            }
            const N mode = profile == 3 ? (id + e) % 4 : profile;
            if (e && mode == 1) {
                body.front() ^= 0x80;
                body.back() ^= 1;
                body[rng() % body.size()] ^= 0x24;
                if (e == 3) {
                    // More than seven profitable holes on larger objects.
                    for (N i = 32768; i < body.size(); i += 32768) body[i] ^= 0x40;
                }
            } else if (e && mode == 2) {
                for (Byte& b : body) b ^= Byte(2 * e + 1);
            } else if (e && mode == 3) {
                for (N k = 0; k < 90; ++k) body[rng() % body.size()] ^= 0x21;
            }
            if (profile == 3 && e == 2 && id == 13) {
                events.push_back({id, Bytes(body.size(), 0x94), false});
            }
            const bool fault = profile == 3 && e == 3 && id == 14;
            events.push_back({id, fault ? Bytes(body.size(), 0) : body, fault});
        }
    }
    // Interleave shadows while retaining each individual object's chronology.
    for (auto& d : stream) {
        check(d.size() >= count && d.size() <= count + 1, "event budget");
        std::stable_sort(d.begin(), d.end(), [](const Event& a, const Event& b) {
            return a.id % 5 < b.id % 5;
        });
        for (N i = 1; i < d.size(); ++i) {
            if (d[i - 1].id == d[i].id) {
                std::rotate(d.begin() + static_cast<std::ptrdiff_t>(i),
                            d.begin() + static_cast<std::ptrdiff_t>(i + 1), d.end());
                break;
            }
        }
    }
    return stream;
}

struct Volume {
    N calls = 0, bytes = 0;
    void add(N n) { ++calls; bytes += n; }
    bool operator==(const Volume&) const = default;
};
struct Cost {
    Volume patch, direct, restore;
    N executes = 0, barriers = 0;
    bool operator==(const Cost&) const = default;
};

// Oracle applies the guest events directly. Every written destination byte
// starts as its complement. Untouched suffixes have a separate canary.
struct Expected {
    Bytes poison = Bytes(extent), final = Bytes(extent);
    std::array<N, count> written{};
    Expected(const Drain& d, N epoch) {
        for (N i = 0; i < count; ++i) {
            std::fill_n(final.data() + offset[i], width(i), Byte(0x51 + 7 * i + epoch));
        }
        for (const auto& event : d) {
            const N id = event.id;
            check(id < count && (event.data.size() == lengths[id] || event.data.size() == width(id)),
                  "invalid chronological event");
            std::memcpy(final.data() + offset[id], event.data.data(), event.data.size());
            written[id] = std::max(written[id], event.data.size());
        }
        poison = final;
        for (N id = 0; id < count; ++id) {
            check(written[id] != 0, "missing destination");
            for (N k = 0; k < written[id]; ++k) poison[offset[id] + k] ^= 0xff;
        }
    }
};

// Predict the command counts independently from the actual range builder.
// Retain pointers into immutable input events. Never consult planner state.
class Ledger {
    std::array<const Bytes*, count> previous{};

    static void mutableImage(Cost& c, const Bytes& old, const Bytes& image) {
        // Start with the entire covering interval, then subtract the seven
        // largest profitable gaps. The last quantum can be incomplete.
        N start = image.size(), end = 0;
        std::vector<N> holes;
        for (N i = 0; i < image.size(); ++i) {
            if (old[i] == image[i]) continue;
            const N a = i & ~N(4095);
            if (end && a > end + 4096) holes.push_back(a - end);
            start = std::min(start, a);
            end = std::min(a + 4096, image.size());
            i = end - 1;
        }
        if (!end) return;
        std::sort(holes.rbegin(), holes.rend());
        c.patch.add(end - start);
        for (N i = 0; i < std::min<N>(7, holes.size()); ++i) {
            ++c.patch.calls;
            c.patch.bytes -= holes[i];
        }
    }

    static void fixedImage(Cost& c, const Bytes& old, const Bytes& image) {
        // Independent per-quantum classification, without constructing spans.
        Volume fromHost, fromDevice;
        bool prior = false;
        for (N i = 0; i < image.size(); i += 4096) {
            const N n = std::min<N>(4096, image.size() - i);
            bool differs = false;
            for (N j = 0; j < n; ++j) {
                if (old[i + j] != image[i + j]) { differs = true; break; }
            }
            auto& v = differs ? fromHost : fromDevice;
            v.bytes += n;
            v.calls += i == 0 || differs != prior;
            prior = differs;
        }
        if (fromHost.calls + fromDevice.calls > 16 || fromHost.bytes * 4 >= 3 * image.size()) {
            c.direct.add(image.size());
        } else {
            c.direct.calls += fromHost.calls;
            c.direct.bytes += fromHost.bytes;
            c.restore.calls += fromDevice.calls;
            c.restore.bytes += fromDevice.bytes;
        }
    }

public:
    Cost forecast(Arm arm, const Drain& d, const Expected& expected) {
        Cost c;
        for (N i = 0; i < count; ++i) {
            const Event* single = nullptr;
            N seen = 0;
            for (const auto& event : d) {
                if (event.id == i) { single = &event; ++seen; }
            }
            check(single != nullptr, "missing observation");
            const N bytes = expected.written[i];
            if (arm == Arm::Direct || seen != 1 || bytes < 65536 || bytes != lengths[i] || single->fault) {
                c.direct.add(bytes);
                continue;
            }
            const auto& image = single->data;
            if (!previous[i]) {
                c.patch.add(bytes);
                c.restore.add(bytes);
                previous[i] = &image;
            } else if (arm == Arm::Fixed) {
                fixedImage(c, *previous[i], image);
            } else {
                mutableImage(c, *previous[i], image);
                c.restore.add(bytes);
                previous[i] = &image;
            }
        }
        c.executes = 1 + N(c.patch.bytes != 0 && arm == Arm::Split);
        c.barriers = N(c.patch.bytes != 0 && arm != Arm::Split);
        return c;
    }
};
} // namespace objects
