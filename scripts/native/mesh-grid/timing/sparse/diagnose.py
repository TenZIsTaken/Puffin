"""Prepare a fresh, diagnostic-only raster matrix. No compilation, timing or submission."""
import argparse
from hashlib import sha256
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from prepare import HERE, change, derive, include


def splice(text, left, right, replacement=""):
    if text.count(left) != 1 or text.count(right) != 1:
        raise ValueError("ambiguous source region")
    start = text.index(left)
    end = text.index(right, start)
    return text[:start] + replacement + text[end:]


def sources():
    baseline = derive(384)
    main = change(baseline["sparse.cpp"], '#include "sparse_plan.hpp"',
                  '#include "probe_plan.hpp"\n' + include(HERE / "probe.hpp"))
    main = splice(main, "static UINT64 qpc()", "static History preflight")
    main = change(main, "viewport(dst, endPixel);", "probe::terminal(dst);\n        viewport(dst, endPixel);")
    main = change(main, "low::bind(list.Get(), runPixel, job.bias);", "probe::body(list.Get(), job.bias);")
    main = splice(main, "    UINT64 gpuHz", "    // Base::signature", "    U verified = 0;\n\n")
    main = change(main, "const char* phase, bool measure)", "const char* phase)")
    main = change(main, "        std::array<Cpu, controls> times{};\n", "")
    main = splice(main, "            if (measure) {\n                list->EndQuery", "        end();\n\n        std::array", """
            list->BeginQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, i);
            record_grid(&sink, &job, arm);
            list->EndQuery(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, i);
            copy(i);
        }
        list->ResolveQueryData(queries.Get(), D3D12_QUERY_TYPE_PIPELINE_STATISTICS1, 0, controls,
                               readback.Get(), statsOffset);
""")
    main = splice(main, "            if (actual != job.image)", "public:", """
            Stats stat{};
            std::memcpy(&stat, result.data() + statsOffset + sizeof(Stats) * i, sizeof(stat));
            probe::observe(job, actual, stat);
            ++verified;
        }
    }

""")
    main = splice(main, "        ok(queue->GetTimestampFrequency(&gpuHz)", "        ok(device->CreateCommandAllocator")
    main = splice(main, "        query = {D3D12_QUERY_HEAP_TYPE_TIMESTAMP", "        const D3D12_DESCRIPTOR_HEAP_DESC rtv")
    main = splice(main, "    void execute(const History& history", "};\n} // namespace timing", r"""    int inspect(const History& history) {
        U rejected = 0;
        for (U m = 0; m < probe::Count; ++m) {
            probe::mode = probe::Mode(m);
            for (const auto& job : history) run(job, 0, "probe");
            rejected += probe::failures[m];
            std::cout << "variant=" << probe::labels[m] << " rejected=" << probe::failures[m] << '\n';
        }
        require(verified == jobs * controls * probe::Count, "incomplete diagnostic");
        std::cout << "diagnostic=complete samples=" << verified << " rejected=" << rejected
                  << " fences=" << signal << " timed=0\n";
        return rejected ? 3 : 0;
    }
""")
    main = splice(main, "    require(argc == 5", "    edges();", """    require(argc == 5 && (mode == L"--cpu" || mode == L"--diagnose"),
            "usage: probe --cpu|--diagnose inputs.bin original.dxil grouped.dxil");
""")
    main = change(main, "    std::cout.flush();", "    timing::probe::preflight();\n    std::cout.flush();")
    main = change(main, 'else timing::Runner(original, batch, inputs).execute(history, mode == L"--measure");',
                  'else return timing::Runner(original, batch, inputs).inspect(history);')
    main = change(main, "timing rejected:", "diagnostic failed:")
    if any(op in main for op in ("--measure", "QueryPerformanceCounter", "QUERY_TYPE_TIMESTAMP")):
        raise ValueError("unexpected timing path")
    return {"probe_plan.hpp": baseline["sparse_plan.hpp"], "probe.cpp": main}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        files = sources()
        dest = args.directory.resolve()
        if dest.is_relative_to(HERE.parents[4]):
            raise ValueError("requires private directory outside the checkout")
        dest.mkdir(exist_ok=False)
        for name, text in files.items():
            data = text.encode()
            with (dest / name).open("xb") as out:
                out.write(data)
            print(f"{name} sha256={sha256(data).hexdigest()}")
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
