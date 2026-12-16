"""Build synthetic fixed-vs-hoisted packs and an isolated comparator source."""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent), str(HERE.parents[2])]
import adapter
import fullscreen_reference as ref
import pack
import strip_case


def fragments():
    fixed, bindings = ref.reference(ref.SHADER.read_text(encoding="utf-8"))
    expected = {
        "b0": ("mainRows", "cbuffer", "B", 1344),
        "t0": ("expBuf", "raw", "A", 128),
        "t1": ("frmBuf", "raw", "A", 192),
        "t3": ("sceneTex", "Texture2D<float4>", "B", 1216),
        "t4": ("lutParamTex", "Texture2D<float4>", "B", 128),
    }
    actual = {v["register"]: (v["name"], v["kind"], v["table"], v["offset"]) for v in bindings}
    if len(actual) != 26 or any(actual.get(k) != v for k, v in expected.items()):
        raise ValueError("unexpected fixed stage mapping")
    for marker in ("struct PSInput", "    // Vignette falloff"):
        if fixed.count(marker) != 1:
            raise ValueError("changed reference boundaries")
    header = fixed[:fixed.index("struct PSInput")]
    tail = fixed[fixed.index("    // Vignette falloff"):].rstrip()
    if not tail.endswith("\n}"):
        raise ValueError("changed function boundary")
    tail = tail[:-1]
    for line in ("    const float expScale = asfloat(expBuf.Load(0u));",
                 "    const uint noiseLayer = frmBuf.Load(1520u + 0u) & 31u;"):
        tail = adapter.once(tail, line + "\n", "")
    if re.search(r"\b(?:expBuf|frmBuf|r290|r2a0|r2b0|r2d0|r2f0|r310|cb320)\b", tail):
        raise ValueError("unhandled dependency after lifting the uniform expressions")
    return {"bindings.hlsli": header, "grading.hlsli": tail}


def envelope(original, programs, strip=False):
    """Keep the exact resource byte stream of a trusted synthetic FSR1 pack."""
    if original[:4] != b"FSR1" or ref.sha(original[:-32]) != original[-32:].hex():
        raise ValueError("invalid FSR1 envelope")
    pos = 20
    old = []
    for _ in range(3):
        length, = struct.unpack_from("<I", original, pos)
        pos += 4
        if not 32 <= length <= 65536 or pos + length > len(original) - 32:
            raise ValueError("short FSR1 program")
        old.append(original[pos:pos + length])
        pos += length
    if not (old[0] == programs["vertex"] and old[1] == programs["translated"] and old[2] == programs["native"]):
        raise ValueError("unexpected FSR1 program")
    data = bytearray((b"FST1" if strip else b"FSH1") + original[4:20])
    control = ("strip_vertex", "translated") if strip else ("vertex", "native")
    for name in (*control, "hoisted_pixel", "hoisted_vertex"):
        shader = programs[name]
        if not 32 <= len(shader) <= 65536 or shader[:4] != b"DXBC":
            raise ValueError(f"invalid {name} container")
        data.extend(struct.pack("<I", len(shader)))
        data.extend(shader)
    if strip:
        data.extend(struct.pack("<I", len(strip_case.VERTICES)))
        data.extend(strip_case.VERTICES)
    data.extend(memoryview(original)[pos:-32])
    data.extend(bytes.fromhex(ref.sha(data)))
    return data


