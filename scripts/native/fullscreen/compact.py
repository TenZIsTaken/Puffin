"""Build and audit a private fourth-CBV trial for the reviewed grading PS.

b131,space1 contains 23 original (unclamped) table words and one zero dword.
The register requires its own backing and a 256-byte-aligned GPU address.
This is neither a shader replacement nor an independently playable capture.
"""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import variants

ref = variants.ref
ENTRIES = (
    (1, 42), (1, 41), (1, 40),
    (0, 4), (0, 6), (1, 3),
    (1, 38), (1, 4), (1, 36), (0, 21), (1, 37), (1, 29), (1, 39),
    (1, 22), (1, 18), (1, 32), (1, 24), (1, 35), (1, 6), (1, 31),
    (1, 0), (1, 8), (1, 14), (1, 1), (1, 5), (1, 33),
)
ORIGINAL = "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e"
THREE_CBV = "7adccc5a9eaa1dd237d0420f0e9f9c7905eeb6e325a58692b8d4a4cf8d886d54"
COMPACT = "47335340d789ac73c661cb9f74d795c3ef240898e17ae43d08ab65ce803fd2b1"


def packed(words):
    """Construct the 96-byte payload from a full original lookup observation."""
    if len(words) != 26:
        raise ValueError("expected 26 unmodified GPU table words")
    return struct.pack("<24I", *[ref.u32(x) for x in words][3:], 0)


def lane(i):
    return f"compactSlots[{i // 4}].{'xyzw'[i % 4]}"


