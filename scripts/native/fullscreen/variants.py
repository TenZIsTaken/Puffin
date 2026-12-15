"""Build scratch-only CBV or CBV+typed-SRV variants for the FSP1 binding trial."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pack

ref = pack.ref
STEM = "7c649c422f6208e4.pixel"
SHAPES = {"Buffer<float4>": "buf", "Texture1D<float4>": "tex1d", "Texture2D<float4>": "tex2d",
          "Texture2DArray<float4>": "tex2darray", "Texture3D<float4>": "tex3d"}


def variant(source, typed):
    _, bindings = ref.reference(source)
    # Keep the release b0, t252, t253 and sampler declarations. The three raw
    # buffer views must still read the per-slot byte offsets, including zero.
    header = (source[source.index("cbuffer UserData"):source.index("ByteAddressBuffer open_cbv")]
              + source[source.index("uint raw_shift("):source.index("#define CB4")])
    body = ref.direct_constants(source[source.index("float med3("):])
    declarations, cbvs, tsrvs = [], [], []
    for slot, (name, offset, size) in enumerate(ref.CBVS):
        reg = 128 + slot
        declarations.append(f"cbuffer C{slot} : register(b{reg}, space1) {{ uint4 {name}[{(size + 15) // 16}]; }};")
        cbvs.append(f"{reg} 1 {offset // 32}")

    def table(m):
        kind, name, table_id, offset = m.groups()
        reg = len(tsrvs)
        view = bindings[6 + reg]
        if (view["kind"], view["name"], view["table"], view["offset"]) != (kind, name, table_id, int(offset)):
            raise ValueError("changed binding order")
        declarations.append(f"{kind} promoted{reg} : register(t{reg}, space2);")
        tsrvs.append(f"{reg} {int(table_id == 'B')} {int(offset) // 32} {SHAPES[kind]}")
        return f"{kind} {name} = promoted{reg};"

    if typed:
        body, n = ref.VIEW.subn(table, body)
        if n != 20:
            raise ValueError("unexpected typed view count")
    if body.count("raw_shift(") != 3 or "open_cbv" in body or body.count("ResourceDescriptorHeap[") != (3 if typed else 23):
        raise ValueError("unexpected dynamic bindings")
    return header + "\n".join(declarations) + "\n\n" + body, cbvs, tsrvs


def build_variant(directory, typed, dxc):
    code, cbvs, tsrvs = variant(ref.SHADER.read_text(encoding="utf-8"), typed)
    payload = directory / ("cbv-typed" if typed else "cbv")
    payload.mkdir()
    src = directory / f"{payload.name}.hlsl"
    asm = src.with_suffix(".asm")
    src.write_text(code, encoding="utf-8", newline="\n")
    dxil = payload / f"{STEM}.dxil"
    subprocess.run([dxc, *ref.FLAGS, "-Fo", dxil, "-Fc", asm, src], check=True)
    before = (directory / "translated.asm").read_text(encoding="utf-8")
    after = asm.read_text(encoding="utf-8")
    # Same interface, image reads and outputs. Retain all dynamic raw handles.
    report = ref.audit(before, after, expected_dynamic=3 if typed else 23)
    for ext, rows in (("cbvs", cbvs), ("tsrvs", tsrvs)):
        if rows:
            (payload / f"{STEM}.{ext}").write_text("\n".join(rows) + "\n", encoding="ascii", newline="\n")
    hashes = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in payload.iterdir()}
    (directory / f"{payload.name}.json").write_text(
        json.dumps(dict(files=hashes, static_counts={"replacement": report["translated"],
                                                    "candidate": report["native"]}), indent=2) + "\n", encoding="utf-8")
    return dxil


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new scratch directory, never a runtime folder")
    parser.add_argument("--dxc", default="dxc")
    parser.add_argument("--size", choices=pack.SIZES, default="small")
    parser.add_argument("--seed", type=int, default=517)
    args = parser.parse_args()
    ref.build(args.directory, args.dxc)
    pack.vertex(args.directory, args.dxc)
    for typed in (False, True):
        candidate = build_variant(args.directory, typed, args.dxc)
        for filmic in (False, True):
            for inline in (False, True):
                pack.create(args.directory, filmic, args.size, args.seed, candidate, 2 if typed else 1, inline)


if __name__ == "__main__":
    main()
