"""Produce a checked private header for the isolated DIRECT comparison."""

from hashlib import sha256
from pathlib import Path
import sys


SOURCE = Path(__file__).resolve().parent.parent
PINS = {
    "archive.hpp": "d6b93bbb0e81cbba4f387e2cbc1e5adf4f9ea98e217c266c5cd9ee2407a54e73",
    "plan.hpp": "5cb7d00690257a9b7ca076f003506859ebc9edc7d871f91d6070b8d226189d2a",
    "replay.cpp": "af0623e4c2a9c9c177a1efde271dd0fd98104531c087bd8d85e994852c1219cc",
}


def read(name):
    data = (SOURCE / name).read_bytes().replace(b"\r\n", b"\n")
    digest = sha256(data).hexdigest()
    if digest != PINS[name]:
        raise ValueError(f"frozen {name} changed")
    print(f"source={name} canonical_sha256={digest}")
    return data


def once(source, marker, replacement):
    if source.count(marker) != 1:
        raise ValueError(f"ambiguous frozen marker {marker!r}")
    return source.replace(marker, replacement)


def render():
    archive = once(read("archive.hpp"), b"#pragma once\n", b"")
    plan = once(read("plan.hpp"), b'#pragma once\n#include "archive.hpp"', archive)
    code = read("replay.cpp")
    stop = b"\nstatic void run(std::string_view mode, const Archive& archive, U seed) {"
    if code.count(stop) != 1:
        raise ValueError("expected a single fixture boundary")
    prefix = code[:code.index(stop)]
    prefix = once(prefix, b'#include "plan.hpp"', plan)
    prefix = once(prefix, b"class Fixture {\n", b"class Fixture {\n    friend class TileSuite;\n")
    return b"#pragma once\n" + prefix + b"} // namespace sparse_copy\n"


def main():
    if len(sys.argv) != 2:
        raise ValueError("expected a private output directory")
    directory = Path(sys.argv[1]).resolve(strict=True)
    if not directory.is_dir() or directory.is_relative_to(SOURCE.parents[2]):
        raise ValueError("select a build directory outside the checkout")
    data = render()
    path = directory / "frozen.hpp"
    with path.open("xb") as f:
        f.write(data)
    if path.read_bytes() != data:
        raise ValueError("incomplete fixture header")
    print(f"header=frozen.hpp bytes={len(data)} sha256={sha256(data).hexdigest()}")


if __name__ == "__main__":
    main()