def audit(folder, strip=False):
    # Count static call sites across both stages. A load in a disjoint
    # branch is still counted. This does not measure execution frequency.
    stats = {}
    for name in ("native", "hoisted_vertex", "hoisted_pixel"):
        stats[name] = ref.shader_stats((folder / (name + ".asm")).read_text(encoding="utf-8"))
    old, vs, ps = [v["operations"] for v in stats.values()]
    for op in ("sample", "sampleLevel", "textureLoad", "bufferLoad", "rawBufferLoad"):
        if old.get(op, 0) != vs.get(op, 0) + ps.get(op, 0):
            raise ValueError(f"changed number of {op} calls")
    if (vs.get("textureLoad") != 2 or vs.get("rawBufferLoad") != 2
            or any(vs.get(op) for op in ("sample", "sampleLevel", "bufferLoad"))
            or any(s.get("createHandleFromHeap") for s in (old, vs, ps))
            or old.get("storeOutput") != 4 or ps.get("storeOutput") != 4
            or vs.get("storeOutput") != 33):
        raise ValueError(f"unexpected distribution of loads or outputs: {stats}")
    if strip:
        control = ref.shader_stats((folder / "strip_vertex.asm").read_text(encoding="utf-8"))
        if (vs.get("loadInput") != 2 or control["operations"].get("loadInput") != 2
                or control["operations"].get("storeOutput") != 9):
            raise ValueError("expected a two-component strip input and all original outputs")
        stats["strip_vertex"] = control
    return stats


def write_sources(folder, strip=False):
    parts = fragments()
    for stem in ("pixel", "vertex"):
        parts[f"hoisted_{stem}.hlsl"] = (HERE / (stem + ".hlsl")).read_text(encoding="utf-8")
    parts["surface.hlsli"] = (HERE / "surface.hlsli").read_text(encoding="utf-8")
    parts["hoisted.cpp"] = adapter.source()
    if strip:
        parts["strip_vertex.hlsl"] = strip_case.vertex(pack.VERTEX)
        parts["hoisted_vertex.hlsl"] = strip_case.vertex(parts["hoisted_vertex.hlsl"])
        parts["hoisted.cpp"] = strip_case.source(parts["hoisted.cpp"])
    for name, code in parts.items():
        with (folder / name).open("x", encoding="utf-8", newline="\n") as f:
            f.write(code)
    return {name: ref.sha(code.encode()) for name, code in parts.items()}


def generate(folder, size, seed, dxc, strip=False):
    if not 0 <= seed < 2**32 or size not in pack.SIZES:
        raise ValueError("invalid grid or seed")
    # The sibling generates A/B and the original FSR1 synthetic vertex.
    # Preserve them as an independent cross-check on our fixed-layout A.
    ref.build(folder, dxc)
    pack.vertex(folder, dxc)
    magic = "FST1" if strip else "FSH1"
    report = dict(format=magic, seed=seed, size=size, synthetic=True, sources=write_sources(folder, strip),
                  flags={}, programs={}, packs={})
    stages = [("hoisted_vertex", "vs_6_6"), ("hoisted_pixel", "ps_6_6")]
    if strip:
        stages.append(("strip_vertex", "vs_6_6"))
    for stem, profile in stages:
        flags = [profile if f == "ps_6_6" else f for f in ref.FLAGS]
        report["flags"][stem] = flags
        subprocess.run([dxc, *flags, "-Fo", folder / (stem + ".dxil"), "-Fc", folder / (stem + ".asm"),
                        folder / (stem + ".hlsl")], check=True)
    report["static_counts"] = audit(folder, strip)
    names = ("vertex", "translated", "native", *(stem for stem, _ in stages))
    programs = {name: (folder / (name + ".dxil")).read_bytes() for name in names}
    report["programs"] = {name: ref.sha(code) for name, code in programs.items()}
    for filmic, mode in enumerate(("legacy", "filmic")):
        pack.create(folder, bool(filmic), size, seed)
        original = (folder / (mode + ".fsr")).read_bytes()
        data = envelope(original, programs, strip)
        with (folder / (mode + ".fsh")).open("xb") as f:
            f.write(data)
        report["packs"][mode] = {"FSR1": original[-32:].hex(), magic: data[-32:].hex()}
    (folder / "hoisted.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new private scratch directory")
    parser.add_argument("--dxc", default="dxc")
    parser.add_argument("--size", choices=pack.SIZES, default="small")
    parser.add_argument("--seed", type=int, default=517)
    parser.add_argument("--strip", action="store_true", help="FST1 original bindless vs hoisted at strip offset 3")
    options = parser.parse_args()
    generate(options.directory.resolve(), options.size, options.seed, options.dxc, options.strip)
