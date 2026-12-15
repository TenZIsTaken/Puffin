"""Build scratch-only CBV or CBV+typed-SRV variants for the FSP1 binding trial."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pack

ref = pack.ref
STEM = "7c649c422f6208e4.pixel"
SHAPES = {"Buffer<float4>": "buf", "Texture1D<float4>": "tex1d", "Texture2D<float4>": "tex2d",
          "Texture2DArray<float4>": "tex2darray", "Texture3D<float4>": "tex3d"}
PSV_KINDS = {"buf": 10, "tex1d": 1, "tex2d": 2, "tex2darray": 7, "tex3d": 4}


def audit_psv(data, cbvs, tsrvs):
    """Match DXC's PSV0 declarations to the exact sidecars and original interface."""
    if not 36 <= len(data) <= 65536 or data[:4] != b"DXBC":
        raise ValueError("invalid DXIL container")
    size, parts = struct.unpack_from("<2I", data, 24)
    if size != len(data) or not 1 <= parts <= 32 or 32 + parts * 4 > size:
        raise ValueError("invalid DXIL header")
    table = None
    for at in struct.unpack_from(f"<{parts}I", data, 32):
        if not 32 + parts * 4 <= at <= size - 8:
            raise ValueError("invalid DXIL offset")
        tag, length = struct.unpack_from("<4sI", data, at)
        if at + 8 + length > size:
            raise ValueError("truncated DXIL part")
        if tag == b"PSV0":
            if table is not None:
                raise ValueError("duplicate PSV0")
            table = data[at + 8:at + 8 + length]
    if table is None or len(table) < 12:
        raise ValueError("missing PSV0 binding table")
    offset = 4 + struct.unpack_from("<I", table)[0]
    if offset + 8 > len(table):
        raise ValueError("truncated PSV0 header")
    count, stride = struct.unpack_from("<2I", table, offset)
    if stride != 24 or offset + 8 + count * stride > len(table):
        raise ValueError("unsupported PSV0 binding records")
    records = [struct.unpack_from("<6I", table, offset + 8 + i * stride) for i in range(count)]
    expected = [(2, 0, 0, 0, 13, 0)]
    expected.extend((1, 0, s, s, 14, 0) for s in range(3))
    expected.extend((4, 1, t, t, 11, 0) for t in (252, 253))
    for row in cbvs:
        b = int(row.split()[0])
        expected.append((2, 1, b, b, 13, 0))
    for row in tsrvs:
        reg, _, _, kind = row.split()
        expected.append((3, 2, int(reg), int(reg), PSV_KINDS[kind], 0))
    if sorted(records) != sorted(expected):
        raise ValueError("PSV0 does not match the original interface and generated binding sidecars")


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
    audit_psv(dxil.read_bytes(), cbvs, tsrvs)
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
    audit_psv((args.directory / "translated.dxil").read_bytes(), [], [])
    pack.vertex(args.directory, args.dxc)
    for typed in (False, True):
        candidate = build_variant(args.directory, typed, args.dxc)
        for filmic in (False, True):
            for inline in (False, True):
                pack.create(args.directory, filmic, args.size, args.seed, candidate, 2 if typed else 1, inline)


if __name__ == "__main__":
    main()
