"""Create a private, fixed-profile native RR correctness executable."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
RR = HERE.parent
SDK = {"nvsdk_ngx_defs.h": "ea23f33497cd274860d1c25a97644fce807dcb0037c594547203343103fad03e",
       "nvsdk_ngx_params.h": "943bc8cc5cdae03b6303016fbad3183636f2335ae27a2d18776798c3b4efabbc"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pinned(file, expected):
    text = file.read_text("utf8")
    if digest(text.encode()) != expected:
        raise ValueError(f"review profile and binding contract before updating {file}")
    return text


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fresh", type=Path)
    ap.add_argument("sdk", type=Path)
    options = ap.parse_args()
    out = options.fresh.resolve()
    sdk = options.sdk.resolve(strict=True)
    for name, expected in SDK.items():
        if digest((sdk / name).read_bytes()) != expected:
            raise ValueError(f"unexpected SDK header {name}")
    # Resolve by absolute file under -IB, independent of the caller's module path.
    spec = importlib.util.spec_from_file_location("rr_guide", RR / "build.py")
    guide = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(guide)
    original = guide.control()
    sharpen = RR.parents[2] / "crates/larp-gpu/src/sharpen.rs"
    rust = pinned(sharpen, "44200a1173154940dba38e6a8eb223372a75ba5a93f2ad0562f396a61772d06e")
    body = rust.split('const SHADER_BODY: &str = r#"', 1)[1].split('"#;', 1)[0]
    hdr = "#define SHARPEN_HDR 1\n#define SHARPEN_CAS 0\n#define SHARPEN_RCAS_TILE 0\n" + body
    guides = RR / "guides_ordered.hlsl"
    rcas = RR.parent / "rcas.hlsl"
    pinned(guides, "45c87deff7423901e59b84a5c7713b4168e5641ecc371be6a92bd5d8c81ebd08")
    pinned(rcas, "c44bb1f7db3f12f7b67090f6519d01caa75a1738a52924281a2a34554837c7af")
    dxc, cl = (shutil.which(x + ".exe") for x in ("dxc", "cl"))
    if not dxc or not cl:
        raise RuntimeError("use x64 VS and Windows SDK tools")
    out.mkdir()
    inputs = (Path(__file__), HERE / "session.hpp", HERE / "replay.cpp", HERE / "timestamps.hpp", RR / "sequence.hpp",
              RR / "device/passes.hpp", RR / "device/programs.hpp", RR.parent / "select-raw/context.hpp",
              RR / "build.py", guide.CONVERT, sharpen, guides, rcas, Path(dxc), Path(cl))
    receipt = dict(sdk=SDK, commands=[], inputs={str(x): digest(x.read_bytes()) for x in inputs},
                   fxc=[digest(x.encode()) for x in (original, hdr)], artifacts={})

    def run(*args):
        command = list(map(str, args))
        receipt["commands"].append(command)
        subprocess.run(command, cwd=out, check=True)

    header = [f'constexpr char {name}[] = R"FXC({source})FXC";'
              for name, source in (("guideControl", original), ("hdrControl", hdr))]
    for name, path, flags in [
            ("guideNative", guides, ["GUIDE_FLAGS=15", "GUIDE_CAMERA=1", "GUIDE_LAYOUT=0", "GUIDE_POLY=0"]),
            ("hdrNative", rcas, ["RCAS_ORDERED=1"])]:
        shader = out / (name + ".dxil")
        run(dxc, "-E", "main", "-T", "cs_6_6", "-O3", "-Ges", "-WX", "-HV", "2021",
            *("-D" + flag for flag in flags), "-Fo", shader, path)
        code = shader.read_bytes()
        receipt["artifacts"][shader.name] = digest(code)
        header.append(f"constexpr unsigned char {name}[] = {{")
        header.extend(",".join(map(str, code[i:i+32])) + "," for i in range(0, len(code), 32))
        header.append("};")
    (out / "profiles.hpp").write_bytes(("\n".join(header) + "\n").encode())
    run(cl, "/nologo", "/O2", "/std:c++20", "/permissive-", "/W4", "/WX", "/utf-8", "/EHsc",
        "/I" + str(out), "/external:I" + str(sdk), "/external:W0", HERE / "replay.cpp",
        "d3d12.lib", "d3dcompiler.lib", "dxgi.lib", "bcrypt.lib")
    for name in ("profiles.hpp", "replay.exe"):
        receipt["artifacts"][name] = digest((out / name).read_bytes())
    (out / "build.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf8")
    print(json.dumps(receipt["artifacts"]))


if __name__ == "__main__":
    main()
