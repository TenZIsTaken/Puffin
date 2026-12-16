#pragma once
#include "../select-raw/context.hpp"
#include <algorithm>
#include <bit>
#include <string_view>
#include <set>

namespace decision {
using namespace select_raw;
namespace fs = std::filesystem;
using L = UINT64;
using Words = std::vector<U>;
using Table = std::array<U,32>;
using View = std::span<const unsigned char>;
inline constexpr U guard = 64, groups = 2048, threads = groups*64;
inline constexpr U inputs = 12, outputs = 8, arms = 4, profiles = 5;
inline constexpr U maxBytes = (2*guard + threads*outputs)*4;
inline constexpr char seal[] = "cc77a21aee319174a23487b39201d4a91d907164dd1868bded856fca3ac4e7b2";
inline constexpr const char* names[] = {"scalar_uniform","scalar_divergent",
                                        "wave_uniform","wave_divergent","wave_mixed"};
static_assert(threads == 131072 && std::endian::native == std::endian::little);
static_assert(sizeof(U) == 4 && sizeof(Table) == 128);

inline View asBytes(const Words& v) {
    return {reinterpret_cast<const unsigned char*>(v.data()),v.size()*4};
}
inline std::string hashText(const std::string& s) {
    return digest({reinterpret_cast<const unsigned char*>(s.data()),s.size()});
}
inline std::string parsePin(std::wstring_view arg) {
    require(arg.size() == 64, "expected lowercase sha256");
    std::string key;
    for (wchar_t c : arg) {
        require((c >= L'0' && c <= L'9') || (c >= L'a' && c <= L'f'), "invalid sha256");
        key.push_back(static_cast<char>(c));
    }
    return key;
}
inline Bytes safe(const fs::path& path, size_t limit = 1u<<20) {
    const DWORD attr = GetFileAttributesW(path.c_str());
    require(path.is_absolute() && attr != INVALID_FILE_ATTRIBUTES &&
            !(attr & (FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT)) &&
            fs::hard_link_count(path) == 1, "private regular file required");
    return select_raw::read(path,limit);
}

struct Programs {
    Table table{};
    Bytes code[2][3];
    Programs(const fs::path& source, const fs::path& native) {
        constexpr auto identity = "b26fe3c4f02abc16f19c2b35a420fcc9000eb16674b7750fc133b614c9767178";
        const auto marker = safe(source/"complete.txt",64);
        const auto bytes = safe(source/"table.bin",128);
        require(std::string(marker.begin(),marker.end()) == "selector_fixture=1\n" &&
                bytes.size() == sizeof(table) && digest(bytes) == identity, "unverified export");
        std::memcpy(table.data(),bytes.data(),bytes.size());
        std::string seals = digest(marker)+"\n"+digest(bytes)+"\n";
        std::set<std::string> hashes;
        const auto load = [&](U kind, U arm, const fs::path& path) {
            auto data = safe(path);
            require(data.size() > 128 && !std::memcmp(data.data(),"DXBC",4) &&
                    std::any_of(data.begin()+4,data.begin()+20,[](auto x){return x!=0;}),
                    "shader container or signature");
            const auto hash = digest(data);
            require(hashes.insert(hash).second,"repeated shader image");
            seals += hash+"\n";
            code[kind][arm] = std::move(data);
        };
        load(0,0,source/"scalar.before.dxil");
        load(0,1,source/"scalar.after.dxil");
        load(1,0,source/"wave.before.dxil");
        load(1,1,source/"wave.after.dxil");
        load(0,2,native/"scalar.native.dxil");
        load(1,2,native/"wave.native.dxil");
        require(hashText(seals) == seal,"unreviewed or changed program set");
    }
};

inline U mix(U x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}
inline U inactive(U n) {
    switch (n & 7u) {
    case 0: return UINT32_MAX;
    case 1: return 0;
    case 2: return 27;
    case 3: return 31;
    case 4: return 0x80000000u;
    case 5: return 32;
    default: return mix(n) | 0x40000000u;
    }
}

// Independent scalar walk over each logical half. An enabled key
// is reduced before lookup. A disabled key, including an arbitrary
// carried value, cannot affect either destination or the table address.
inline void evaluate(const U* x, U* dest, const Table& table) {
    if (x[2] >> 31) return;
    for (U stage=0;stage<2;++stage) {
        for (U half=0;half<2;++half) {
            U value = stage ? x[8+half] : 0;
            U aux = stage ? x[10+half] : 0;
            if ((x[2+stage] >> half) & 1u) {
                const U k = x[4*stage+half] % 32;
                value = table[k];
                switch (k) {
                case 27: aux = value; break;
                case 26: case 30: case 31: aux = 0; break;
                default: break;
                }
            }
            dest[stage*4+half] = aux;
            dest[stage*4+2+half] = value;
        }
    }
}

struct Work {
    U profile{}, kind{}, skipped{}, enabled{}, disabled{}, residual{};
    Words input, seed, reference;
    std::string inputHash, seedHash, outputHash;
    U bytes() const { return U(seed.size())*4; }

