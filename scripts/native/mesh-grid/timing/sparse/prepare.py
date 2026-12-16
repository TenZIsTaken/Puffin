"""Derive an isolated sparse-raster build from the frozen centered sources."""
import argparse
from hashlib import sha256
from pathlib import Path

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
PLAN = "6946a4aca30b5e7bb268c7db1d7124a5408042c97d9e3b9558011f053d494294"
MAIN = "6957dcff4ff29fc40f789b2ddf331a4eb7f4bea39f064fc0460e851e894d33e9"
SIZES = (96, 384, 1536)


def source(name, pin):
    data = (PARENT / name).read_text(encoding="utf-8")
    if sha256(data.encode()).hexdigest() != pin:
        raise ValueError(f"centered source changed, review {name}")
    return data


def change(data, before, after):
    if data.count(before) != 1:
        raise ValueError(f"ambiguous edit {before!r}")
    return data.replace(before, after)


def include(path):
    return f'#include "{path.resolve(strict=True).as_posix()}"'


def derive(n):
    if n not in SIZES:
        raise ValueError("unsupported scale")
    plan = source("plan.hpp", PLAN)
    main = source("timing.cpp", MAIN)
    plan = change(plan, '#include "../grouped.hpp"',
                  include(PARENT.parent / "grouped.hpp") + "\n" + include(HERE / "sparse.hpp"))
    plan = change(plan, "packets = 96,", f"packets = {n},")
    plan = change(plan, "bool prior = false;", """const auto sparse = low::coverage(archive.at(bias), runPixel);
        bool prior = false;""")
    plan = change(plan, "prior = typed;", """active += low::covered(sparse, typed && spec.redirect);
                    prior = typed;""")
    plan = change(plan, "            active += proof[p]->nondegenerate;\n", "")
    main = change(main, '#include "../geometry/base.hpp"', include(PARENT.parent / "geometry/base.hpp"))
    main = change(main, '#include "plan.hpp"', '#include "sparse_plan.hpp"')
    main = change(main, "if (i < biases) center(archive[i]);", """if (i < biases) {
            center(archive[i]);
            const auto hits = low::coverage(archive[i], runPixel);
            const auto p = low::centers[i];
            std::cout << "sparse=" << i << " x=" << p.x << " y=" << p.y << " hits="
                      << hits[0] << ',' << hits[1] << ',' << hits[2] << ',' << hits[3] << '\\n';
        }""")
    main = change(main, "viewport(list.Get(), runPixel);", "low::bind(list.Get(), runPixel, job.bias);")
    return {"sparse_plan.hpp": plan, "sparse.cpp": main}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--packets", type=int, choices=SIZES, default=384)
    args = parser.parse_args()
    try:
        files = derive(args.packets)
        dest = args.directory.resolve()
        if dest.is_relative_to(HERE.parents[4]):
            raise ValueError("use an isolated private directory outside the checkout")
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
