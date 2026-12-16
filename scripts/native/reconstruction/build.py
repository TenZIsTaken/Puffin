"""Build the guide-conversion fixture in a fresh directory with the x64 Windows SDK."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
CONVERT = HERE.parents[2] / "crates/larp-gpu/src/rr/convert.rs"
# Normalized UTF-8 source at release bfe75e4. Re-audit Kinds before updating.
CONTROL_PIN = "fb0b9d0934cefaa4024c041f174fac0dd638380e5acad6107bd78cbba5c93610"
DEFINES = """#define OCT24 1
#define ROUGH_CHANNEL 0
#define ROUGH_FROM_NORMAL 1
#define GLOSS 1
#define SPECULAR 2
#define UNWRITTEN 0.5
"""


def sha(data):
    return hashlib.sha256(data).hexdigest()


def control():
    rust = CONVERT.read_text(encoding="utf8")
    if sha(rust.encode()) != CONTROL_PIN:
        raise ValueError("convert.rs changed, verify the control and its input contract")
    return DEFINES + rust.split('const SOURCE: &str = r#"', 1)[1].split('"#;', 1)[0]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("new_directory", type=Path)
    ap.add_argument("--flags", type=int, required=True, choices=(0, 1, 2, 3, 5, 7, 13, 15))
    ap.add_argument("--camera", type=int, required=True, choices=(0, 1))
    ap.add_argument("--ordered", action="store_true", help="compile the three operation-order variants")
    options = ap.parse_args()
    out = options.new_directory.resolve()
    source = control()
    dxc, cl = (shutil.which(o) for o in ("dxc.exe", "cl.exe"))
    if not dxc or not cl:
        raise RuntimeError("start from the x64 Visual Studio and Windows SDK environment")
    out.mkdir()
    manifest = {"flags": options.flags, "camera": options.camera, "commands": [],
                "control_source": sha(source.encode()), "sha256": {}}
    cpp = HERE / "replay.cpp"
    hlsl = HERE / ("guides_ordered.hlsl" if options.ordered else "guides.hlsl")
    transfer = HERE / "transfer.hlsl"
    for path in (Path(dxc), Path(cl), Path(__file__), cpp, hlsl, transfer):
        manifest["sha256"][path.name] = sha(path.read_bytes())

    def run(*args):
        cmd = list(map(str, args))
        manifest["commands"].append(cmd)
        subprocess.run(cmd, cwd=out, check=True)

    header = [f'constexpr char control[] = R"FXC({source})FXC";',
              f'constexpr unsigned profileFlags={options.flags}, profileCamera={options.camera};']
    def embed(name, path):
        code = path.read_bytes()
        manifest["sha256"][path.name] = sha(code)
        header.append(f"constexpr unsigned char {name}[]={{")
        header.extend(",".join(map(str, code[i:i+32])) + "," for i in range(0, len(code), 32))
        header.append("};")

    diagnostic = out / "transfer.dxil"
    run(dxc, "-E", "main", "-T", "cs_6_6", "-O3", "-Ges", "-WX", "-Fo", diagnostic, transfer)
    embed("transferCode", diagnostic)
    programs = []
    for poly in range(1 if options.ordered else 2):
        for layout in range(3):
            name = f"ordered_{layout}" if options.ordered else f"native_{poly}_{layout}"
            path = out / (name + ".dxil")
            run(dxc, "-E", "main", "-T", "cs_6_6", "-O3", "-Ges", "-WX",
                "-D", f"GUIDE_FLAGS={options.flags}", "-D", f"GUIDE_CAMERA={options.camera}",
                "-D", f"GUIDE_LAYOUT={layout}", "-D", f"GUIDE_POLY={poly}", "-Fo", path, hlsl)
            embed(name, path)
            programs.append(f'{{"{name}",{name},{layout}}}')
    header.append("constexpr Program candidates[]={" + ",".join(programs) + "};")
    (out / "programs.hpp").write_bytes(("\n".join(header)+"\n").encode("ascii"))
    run(cl, "/nologo", "/W4", "/WX", "/std:c++20", "/EHsc", "/O2", "/utf-8", "/I.",
        "/Foguide.obj", "/Feguide.exe", cpp, "/link", "d3d12.lib", "dxgi.lib",
        "bcrypt.lib", "d3dcompiler.lib")
    for name in ("programs.hpp", "guide.exe"):
        manifest["sha256"][name] = sha((out / name).read_bytes())
    (out / "build.json").write_text(json.dumps(manifest, indent=2) + "\n", "utf8")


if __name__ == "__main__":
    main()
