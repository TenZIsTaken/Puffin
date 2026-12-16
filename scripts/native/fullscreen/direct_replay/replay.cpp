// Keep the original checker a separate, unchanged program. Include its
// bounded wire reader and D3D12 helpers here, but do not call its entry.
#define wmain frozen_original_entry
#include "../original/replay.cpp"
#undef wmain
#include "timing.hpp"

namespace direct_replay {
void compare(std::ostream& out, const Inputs& in, const Projection& plan, const Sources& sources,
             bool fixture, bool measure) {
    LARGE_INTEGER hz{};
    require(QueryPerformanceFrequency(&hz) && hz.QuadPart > 0, "QPC frequency");
    original::Device context;
    require(context.vendor == 4318 && context.adapter == 11269, "not the reviewed adapter");
    auto* device = context.device.Get();
    const Pipelines psos{sources.make(device,normal), sources.make(device,direct), sources.make(device,bundle)};
    const Immutable data(context, in, plan);
    out << ",\"vendor\":" << context.vendor << ",\"adapter\":" << context.adapter
        << ",\"qpc_hz\":" << hz.QuadPart << ",\"memory\":";
    data.ledger.report(out);
    out << ",\"control_targets\":1,\"timing_targets\":" << (measure ? Timed::slots : 0);

    original::Target target(device, in.width, in.height, in.before, in.flags);
    const auto render = [&](char arm, U first) {
        auto* list = context.list.Get();
        target.begin(list);
        if (arm) {
            const U id = labelArm(arm);
            data.draw(list, psos[id], in, id, first);
        }
        target.finish(list);
        context.run();
    };
    render(0,0);
    require(!target.compare(in.before), "seed copy failed");
    Bytes snapshot = in.before;
    snapshot.back() ^= 1;
    require(target.compare(snapshot) == 1, "single-byte negative did not fail");

    // Two unchanged original draws, from independently seeded targets.
    // A physical oracle is always external. For a fixture the first A draw
    // establishes a local repeatability reference for all following draws.
    render('A',3);
    const auto changed = target.compare(in.before, snapshot);
    require(changed && !std::equal(snapshot.begin()+4, snapshot.end(), snapshot.begin()),
            "unchanged or spatially flat reference output");
    if (!fixture) require(!target.compare(in.expected), "DEFAULT original mismatch");
    render('D',3);
    require(!target.compare(snapshot), "A/D disagreement");
    out << ",\"output_sha256\":\"" << sha(snapshot) << "\",\"changed_bytes\":" << changed
        << ",\"seed_different\":0,\"corrupt_different\":1,\"original_different\":[0,0]";
    for (char label : std::string_view("ABC")) {
        render(label,0); // slots 0..2 are identical zero positions
        require(!target.compare(in.before), "wrong-offset control modified target");
    }
    out << ",\"wrong_offset_seed_different\":[0,0,0]";
    const auto sweep = [&](std::string_view order) {
        out << '[';
        bool separator = false;
        for (char label : order) {
            render(label,3);
            const auto different = target.compare(snapshot);
            if (different) {
                std::ostringstream msg;
                msg << "exact output failed on arm " << label << " differing_bytes=" << different;
                throw std::runtime_error(msg.str());
            }
            out << (separator ? "," : "") << "[\"" << label << "\"," << different << ']';
            separator = true;
        }
        out << ']';
    };
    out << ",\"preflight\":";
    sweep("ABCD");
    if (measure) {
        require(!fixture, "no synthetic measurement");
        Timed timed(device, in);
        timed.blocks(out, in, data, psos);
    }
    out << ",\"postflight\":";
    sweep("DCBA");
}
} // namespace direct_replay

int wmain(int argc, wchar_t** argv) try {
    using namespace direct_replay;
    require(argc == 5, "use review.py and an exact original receipt");
    const std::wstring_view mode(argv[1]);
    const bool fixture = mode == L"--cpu-fixture" || mode == L"--verify-fixture";
    const bool cpu = mode == L"--cpu-fixture" || mode == L"--cpu";
    const bool measure = mode == L"--measure";
    require(fixture || cpu || measure || mode == L"--verify", "unsupported replay mode");
    require(_setmode(_fileno(stdin), _O_BINARY) != -1, "binary stdin");
    const Sources sources(argv[2], argv[3]);
    CheckedStream stream;
    Reader reader;
    const Inputs in(reader, fixture);
    stream.verify(argv[4]);
    const Projection plan(in, fixture);
    std::ostringstream out;
    out << std::boolalpha << "{\"version\":1,\"fixture\":" << fixture << ",\"cpu\":" << cpu
        << ",\"measure\":" << measure << ",\"width\":" << in.width << ",\"height\":" << in.height
        << ",\"flags\":" << in.flags << ",\"stream_bytes\":" << ((640ull<<20)-reader.room)
        << ",\"bytes\":" << in.before.size() << ",\"strip\":[3,1,3,0],\"indexed_vs\":true"
        << ",\"seed_sha256\":\"" << sha(in.before) << "\",\"oracle_sha256\":\"" << sha(in.expected)
        << "\",\"filmic\":" << plan.filmic << ",\"tone\":" << plan.tone
        << ",\"bias\":" << plan.bias << ",\"slots\":" << in.slots.size()
        << ",\"fed_bytes\":" << in.fedBytes << ",\"table_bytes\":" << in.tableBytes
        << ",\"logical_raw\":[";
    for (U i=0; i<3; ++i) {
        out << (i ? "," : "") << '[' << plan.suffix[i].size() << ",\"" << sha(plan.suffix[i]) << "\"]";
    }
    out << ']';
    if (!cpu) compare(out, in, plan, sources, fixture, measure);
    out << "}\n";
    std::cout << out.str();
    return 0;
} catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
