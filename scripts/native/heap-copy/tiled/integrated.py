"""Reproduce the heap-tiled-02 sources and build command without running the replay."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path, PureWindowsPath
import runpy
import shutil
import subprocess


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
FLAGS = [
    "/nologo", "/std:c++20", "/O2", "/EHsc", "/permissive-", "/W4", "/WX",
    "/utf-8", "/I.", "integrated.cpp", "/link",
    "d3d12.lib", "dxgi.lib", "d3dcompiler.lib", "bcrypt.lib",
]
PINS = {
    "prepare.py": "ab0303a53095717f01f96c72e7f8d39444b43566961a1ac76b56ce8bf397994a",
    "tiled.cpp": "116fc36fb66c7cf5c4a25a90adddc491463cd180bd582bb4de7de0c30c80e78d",
    "tiles.hpp": "f0f96942d95a95c9a7db4232daee2147a6c613bdf10b8464a146c70eb3b75b0a",
    "kernel.hpp": "1ce0e8eb0fa834e60d9d32494a06631193bf4998b79fe433e6c8da376d7b067c",
    "heap_tiles.hlsl": "474cbc2125937485b1d4ec34afe18c227aac39cd85b045eea0743adb545dd389",
    "frozen.hpp": "0017ceebc3cebe78a2fb6ea135674cd756c0b6d8d0cc18be1a83f17cf304b43b",
    "integrated.cpp": "194c3fe769a3727cfa5b9e0b785ae255c6ff892955faea41a48a4edfcaa33d59",
    "cl.exe": "e87e78b3ef6580b75aebda843f8a22e874612d9f766344046551399f898eb226",
    "integrated.exe": "44f351a2372609d7db5d11bded37efd6ae88bab9423499c7f6170ee2af934077",
}


def pinned(name, data):
    digest = sha256(data).hexdigest()
    if digest != PINS[name]:
        raise ValueError(f"changed {name}, sha256={digest}")
    print(f"verified={name} sha256={digest}")
    return data


def render():
    def local(name):
        return pinned(name, (HERE / name).read_bytes().replace(b"\r\n", b"\n"))

    local("prepare.py")
    fixture = runpy.run_path(str(HERE / "prepare.py"))
    once = fixture["once"]
    # Rust include_str! supplies the literal file bytes, including the final newline.
    shader = pinned("heap_tiles.hlsl", (ROOT / "crates/larp-gpu/src/host/heap_tiles.hlsl").read_bytes())
    ns = b"namespace sparse_copy {\n"
    src = once(local("tiled.cpp"), ns, ns + b'constexpr char integrated[] = R"FXC(' + shader + b')FXC";\n')
    src = once(src, b'D3DCompile(tile_kernel, sizeof(tile_kernel) - 1, "tile", macros, nullptr,',
               b'D3DCompile(packed ? integrated : tile_kernel,\n'
               b'            packed ? sizeof(integrated)-1 : sizeof(tile_kernel)-1,\n'
               b'            packed ? "larp" : "tile", packed ? nullptr : macros, nullptr,')
    marker = b"        if (errors) std::cerr.write("
    src = once(src, marker, b'        check(!errors, "FXC emitted diagnostics");\n' + marker)
    return {
        "integrated.cpp": pinned("integrated.cpp", src),
        "frozen.hpp": pinned("frozen.hpp", fixture["render"]()),
        "kernel.hpp": local("kernel.hpp"),
        "tiles.hpp": local("tiles.hpp"),
    }


def compare(folder, files):
    for name, data in files.items():
        if (folder / name).read_bytes() != data:
            raise ValueError(f"{name} differs from reconstructed source")


def receipt(compiler, digest):
    return dict(command=[compiler, *FLAGS], source_sha256=PINS["integrated.cpp"],
                compiler_sha256=PINS["cl.exe"], exe_sha256=digest)


def audit(folder, files):
    compare(folder, files)
    stored = json.loads((folder / "integrated.json").read_bytes())
    compiler = stored["command"][0]
    path = PureWindowsPath(compiler)
    if not path.is_absolute() or path.name.lower() != "cl.exe" or stored != receipt(compiler, PINS["integrated.exe"]):
        raise ValueError("archived command or receipt differs")
    pinned("integrated.exe", (folder / "integrated.exe").read_bytes())


def build(folder, files):
    folder = folder.parent.resolve(strict=True) / folder.name
    if folder.is_relative_to(ROOT) or folder.name in ("", ".", ".."):
        raise ValueError("choose a new private directory outside the checkout")
    if any(os.environ.get(key) for key in ("CL", "_CL_", "LINK", "_LINK_")):
        raise ValueError("remove implicit compiler and linker options")
    compiler = shutil.which("cl.exe")
    if not compiler:
        raise ValueError("use the x64 MSVC SDK environment")
    compiler = Path(compiler).resolve(strict=True)
    pinned("cl.exe", compiler.read_bytes())
    folder.mkdir()
    for name, data in files.items():
        with (folder / name).open("xb") as stream:
            stream.write(data)
    compare(folder, files)
    subprocess.run([str(compiler), *FLAGS], cwd=folder, check=True)
    compare(folder, files)
    pinned("cl.exe", compiler.read_bytes())
    digest = sha256((folder / "integrated.exe").read_bytes()).hexdigest()
    with (folder / "integrated.json").open("x", encoding="utf-8") as stream:
        json.dump(receipt(str(compiler), digest), stream, indent=2)
    print(f"exe_sha256={digest} matches_archive={digest == PINS['integrated.exe']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="only reconstruct and verify the four source files in memory")
    mode.add_argument("--audit", type=Path, help="also check the original private archive and receipt, read only")
    mode.add_argument("--build", type=Path, help="compile in a new private directory, without running the result")
    args = parser.parse_args()
    files = render()
    if args.audit:
        audit(args.audit, files)
    elif args.build:
        build(args.build, files)


if __name__ == "__main__":
    main()
