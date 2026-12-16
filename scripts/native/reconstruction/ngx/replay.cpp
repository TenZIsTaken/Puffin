// One independent feature and two fenced evaluations per arm and control.
// Compile from pinned sources. Never search for another driver or model.
#define NOMINMAX
#include "../../select-raw/context.hpp"
#include "session.hpp"
#include "timestamps.hpp"
#include <profiles.hpp>
#include <cstdlib>
#include <iostream>
#include <string_view>

namespace {
namespace fs = std::filesystem;
using select_raw::Context;
using select_raw::Bytes;
using select_raw::digest;
using rrseq::ngx::need;
using rrseq::Passes;
using rrseq::Control;
using rrseq::ngx::Core;

template<size_t N> Bytes fxc(const char (&src)[N]) {
    Microsoft::WRL::ComPtr<ID3DBlob> object, errors;
    const auto result = D3DCompile(src, N-1, "larp", nullptr, nullptr, "main", "cs_5_1",
                                   0, 0, &object, &errors);
    if (errors)
        std::cerr.write(static_cast<char*>(errors->GetBufferPointer()),
                        static_cast<std::streamsize>(errors->GetBufferSize()));
    select_raw::ok(result, "compile control");
    const auto base = static_cast<const unsigned char*>(object->GetBufferPointer());
    return {base, base + object->GetBufferSize()};
}

struct Pair {
    Bytes guide, hdr;
    void check(bool expected) const {
        need(rrseq::device_detail::inspect(guide, true)==expected &&
             rrseq::device_detail::inspect(hdr, false)==expected, "shader format");
        std::cout << "native=" << expected << " guide=" << digest(guide) << " rcas=" << digest(hdr) << std::endl;
    }
};

void verify_files(const fs::path& loader, const fs::path& folder) {
    auto pin = [](const fs::path& file, std::string_view hash) {
        need(file.is_absolute() && fs::is_regular_file(file) &&
             digest(select_raw::read(file, 128u<<20)) == hash, "driver or model digest mismatch");
    };
    pin(loader, "fb08c217864b14b9b9fc7004466942e175c9fe37691ff2e29f8808b5f50298da");
    pin(rrseq::ngx::installed_rr, "7006c3a729276e876e06a97c6262672a1be96a58d69b0e85877f911146b98fbe");
    pin(folder/L"nvngx_dlss.dll", "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e");
    pin(folder/L"nvngx_dlssd.dll", "b49435ae346f227feafe7bbe937d88277ea0ee7323975ec06488f377fdb46cee");
}

void submit(Context& c) noexcept {
    try {
        c.finish();
    } catch (const std::exception& failure) {
        // A lost fence can leave the queue reading our objects. Let process
        // termination own teardown without unwinding the feature or resources.
        std::cerr << "queue completion failed " << failure.what() << std::endl;
        std::_Exit(3);
    }
}
using Sequence = std::array<Passes::Outputs,2>;

using Rows = std::array<std::array<UINT64,4>,2>;
Sequence run(Context& c, Core& core, const rrseq::Clip& clip, const Pair& programs,
             rrseq::Timestamps* clock=nullptr, Rows* times=nullptr) {
    need(bool(clock)==bool(times), "timestamp configuration");
    Passes passes(c.device.Get(), programs.guide, programs.hdr);
    const auto& info = passes.info();
    std::cout << "native=" << info.native_dxil << " bytes=" << info.image_bytes
              << " images=" << info.image_allocation << " upload=" << info.upload_allocation
              << " readback=" << info.readback_allocation << std::endl;
    rrseq::ngx::Session session(core, c.list.Get());
    submit(c);
    session.landed(c.fence.Get(), c.sent);
    Sequence out;
    for (size_t i=0; i<clip.size(); ++i) {
        const auto& frame = clip[i];
        auto* list = c.list.Get();
        passes.prepare(frame);
        passes.upload(list);
        if (clock) clock->mark(list,0);
        passes.guide(list);
        if (clock) clock->mark(list,1);
        passes.evaluate(list, [&](const rrseq::Bindings& b) {
            return session.record(list, frame, b);
        });
        passes.sharpen(list,[&]{ if (clock) clock->mark(list,2); });
        passes.checkpoint(list,[&]{ if (clock) clock->mark(list,3); });
        if (clock) clock->resolve(list);
        submit(c);
        session.landed(c.fence.Get(), c.sent);
        out[i] = passes.finish(c.fence.Get(), c.sent);
        if (clock) (*times)[i]=clock->finish();
    }
    session.close();
    return out;
}

using Prints = std::array<std::array<std::string,7>,2>;
Prints compare(Control control, const Sequence& a, const Sequence& b) {
    Prints prints{};
    for (size_t t=0; t<a.size(); ++t) {
        for (size_t p=0; p<a[t].size(); ++p) {
            const auto& left = a[t][p];
            const auto& right = b[t][p];
            need(left.size()==right.size() && !left.empty(), "plane length mismatch");
            prints[t][p] = digest(left);
            std::cout << "control=" << static_cast<unsigned>(control) << " t=" << t
                      << " plane=" << p << " bytes=" << left.size() << " sha256=" << prints[t][p] << std::endl;
            if (left!=right) {
                size_t changed=0;
                for (size_t k=0; k<left.size(); ++k) changed += left[k]!=right[k];
                std::cerr << "different bytes=" << changed << " candidate=" << digest(right) << std::endl;
                throw std::runtime_error("unequal arm results");
            }
        }
    }
    return prints;
}

void temporal(const std::array<Prints,4>& h) {
    // Equal first frames despite different future reset decisions.
    need(h[0][0]==h[2][0] && h[1][0]==h[3][0], "first frame instability");
    for (size_t i=1; i<h.size(); ++i)
        for (size_t p=0; p<5; ++p)
            need(h[0][0][p]==h[i][0][p], "guide response to sub-threshold prior light");
    for (size_t i=1; i<h.size(); ++i)
        for (size_t p=0; p<5; ++p)
            need(h[0][1][p]==h[i][1][p], "current guides changed");
    for (size_t p : {5u,6u}) {
        need(h[0][0][p]!=h[1][0][p], "lighting control ineffective");
        need(h[0][1][p]!=h[1][1][p], "no prior-frame response");
        need(h[0][1][p]!=h[2][1][p], "reset control ineffective");
        need(h[2][1][p]==h[3][1][p], "reset retained prior lighting");
    }
}
void measure(Context& c, Core& core, const Pair& a, const Pair& b, const Prints& expected,
             unsigned seed) {
    // Bracket the two directions with all-control blocks. Each evaluation
    // uses the same validated reference clip and a fresh feature per pair.
    // Frame zero primes history, frame one is the primary comparison.
    static constexpr const char* order[] = {
        "ABBA","BAAB","AAAA", "BAAB","ABBA","AAAA",
        "BAAB","ABBA","AAAA", "ABBA","BAAB","AAAA"
    };
    const auto clip=rrseq::make(seed);
    rrseq::validate(clip,seed);
    rrseq::Timestamps clock(c);
    std::cout << "begin_timing seed=" << seed << " hz=" << c.hz << std::endl;
    for (size_t round=0;round<std::size(order);++round) {
        for (size_t slot=0;slot<4;++slot) {
            const char arm=order[round][slot];
            Rows times{};
            const auto out=run(c,core,clip,arm=='A' ? a : b,&clock,&times);
            for (size_t i=0;i<out.size();++i)
                for (size_t p=0;p<out[i].size();++p)
                    need(digest(out[i][p])==expected[i][p],"timed frame differs from untimed reference");
            for (size_t i=0;i<out.size();++i) {
                std::cout << "sample round=" << round << " slot=" << slot << " arm=" << arm
                          << " frame=" << i << " ticks=" << times[i][0] << ',' << times[i][1]
                          << ',' << times[i][2] << ',' << times[i][3] << " matched=7" << std::endl;
            }
        }
    }
}
} // namespace

