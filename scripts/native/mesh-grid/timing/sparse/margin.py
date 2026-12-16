"""Produce a dedicated fixed-margin build in a new private directory."""
import argparse
from hashlib import sha256
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from prepare import HERE, change, derive, include

PINS = {
    "prepare.py": "81ceed80974af2eebd06229df9fcf3fb846e711b9901316a4ee95a63280dff42",
    "sparse.hpp": "d757105ad024f0274ad42a474335549ec8324eebec22f4d5b548f1f88ffb78fb",
}


def sources():
    for name, expected in PINS.items():
        data = (HERE / name).read_text(encoding="utf-8").encode()
        if sha256(data).hexdigest() != expected:
            raise ValueError(f"unreviewed change to {name}")
    baseline = derive(384)
    main = change(baseline["sparse.cpp"], '#include "sparse_plan.hpp"',
                  '#include "margin_plan.hpp"\n' + include(HERE / "margin.hpp"))
    main = change(main, "low::bind(list.Get(), runPixel, job.bias);", "margin::body(list.Get(), job.bias);")
    main = change(main, "viewport(dst, endPixel);", "margin::restore(dst);\n        viewport(dst, endPixel);")
    main = change(main, "    std::cout.flush();", "    timing::margin::check();\n    std::cout.flush();")
    main = change(main, r'std::cout << " image=exact\n";',
                  'std::cout << " image=exact";\n            margin::print(actual);')
    return {"margin_plan.hpp": baseline["sparse_plan.hpp"], "margin.cpp": main}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        files = sources()
        dest = args.directory.resolve()
        if dest.is_relative_to(HERE.parents[4]):
            raise ValueError("use an isolated directory outside the checkout")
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