def variant(source):
    """Replace only table selection in the existing three-CBV trial."""
    code, cbvs, tsrvs = variants.variant(source, False)
    _, bindings = ref.reference(source)
    if (tuple((int(b["table"] == "B"), b["offset"] // 32) for b in bindings) != ENTRIES
            or any(b["offset"] % 32 for b in bindings) or tsrvs
            or cbvs != ["128 1 42", "129 1 41", "130 1 40"]):
        raise ValueError("changed grading entry order")
    # b0 only contributed the two t252 offsets. Keep the audited t253
    # declaration, three samplers, shift clamp, direct CBVs and arithmetic.
    code = (code[code.index("ByteAddressBuffer t_shifts"):code.index("uint table_word(")]
            + code[code.index("uint raw_shift("):])
    code = code.replace("static const uint HEAP_VIEW_SLOT = 606783u;\n", "")
    code = code.replace("static const uint RAW_MAX_OFFSET = 2147483584u;\n", "")
    code = code.replace("float med3(", "cbuffer Compact : register(b131, space1) "
                        "{ uint4 compactSlots[6]; };\n\nfloat med3(")
    code, count = re.subn(r"^ +const uint tab[AB] = ud\[2\]\.[xy];\n", "", code, flags=re.M)
    if count != 2:
        raise ValueError("changed table bases")
    for i, (name, table, byte, _) in enumerate(ref.RAW):
        prefix = f"uint {name}Word = "
        old = f"{prefix}table_word(tab{table}, {byte}u);"
        if (code.count(old) != 1 or code.count(f"raw_shift({name}Word)") != 1
                or code.count(f"ResourceDescriptorHeap[min({name}Word, NULL_VIEW_SLOT)]") != 1
                or ENTRIES[3 + i] != (int(table == "B"), byte // 32)):
            raise ValueError("changed raw lookup or pre-clamp shift")
        code = code.replace(old, f"{prefix}{lane(i)};")
    for i, binding in enumerate(bindings[6:], 3):
        old = f"view_slot(tab{binding['table']}, {binding['offset']}u)"
        if code.count(old) != 1:
            raise ValueError("changed typed lookup")
        code = code.replace(old, f"min({lane(i)}, NULL_VIEW_SLOT)")
    if (re.search(r"\bt252\b|t_tables|table_word|view_slot|tab[AB]\b|ud\[|UserData", code)
            or code.count("ResourceDescriptorHeap[min(") != 23
            or code.count(", NULL_VIEW_SLOT)]") != 23
            or code.count("t_shifts.Load(min(word, SHIFT_MAX_SLOT) << 2u)") != 1
            or code.count("raw_shift(") != 4
            or code.count("compactSlots[") != 24 or lane(23) in code):
        raise ValueError("unaccounted compact binding")
    return code


def compile_shaders(directory, dxc):
    """Use a new private directory. Never write a runtime sidecar or shader pack."""
    source = ref.SHADER.read_text(encoding="utf-8")
    compact = variant(source)
    trial, cbvs, tsrvs = variants.variant(source, False)
    directory.mkdir(parents=True, exist_ok=False)
    for name, code in (("original", source), ("cbv", trial), ("compact", compact)):
        path = directory / (name + ".hlsl")
        path.write_text(code, encoding="utf-8", newline="\n")
        subprocess.run([dxc, *ref.FLAGS, "-Fo", path.with_suffix(".dxil"),
                        "-Fc", path.with_suffix(".asm"), path], check=True)
    variants.audit_psv((directory / "original.dxil").read_bytes(), [], [])
    variants.audit_psv((directory / "cbv.dxil").read_bytes(), cbvs, tsrvs)


def audit_psv(data):
    """Inspect the actual container. No b0, t252, UAV or other declarations."""
    if not 36 <= len(data) <= 65536 or data[:4] != b"DXBC":
        raise ValueError("invalid container")
    size, count = struct.unpack_from("<II", data, 24)
    end = 32 + count * 4
    if size != len(data) or not 1 <= count <= 32 or end > size:
        raise ValueError("invalid container size")
    parts = {}
    for at in sorted(struct.unpack_from(f"<{count}I", data, 32)):
        if not end <= at <= size - 8:
            raise ValueError("invalid or overlapping container part")
        tag, length = struct.unpack_from("<4sI", data, at)
        end = at + 8 + length
        if end > size or tag in parts:
            raise ValueError("duplicate or truncated container part")
        parts[tag] = data[at + 8:end]
    psv = parts.get(b"PSV0", b"")
    if len(psv) < 12 or not parts.get(b"DXIL") or {b"SHDR", b"SHEX"}.intersection(parts):
        raise ValueError("missing or ambiguous DXIL/PSV0")
    start = 4 + struct.unpack_from("<I", psv)[0]
    if start + 8 + 24 * 8 > len(psv) or struct.unpack_from("<II", psv, start) != (8, 24):
        raise ValueError("expected eight binding records")
    found = [struct.unpack_from("<6I", psv, start + 8 + i * 24) for i in range(8)]
    expected = [(2, 1, b, b, 13, 0) for b in range(128, 132)]
    expected += [(1, 0, s, s, 14, 0) for s in range(3)]
    expected += [(4, 1, 253, 253, 11, 0)]
    if sorted(found) != sorted(expected):
        raise ValueError("unexpected compact PSV0 bindings")


def audit_ir(text):
    """Trace the pinned SDK's SSA. Refuse unfamiliar address forms.

    Validate each heap handle back to a b131 lane. Independently trace each
    raw load back through its own t253 lookup to that lane *before* UMin.
    The static counts include both sides of conditional branches.
    """
    instructions = re.findall(r"^  (%\d+) = (.*)$", text, re.M)
    ir = {key: value.split("  ;")[0] for key, value in instructions}
    if not ir or len(ir) != len(instructions):
        raise ValueError("missing or duplicate SSA result")

    def get(key, pattern):
        m = re.fullmatch(pattern, ir.get(key, ""))
        if m is None:
            raise ValueError(f"unrecognized compact dependency {key}")
        return m.groups()

    def calls(name):
        return [k for k, expr in ir.items() if f"@dx.op.{name}(" in expr]

    def annotation(key):
        src, shape, metadata = get(key, r"call %dx\.types\.Handle @dx\.op\.annotateHandle"
                                 r"\(i32 216, %dx\.types\.Handle (%\d+), %dx\.types\.ResourceProperties "
                                 r"\{ i32 (\d+), i32 (\d+) \}\)")
        return src, (int(shape), int(metadata))

    fixed = {}
    for key in calls("createHandleFromBinding"):
        register, space, kind = get(key, r"call %dx\.types\.Handle @dx\.op\.createHandleFromBinding"
                                    r"\(i32 217, %dx\.types\.ResBind \{ i32 (\d+), i32 \1, i32 (\d+), "
                                    r"i8 (\d+) \}, i32 \1, i1 false\)")
        fixed[key] = (int(kind), int(space), int(register))
    expected = [(2, 1, i) for i in range(128, 132)] + [(3, 0, i) for i in range(3)] + [(0, 1, 253)]
    if sorted(fixed.values()) != sorted(expected):
        raise ValueError("unexpected static IR resource")

    sizes = {128: 1360, 129: 80, 130: 64, 131: 96}
    rows = {}
    for key in calls("cbufferLoadLegacy.i32"):
        handle, row = get(key, r"call %dx\.types\.CBufRet\.i32 @dx\.op\.cbufferLoadLegacy\.i32"
                          r"\(i32 59, %dx\.types\.Handle (%\d+), i32 (\d+)\)")
        src, props = annotation(handle)
        kind, space, b = fixed.get(src, (None,) * 3)
        if (kind, space) != (2, 1) or props != (13, sizes[b]) or int(row) * 16 >= sizes[b]:
            raise ValueError("invalid CBV row or size")
        rows[key] = (b, int(row))
    cbv_loads = Counter(b for b, _ in rows.values())
    if cbv_loads != {128: 41, 129: 1, 130: 3, 131: 15}:
        raise ValueError("unreviewed constant row counts")

    def clamped_lane(clamped, bound):
        word, = get(clamped, rf"call i32 @dx\.op\.binary\.i32\(i32 40, i32 (%\d+), i32 {bound}\)")
        vector, col = get(word, r"extractvalue %dx\.types\.CBufRet\.i32 (%\d+), ([0-3])")
        b, row = rows.get(vector, (None, None))
        if b != 131 or row * 4 + int(col) >= 23:
            raise ValueError("lookup from padding or wrong CBV")
        return row * 4 + int(col)

    heap = {}
    for key in calls("createHandleFromHeap"):
        index, = get(key, r"call %dx\.types\.Handle @dx\.op\.createHandleFromHeap"
                     r"\(i32 218, i32 (%\d+), i1 false, i1 false\)")
        heap[key] = clamped_lane(index, 999999)
    if sorted(heap.values()) != list(range(23)):
        raise ValueError("heap handles do not cover each lane once")

    # Check exact DXIL annotations and the sampler selected at each use.
    shapes = (11, 11, 11, 2, 2, 2, 7, 4, 2, 2, 1, 4, 2, 4, 2, 4, 4, 10, 2, 1, 10, 1, 2)
    annotated = {}
    for key in calls("annotateHandle"):
        src, props = annotation(key)
        if src in heap:
            i = heap[src]
            if props != (shapes[i], 0 if i < 3 else 1033):
                raise ValueError("changed heap resource shape")
            annotated[key] = i
    if sorted(annotated.values()) != list(range(23)):
        raise ValueError("unexpected heap resource annotations")
    images = Counter()
    for op in ("sample", "sampleLevel", "textureLoad", "bufferLoad"):
        for key in calls(op + ".f32"):
            handles = re.findall(r"%dx\.types\.Handle (%\d+)", ir[key])
            sampler = None
            if op.startswith("sample"):
                if len(handles) != 2:
                    raise ValueError("missing sampler")
                src, props = annotation(handles.pop())
                kind, space, sampler = fixed.get(src, (None,) * 3)
                if (kind, space, props) != (3, 0, (14, 0)):
                    raise ValueError("unexpected sampler")
            if len(handles) != 1 or handles[0] not in annotated:
                raise ValueError("unrecognized image source")
            images[op, annotated[handles[0]], sampler] += 1
    expected = Counter()
    for op, lanes, sampler in [
        ("sample", [3, 5, 7, 8, 14, 18, 21, 22], 1), ("sample", [9], 2),
        ("sampleLevel", [10, 10, 10, 11, 13, 15, 16, 19, 19], 1), ("sampleLevel", [12], 0),
        ("textureLoad", [4, 4, 4, 6, 6], None), ("bufferLoad", [17, 20, 20], None),
    ]:
        expected.update((op, i, sampler) for i in lanes)
    if images != expected:
        raise ValueError("changed typed descriptor or sampler usage")

    shifts, raw = {}, []
    for key in calls("rawBufferLoad.i32"):
        handle, address, mask = get(key, r"call %dx\.types\.ResRet\.i32 @dx\.op\.rawBufferLoad\.i32"
                                    r"\(i32 139, %dx\.types\.Handle (%\d+), i32 (%\d+), "
                                    r"i32 undef, i8 (\d+), i32 4\)")
        src, props = annotation(handle)
        if props != (11, 0):
            raise ValueError("raw access through wrong shape")
        if fixed.get(src) == (0, 1, 253) and mask == "1":
            slot, = get(address, r"shl i32 (%\d+), 2")
            shifts[key] = clamped_lane(slot, 2097151)
        elif src in heap:
            offset = 0
            if ir.get(address, "").startswith("add "):
                address, delta = get(address, r"add i32 (%\d+), (\d+)")
                offset = int(delta)
            shift, = get(address, r"extractvalue %dx\.types\.ResRet\.i32 (%\d+), 0")
            if shifts.get(shift) != heap[src]:
                raise ValueError("wrong raw shift source")
            raw.append((heap[src], offset, int(mask)))
        else:
            raise ValueError("unexpected raw buffer")
    if sorted(shifts.values()) != [0, 1, 2] or sorted(raw) != [
        (0, 0, 1), (1, 1520, 1), (2, 0, 1), (2, 16, 15), (2, 32, 15), (2, 48, 3)
    ]:
        raise ValueError("changed shift reads, raw addresses or masks")
    stats = ref.shader_stats(text)["operations"]
    for name, count in (("rawBufferLoad", 9), ("createHandleFromBinding", 8),
                        ("cbufferLoadLegacy", len(rows)), ("createHandleFromHeap", 23)):
        if stats.get(name) != count:
            raise ValueError("unaccounted operation " + name)
    return dict(heap_lanes=sorted(heap.values()), shift_lanes=sorted(shifts.values()),
                raw_lane_offset_mask=sorted(raw), cbv_loads=dict(cbv_loads))


def audit(directory, dxc):
    import blake3

    metadata, text = {}, {}
    for name, size, expected in [("original", 16960, ORIGINAL), ("cbv", 15928, THREE_CBV),
                                 ("compact", 15116, COMPACT)]:
        path = directory / (name + ".dxil")
        blob = path.read_bytes()
        if len(blob) != size or blake3.blake3(blob).hexdigest() != expected:
            raise ValueError("unreviewed SDK output for " + name)
        if name == "compact":
            audit_psv(blob)
        # Read back the emitted container. Never assume a sibling .asm file
        # corresponds to the eventual PSO payload.
        text[name] = subprocess.check_output([dxc, "-dumpbin", path], text=True, encoding="utf-8")
        metadata[name] = dict(bytes=size, blake3=expected, **ref.shader_stats(text[name]))
    for name in ("cbv", "compact"):
        ref.audit(text["original"], text[name], expected_dynamic=23)
    def unchanged(name):
        return {k: v for k, v in metadata[name]["operations"].items() if k not in
                ("rawBufferLoad", "cbufferLoadLegacy", "createHandleFromBinding", "annotateHandle")}
    if unchanged("cbv") != unchanged("compact"):
        raise ValueError("unexpected DXIL operations")
    return dict(flags=ref.FLAGS, shaders=metadata, entries=ENTRIES[3:], pad_u32=0,
                static_audit=audit_ir(text["compact"]), runtime_verified=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new private scratch directory")
    parser.add_argument("--dxc", default="dxc")
    args = parser.parse_args()
    compile_shaders(args.directory, args.dxc)
    report = audit(args.directory, args.dxc)
    (args.directory / "compact.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
