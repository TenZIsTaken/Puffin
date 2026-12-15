"""Build an isolated native binding reference for one fullscreen post-process shader."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess


SHADER = Path(__file__).resolve().parents[1] / "shaders/replace/7c649c422f6208e4.pixel.hlsl"
SOURCE = "a94a91736f69138aef9f245cae86401bd8c06d92220fe7ed301dc18d89575669"
FLAGS = ["-nologo", "-T", "ps_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"]
CBVS = (("mainRows", 1344, 1352), ("jitterRows", 1312, 72), ("displayRows", 1280, 60))
RAW = (("exp", "A", 128, 4), ("frm", "A", 192, 1524), ("tone", "B", 96, 56))
VIEW = re.compile(r"((?:Texture\w+|Buffer)<float4>) (\w+)\s+= ResourceDescriptorHeap\[view_slot\(tab([AB]), (\d+)u\)\];")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def cb_read(name, offset, width):
    if offset % 4 or offset < 0 or not 1 <= width <= 4:
        raise ValueError("invalid cbuffer span")
    row, column = divmod(offset // 4, 4)
    parts = [f"{name}[{row}].{'xyzw'[column:column + width]}"]
    if column + width > 4:
        parts.append(f"{name}[{row + 1}].{'xyzw'[:column + width - 4]}")
        return f"uint{width}({', '.join(parts)})"
    return parts[0]


def direct_constants(body):
    body = re.sub(r"^ +(?:uint cb\d*Base;|ByteAddressBuffer cb\d* = open_cbv.*)\n",
                  "", body, flags=re.M)
    body = re.sub(r"CB([1-4])\((\d+)\)", lambda m: "asfloat(" + cb_read("mainRows", int(m[2]), int(m[1])) + ")", body)
    for old, name, offset, n in (
        ("cb.Load(min(cbBase + 1040u, RAW_MAX_OFFSET))", "mainRows", 1040, 1),
        ("cb520.Load2(min(cb520Base + 64u, RAW_MAX_OFFSET))", "jitterRows", 64, 2),
        ("cb500.Load4(min(cb500Base + 44u, RAW_MAX_OFFSET))", "displayRows", 44, 4),
        ("cb500.Load(min(cb500Base + 12u, RAW_MAX_OFFSET))", "displayRows", 12, 1),
    ):
        if body.count(old) != 1:
            raise ValueError("changed raw cbuffer load")
        body = body.replace(old, cb_read(name, offset, n))
    return body


def reference(source):
    if sha(source.encode()) != SOURCE:
        raise ValueError("unexpected post-process shader, audit all bindings again")
    body = source[source.index("float med3("):]
    headers = ["// Native binding reference. Standalone replay only."]
    headers += [line for line in source.splitlines() if line.startswith("SamplerState ")]
    bindings = []
    for slot, (name, offset, length) in enumerate(CBVS):
        rows = (length + 15) // 16
        headers.append(f"cbuffer C{slot} : register(b{slot}) {{ uint4 {name}[{rows}]; }};")
        bindings.append(dict(register=f"b{slot}", name=name, kind="cbuffer", table="B", offset=offset,
                             required_bytes=length, padded_bytes=rows * 16))
    body = re.sub(r"^ +const uint tab[AB] = ud.*\n", "", direct_constants(body), flags=re.M)

    for slot, (name, table, offset, length) in enumerate(RAW):
        headers.append(f"ByteAddressBuffer {name}Buf : register(t{slot});")
        bindings.append(dict(register=f"t{slot}", name=name + "Buf", kind="raw", table=table,
                             offset=offset, required_bytes=length, rebased=True))
        body = re.sub(rf"^ +(?:uint {name}Word = table_word.*|ByteAddressBuffer {name}Buf = ResourceDescriptorHeap.*)\n",
                      "", body, flags=re.M)
        body = body.replace(f"raw_shift({name}Word)", "0u")

    def fixed(m):
        kind, name, table, offset = m.groups()
        slot = len(bindings) - len(CBVS)
        headers.append(f"{kind} fixed{slot} : register(t{slot});")
        bindings.append(dict(register=f"t{slot}", kind=kind, name=name, table=table, offset=int(offset)))
        return f"{kind} {name} = fixed{slot};"

    body, count = VIEW.subn(fixed, body)
    if count != 20 or re.search(r"ResourceDescriptorHeap|open_cbv|raw_shift|table_word|cb\d*Base|tab[AB]\b|ud\[", body):
        raise ValueError("unaccounted shader dependency")
    return "\n".join(headers) + "\n\n" + body, bindings


def shader_stats(text):
    """Static IR counts include untaken branches and say nothing about GPU time."""
    from collections import Counter

    calls = Counter(re.findall(r"\bcall [^\n]*?@dx\.op\.(\w+)", text))
    return dict(operations=dict(calls), branches=text.count("\n  br "))


def audit(before, after, expected_dynamic=0):
    """Catch unexpected interface and image operation changes before any draw."""
    def signature(text):
        return tuple(re.findall(r"^; (?:SV_Position|TEXCOORD|SV_Target)\s+.*$", text, flags=re.M))

    if not signature(before) or signature(before) != signature(after):
        raise ValueError("changed pixel shader signature")
    a, b = shader_stats(before), shader_stats(after)
    if a["branches"] != b["branches"]:
        raise ValueError("changed branch count")
    for operation in ("sample", "sampleLevel", "textureLoad", "bufferLoad", "storeOutput", "loadInput"):
        if not a["operations"].get(operation) or a["operations"][operation] != b["operations"].get(operation):
            raise ValueError(f"changed operation count for {operation}")
    if (a["operations"].get("createHandleFromHeap") != 26
            or b["operations"].get("createHandleFromHeap", 0) != expected_dynamic):
        raise ValueError("unexpected direct heap access count")
    return {"translated": a, "native": b}


def u32(value):
    if type(value) is not int or not 0 <= value < 2**32:
        raise ValueError("expected a captured unsigned dword")
    return value


def resolve_slots(userdata, table_words, raw_shifts):
    """Map captured GPU dwords to resources and byte ranges for the reference.

    The two maps are keyed by dword index, not GPU virtual address. Texture
    descriptors still need a separate identity, shape and payload check.
    """
    if len(userdata) != 12:
        raise ValueError("expected 12 user data dwords")
    data = list(map(u32, userdata))
    base = {"A": data[8], "B": data[9]}
    _, bindings = reference(SHADER.read_text(encoding="utf-8"))
    for view in bindings:
        address = u32(base[view["table"]] + view["offset"])
        if address % 32:
            raise ValueError("table base must be aligned")
        word = u32(table_words.get(address // 32))
        slot, offset = word, 0
        if view["kind"] == "cbuffer" and (word >> 31):
            slot, offset = 606783, (word << 4) & 0xffffffff
            if offset + view["required_bytes"] - 4 > 2147483584:
                raise ValueError("clamped or wrapped constant load")
        if slot >= 999999:
            raise ValueError("null, clamped or unsupported descriptor")
        if view["kind"] == "raw":
            offset = u32(raw_shifts.get(slot))
            if offset % 4 or offset + view["required_bytes"] > 2**32:
                raise ValueError("unaligned or wrapped raw load")
        view.update(table_index=address // 32, slot=slot, byte_offset=offset)
    return bindings


def build(directory, dxc):
    source = SHADER.read_text(encoding="utf-8")
    native, bindings = reference(source)
    directory.mkdir(parents=True, exist_ok=False)
    report = dict(source_sha256_lf=SOURCE, flags=FLAGS, bindings=bindings, shaders={})
    for name, code in (("translated", source), ("native", native)):
        src = directory / (name + ".hlsl")
        dst = src.with_suffix(".dxil")
        asm = src.with_suffix(".asm")
        src.write_text(code, encoding="utf-8", newline="\n")
        subprocess.run([dxc, *FLAGS, "-Fo", dst, "-Fc", asm, src], check=True)
        report["shaders"][name] = dict(source_sha256=sha(src.read_bytes()), dxil_sha256=sha(dst.read_bytes()),
                                        dxil_size=dst.stat().st_size)
    report["static_counts"] = audit(*((directory / (n + ".asm")).read_text(encoding="utf-8")
                                     for n in ("translated", "native")))
    (directory / "bindings.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report["shaders"], indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new scratch directory")
    parser.add_argument("--dxc", default="dxc")
    args = parser.parse_args()
    build(args.output, args.dxc)