int wmain(int argc, wchar_t** argv) try {
    const bool inspect = argc==2 && std::wstring_view(argv[1])==L"--inspect";
    const bool time = argc==5 && std::wstring_view(argv[1])==L"--time";
    need(inspect || time || (argc==5 && std::wstring_view(argv[1])==L"--device"),
         "use --inspect or (--device|--time) DRIVER MODEL_DIRECTORY NEW_LOG_DIRECTORY");
    const Pair a{fxc(guideControl),fxc(hdrControl)};
    const Pair b{{std::begin(guideNative),std::end(guideNative)}, {std::begin(hdrNative),std::end(hdrNative)}};
    a.check(false);
    b.check(true);
    need(digest(a.guide)=="f785043f0f570379e63a1694add6882aaec5f0581535a2fe5ca9cdcaf0211f62" &&
         digest(a.hdr)=="0428270890eb73a8125d69086fdd4855fd75bef42ec2050902625c0686f3ad44" &&
         digest(b.guide)=="2be0583c6df9b2aa75ce14149a75e6fbb1fe6b0330edf86afcb59380f8ff28a0" &&
         digest(b.hdr)=="14301512b531e725f1c96869912ac1f5ccda56ea37bad473ec2d55bfa44e72d8",
         "different shaders from the two clean controls");
    if (inspect) return 0;
    const fs::path loader=argv[2], models=argv[3], logs=argv[4];
    verify_files(loader, models);
    need(logs.is_absolute() && fs::create_directory(logs), "new, absolute private log directory required");
    Context c;
    Core core(c.device.Get(), loader, models, logs);
    constexpr unsigned seed = 20261216;
    std::array<Prints,4> h{};
    for (auto control : {Control::Reference,Control::PriorChange,Control::WrongReset,Control::PriorChangeReset}) {
        const auto index=static_cast<unsigned>(control);
        const auto clip = rrseq::make(seed,control);
        rrseq::validate(clip,seed,control);
        const auto first = run(c,core,clip,index%2 ? b : a);
        const auto second = run(c,core,clip,index%2 ? a : b);
        h[index] = index%2 ? compare(control,second,first) : compare(control,first,second);
    }
    std::cout << "checking temporal controls" << std::endl;
    temporal(h);
    std::string hashes;
    for (const auto& sequence:h) for (const auto& frame:sequence)
        for (const auto& sha:frame) hashes += sha;
    need(digest({reinterpret_cast<const unsigned char*>(hashes.data()),hashes.size()})==
         "b3e7f63164ca3a9641b7cd2732acbde3fedb580c0d3976b408396e147e2f18d9",
         "independent preflight disagrees with either prior clean control");
    if (time) measure(c,core,a,b,h[0],seed);
    std::cout << "checking driver and model bytes" << std::endl;
    verify_files(loader,models);
    std::cout << "closing NGX" << std::endl;
    core.close();
    std::cout << "synthetic=pass controls=4 feature_instances=8 frames=16 planes_compared=56" << std::endl;
    if (time) std::cout << "timing=pass blocks=12 frames=96 planes_compared=672" << std::endl;
    return 0;
} catch (const std::exception& error) {
    std::cerr << "rejected " << error.what() << std::endl;
    return 1;
}