    explicit Work(U job, const Table& table) : profile(job), kind(U(job >= 2)) {
        require(profile < profiles, "profile id");
        input.resize((kind ? inputs : 1)*threads+2*guard);
        seed.resize((kind ? outputs : 1)*threads+2*guard);
        for (U i=0;i<input.size();++i) input[i] = mix(i ^ 0x11335577u);
        // Upper bits 11 distinguish these sentinels from generated carry
        // words (10), zero and every independently proven table entry.
        for (U i=0;i<seed.size();++i) seed[i] = 0xc0000000u | mix(i + job*threads);
        reference = seed;
        U scalarCoverage = 0;
        std::array<std::array<bool,16*1024>,2> seen{};
        bool high = false, low = false, zero = false;
        for (U i=0;i<threads;++i) {
            const U base = mix(i+0xb71d2913u);
            if (!kind) {
                const U k = (profile ? i*17u : i/64) & 31u;
                const U x = k | (base & ~31u);
                input[guard+i] = x;
                reference[guard+i] = table[x % 32];
                scalarCoverage |= 1u << k;
                ++enabled;
                continue;
            }
            const bool mixed = profile == 4;
            const U n = profile == 2 ? i/64 : (mixed ? (i/4)&1023u : i);
            const U p = (n * 677u) & 1023u;
            const U q = (p * 109u + 311u) & 1023u;
            const U mask = mixed ? (((i >> 12) ^ n) & 15u) : 15u;
            // First half covers every mask and pair three active times.
            // Second half also has a whole group suppressed.
            const bool skip = mixed && ((i&3u)==3 || (i>=threads/2 && i<threads/2+64));
            U* x = input.data()+guard+inputs*i;
            x[0] = (base & ~31u) | (p & 31u);
            x[1] = (mix(base) & ~31u) | (p >> 5);
            x[2] = (base & 0x7ffffffcu) | (mask & 3u) | (skip ? 0x80000000u : 0);
            x[3] = (mix(base+1) & ~3u) | (mask >> 2);
            x[4] = (mix(base+2) & ~31u) | (q & 31u);
            x[5] = (mix(base+3) & ~31u) | (q >> 5);
            for (U h=0;h<2;++h) x[6+h] = inactive((i>>2) + 3*h + (i>>12));
            for (U h=8;h<12;++h) x[h] = 0x80000000u | (mix(base+h) & 0x3fffffffu);
            U* dst = reference.data()+guard+outputs*i;
            evaluate(x,dst,table);
            if (skip) {
                ++skipped;
                continue;
            }
            seen[0][mask*1024+p] = true;
            seen[1][mask*1024+q] = true;
            for (U s=0;s<2;++s) for (U h=0;h<2;++h) {
                if ((x[2+s] >> h) & 1u) {
                    ++enabled;
                    const U k = x[4*s+h]&31u;
                    residual += U(k==26 || k==27 || k>=30);
                } else {
                    ++disabled;
                    if (s) {
                        high |= x[6+h] == UINT32_MAX;
                        zero |= x[6+h] == 0;
                        low |= x[6+h] == 27;
                        require(dst[4+h]==x[10+h] && dst[6+h]==x[8+h],"disabled carry");
                    } else require(dst[h]==0 && dst[2+h]==0,"disabled first region");
                }
            }
        }
        if (!kind) require(scalarCoverage==UINT32_MAX,"scalar key coverage");
        else {
            const auto count = profile == 4 ? 16384 : 1024;
            for (const auto& domain : seen)
                require(std::count(domain.begin(),domain.end(),true)==count,"logical pair coverage");
            require(enabled+disabled==4*(threads-skipped) && residual &&
                    (profile != 4 || (disabled && high && zero && low && skipped)), "lane coverage");
        }
        U changed = 0;
        for (size_t j=0;j<seed.size();++j) changed += U(seed[j]!=reference[j]);
        require(changed==(threads-skipped)*(kind?outputs:1), "missing write or stale seed coincidence");
        inputHash = digest(asBytes(input));
        seedHash = digest(asBytes(seed));
        outputHash = digest(asBytes(reference));
    }

    void report(std::ostream& out) const {
        out << "case=" << names[profile] << " inputs=" << input.size() << " outputs=" << seed.size()
            << " skipped=" << skipped << " enabled=" << enabled << " disabled=" << disabled
            << " residual=" << residual << " input=" << inputHash << " seed=" << seedHash
            << " expected=" << outputHash << '\n';
    }
};
} // namespace decision
