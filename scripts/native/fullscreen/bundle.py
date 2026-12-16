"""Generate the private fixed-descriptor grading trial and verify SDK DXIL.

The host must preserve the original descriptor bases and three raw byte
shifts. Only a first-party SDK disassembly and this exact reviewed input are
supported. The emitted binary has no runtime installation path.
"""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import fullscreen_reference as ref


ENTRIES = (
    (1, 42), (1, 41), (1, 40),
    (0, 4), (0, 6), (1, 3),
    (1, 38), (1, 4), (1, 36), (0, 21), (1, 37), (1, 29), (1, 39),
    (1, 22), (1, 18), (1, 32), (1, 24), (1, 35), (1, 6), (1, 31),
    (1, 0), (1, 8), (1, 14), (1, 1), (1, 5), (1, 33),
)
KINDS = (11, 11, 11, 2, 2, 2, 7, 4, 2, 2, 1, 4, 2, 4, 2, 4, 4, 10, 2, 1, 10, 1, 2)
RAW = ((0, 0, 1), (1, 1520, 1), (2, 0, 1), (2, 16, 15), (2, 32, 15), (2, 48, 3))
SHIFT_FIELDS = ("(packedShifts & 255u)", "((packedShifts >> 8u) & 255u)", "((packedShifts >> 16u) & 255u)")
SHIFTS = "cbuffer Shifts : register(b131, space1) { uint packedShifts; };"


def need(ok, reason):
    if not ok:
        raise ValueError(reason)


def packed(shifts):
    if len(shifts) != 3 or any(type(s) is not int or s not in (0, 4, 8, 12) for s in shifts):
        raise ValueError("expected three aligned raw byte shifts")
    return shifts[0] | shifts[1] << 8 | shifts[2] << 16


def variant(source):
    """Change only binding declarations and the three rebased zeros."""
    native, bindings = ref.reference(source)
    need(len(bindings) == 26 and all(
        b["table"] == "AB"[table] and b["offset"] == index * 32
        and b["register"] == (f"b{i}" if i < 3 else f"t{i - 3}")
        for i, (b, (table, index)) in enumerate(zip(bindings, ENTRIES, strict=True))),
        "changed native descriptor order")
    head, body = native.split("float med3(")
    for i in range(3):
        old = f"register(b{i})"
        need(head.count(old) == 1, "missing native constant")
        head = head.replace(old, f"register(b{i+128}, space1)")
    for i in range(23):
        old = f"register(t{i})"
        need(head.count(old) == 1, "missing native view")
        head = head.replace(old, f"register(t{i}, space2)")
    for old, name, value in zip(
        ("expBuf.Load(0u)", "frmBuf.Load(1520u + 0u)", "uint toneShift = 0u;"),
        ("exp", "frm", "tone"), SHIFT_FIELDS, strict=True
    ):
        # Only the terminal shift operand is replaced. In particular the
        # zero in the decimal displacement 1520u belongs to the address.
        at = old.rindex("0u")
        original = old[:at] + f"raw_shift({name}Word)" + old[at + 2:]
        need(source.count(original) == 1 and body.count(old) == 1, "changed original raw access")
        body = body.replace(old, old[:at] + value + old[at + 2:])
    return head + SHIFTS + "\n\nfloat med3(" + body


def compile_shaders(directory, dxc):
    source = ref.SHADER.read_text(encoding="utf-8")
    native, _ = ref.reference(source)
    bundle = variant(source)
    directory.mkdir(parents=True, exist_ok=False)
    for name, code in (("original", source), ("native", native), ("bundle", bundle)):
        path = directory / (name + ".hlsl")
        path.write_text(code, encoding="utf-8", newline="\n")
        subprocess.run([str(dxc), *ref.FLAGS, "-Fo", path.with_suffix(".dxil"),
                        "-Fc", path.with_suffix(".asm"), path], check=True, timeout=45)


PINS = {
    "original": (16960, "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e"),
    "native": (15744, "957e29819b2bf198b70ef521063a74bd6e2791d70e302be844450cfc8c8c051c"),
    "bundle": (15984, "30dfff441923b992c3cae67a454015a9f750df1bf45bfec142b4e6c3e440cfbe"),
}
CB_SIZES = {128: 1360, 129: 80, 130: 64, 131: 4}
NATIVE_BODY = "c91539db7a5a2ad1c0e9dc1ccf83cafec2876a26983f4cb8c2c29ee51dbc2741"
BIND = re.compile(r"call %dx\.types\.Handle @dx\.op\.createHandleFromBinding"
                  r"\(i32 217, %dx\.types\.ResBind \{ i32 (\d+), i32 \1, i32 (\d+), "
                  r"i8 (\d+) \}, i32 \1, i1 false\)")
REF = re.compile(r"%(\d+)\b")


def audit_psv(blob):
    """Check the actual SDK container independently of HLSL declarations."""
    need(36 <= len(blob) <= 65536 and blob[:4] == b"DXBC", "invalid container")
    size, count = struct.unpack_from("<II", blob, 24)
    end = 32 + count * 4
    need(size == len(blob) and count == 6 and end <= size, "invalid DXBC size or part count")
    parts = {}
    for at in sorted(struct.unpack_from(f"<{count}I", blob, 32)):
        need(at == end and at % 4 == 0 and at <= size - 8, "noncontiguous or misaligned container")
        tag, length = struct.unpack_from("<4sI", blob, at)
        end = at + 8 + length
        need(length and end <= size and tag not in parts, "duplicate or truncated part")
        parts[tag] = blob[at + 8:end]
    need(end == size and parts.keys() == {b"SFI0", b"ISG1", b"OSG1", b"PSV0", b"HASH", b"DXIL"},
         "unexpected executable or container part")
    need(parts[b"SFI0"] == bytes(8), "unexpected shader feature requirement")
    psv = parts[b"PSV0"]
    need(len(psv) >= 64 + 30 * 24 and struct.unpack_from("<I", psv)[0] == 52
         and struct.unpack_from("<II", psv, 56) == (30, 24), "unexpected PSV0 format")
    actual = [struct.unpack_from("<6I", psv, 64 + i * 24) for i in range(30)]
    expected = [(2, 1, reg, reg, 13, 0) for reg in CB_SIZES]
    expected += [(1, 0, s, s, 14, 0) for s in range(3)]
    expected += [(4 if t < 3 else 3, 2, t, t, kind, 0) for t, kind in enumerate(KINDS)]
    need(actual == expected, "unexpected binding type, register, space, extent or flags")
    return len(actual)


def body(text):
    """Retain every executable statement, merge edge, flag and terminator."""
    entry = "define void @main() {"
    need(len(text) < 2 ** 20 and text.count(entry) == len(re.findall(r"^define ", text, re.M)) == 1,
         "expected one main")
    main, metadata = text.split(entry)[1].split("\n}\n", 1)
    tags = {}
    for tag, definition in re.findall(r"^!(\d+) = (.+)$", metadata, re.M):
        need(tag not in tags, "duplicate metadata")
        tags[tag] = definition
    hints = {}

    def normalize(match):
        name, index = match.groups()
        if name == "precise":
            need(tags.get(index) == "!{i32 1}", "changed precision mode")
            return "!dx.precise !enabled"
        need(tags.get(index) == f'distinct !{{!{index}, !"dx.controlflow.hints", i32 1}}', "changed branch hint")
        return f"!dx.controlflow.hints !hint{hints.setdefault(index, len(hints))}"

    result, seen = [], {"%0"}
    for line in main.splitlines():
        if not line.strip():
            continue
        if label := re.fullmatch(r"; <label>:(\d+)\s*; preds = %\d+(?:, %\d+)*", line):
            key, op = "%" + label[1], "<label>"
        else:
            op = line.split(";", 1)[0].strip()
            need(op and '"' not in op, "unreviewed listing line")
            op = re.sub(r"!dx\.(precise|controlflow\.hints) !(\d+)", normalize, op)
            row = re.fullmatch(r"(%\d+) = (.+)", op)
            key, op = row.groups() if row else (None, op)
        if key is not None:
            need(key not in seen, "duplicate assignment or label")
            seen.add(key)
        result.append((key, op))
    return result


def canonical(rows):
    """Rename only numeric SSA and label IDs, including loop/phi references."""
    mapping = {"%0": "%0"}
    for key, _ in rows:
        if key is not None:
            mapping[key] = "%" + str(len(mapping))

    def rename(match):
        need(match[0] in mapping, "use of removed address or undefined SSA")
        return mapping[match[0]]
    return [(mapping.get(key), REF.sub(rename, op)) for key, op in rows]


def body_sha(rows):
    return ref.sha(json.dumps(rows, separators=(",", ":")).encode())


def check_dominance(rows, added):
    """The projection below erases these nodes. Validate their placement first."""
    block = "%0"
    owners, labels, targets = {}, {block}, {}
    for i, (k, op) in enumerate(rows):
        if op == "<label>":
            block = k
            labels.add(block)
        if k is not None:
            owners[k] = block, i
        if op.startswith(("br ", "ret ")):
            targets[block] = re.findall(r"label (%\d+)", op)
    need(len(labels) == 67 and labels == targets.keys(), "unrecognized block coverage")
    pred = {b: set() for b in labels}
    for b, successors in targets.items():
        for succ in successors:
            need(succ in labels and succ != "%0", "invalid successor")
            pred[succ].add(b)
    dom = {b: labels.copy() for b in labels}
    dom["%0"] = {"%0"}
    changed = True
    while changed:
        changed = False
        for b in labels - {"%0"}:
            need(pred[b], "unreachable block")
            d = {b} | set.intersection(*(dom[p] for p in pred[b]))
            if dom[b] != d:
                changed = True
                dom[b] = d
    block = "%0"
    for i, (k, op) in enumerate(rows):
        if op == "<label>":
            block = k
        for ref_id in REF.finditer(op):
            arg = ref_id[0]
            if arg in added or k in added:
                owner, pos = owners.get(arg, (None, None))
                need(owner in dom[block] and (owner != block or pos < i) and pos is not None,
                     "shift dependency does not dominate its use")


def dependencies(rows):
    ir = dict(rows)

    def get(key, pattern):
        match = re.fullmatch(pattern, ir.get(key, ""))
        need(match, f"unexpected SDK dependency at {key}")
        return match.groups()

    def calls(name):
        return [k for k, op in rows if f"@dx.op.{name}(" in op]

    fixed, annotation, cbvs = {}, {}, {}
    drop, edits = set(), {}
    for k in calls("createHandleFromBinding"):
        reg, space, family = map(int, get(k, BIND))
        fixed[k] = (family, space, reg)
        if fixed[k] == (2, 1, 131):
            drop.add(k)
        else:
            # Reverse just the three CBV and 23 SRV register relocations.
            index = reg - 128 if family == 2 else reg
            # DXC prints t0,space0 as an all-zero initializer.
            bind = "zeroinitializer" if family == index == 0 else f"{{ i32 {index}, i32 {index}, i32 0, i8 {family} }}"
            edits[k] = ("call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, "
                        f"%dx.types.ResBind {bind}, "
                        f"i32 {index}, i1 false)")
    expected = [(2, 1, b) for b in CB_SIZES] + [(3, 0, s) for s in range(3)] + [(0, 2, t) for t in range(23)]
    need(sorted(fixed.values()) == sorted(expected) and not calls("createHandleFromHeap"), "changed fixed resources")
    for k in calls("annotateHandle"):
        src, shape, meta = get(k, r"call %dx\.types\.Handle @dx\.op\.annotateHandle"
                               r"\(i32 216, %dx\.types\.Handle (%\d+), %dx\.types\.ResourceProperties "
                               r"\{ i32 (\d+), i32 (\d+) \}\)")
        need(src in fixed, "unknown resource handle")
        family, _, reg = fixed[src]
        if family == 2:
            props = (13, CB_SIZES[reg])
            if reg == 131:
                drop.add(k)
        elif family == 3:
            props = 14, 0
        else:
            props = KINDS[reg], 0 if reg < 3 else 1033
        need((int(shape), int(meta)) == props, "changed resource annotation")
        annotation[k] = (family, reg)
    for k in calls("cbufferLoadLegacy.i32"):
        handle, row = get(k, r"call %dx\.types\.CBufRet\.i32 @dx\.op\.cbufferLoadLegacy\.i32"
                          r"\(i32 59, %dx\.types\.Handle (%\d+), i32 (\d+)\)")
        family, reg = annotation.get(handle, (None, None))
        need(family == 2 and int(row) * 16 < CB_SIZES[reg], "invalid constant row")
        cbvs[k] = reg
    counts = Counter(cbvs.values())
    need(counts == {128: 41, 129: 1, 130: 3, 131: 3}, "changed CBV loads")
    reads = [v for v in cbvs if cbvs[v] == 131]
    raw = []
    for k in calls("rawBufferLoad.i32"):
        handle, address, mask = get(k, r"call %dx\.types\.ResRet\.i32 @dx\.op\.rawBufferLoad\.i32"
                                    r"\(i32 139, %dx\.types\.Handle (%\d+), i32 (%\d+), "
                                    r"i32 undef, i8 (\d+), i32 4\)")
        family, lane = annotation.get(handle, (None, None))
        need(family == 0 and lane < 3, "unknown raw SRV")
        shift, offset = address, 0
        if ir.get(shift, "").startswith("add "):
            shift, offset = get(address, r"add nuw nsw i32 (%\d+), (\d+)")
            offset = int(offset)
            drop.add(address)
        value, = get(shift, r"and i32 (%\d+), 255")
        drop.add(shift)
        if lane != 0:
            drop.add(value)
            value, = get(value, rf"lshr i32 (%\d+), {lane * 8}")
        vector, = get(value, r"extractvalue %dx\.types\.CBufRet\.i32 (%\d+), 0")
        need(vector == reads[lane], "wrong packed root read or field")
        drop.update((value, vector))
        raw.append((lane, offset, int(mask)))
        edits[k] = ir[k].replace(f", i32 {address},", f", i32 {offset},")
    need(tuple(raw) == RAW and len(drop) == 17, "unexpected raw offset, mask, order or dependency")
    images = []
    for k, op in rows:
        call = re.search(r"@dx\.op\.(sample|sampleLevel|textureLoad|bufferLoad)\.f32\(", op)
        if not call:
            continue
        handles = [annotation.get(h, (None, None)) for h in re.findall(r"%dx\.types\.Handle (%\d+)", op)]
        sampled = call[1].startswith("sample")
        need(len(handles) == 1 + sampled and handles[0][0] == 0 and handles[0][1] >= 3
             and (not sampled or handles[1][0] == 3), "wrong view or sampler")
        images.append((call[1], handles[0][1], handles[1][1] if sampled else None))
    wanted = Counter()
    for kind, indices, sampler in [
        ("sample", [3, 5, 7, 8, 14, 18, 21, 22], 1), ("sample", [9], 2),
        ("sampleLevel", [10, 10, 10, 11, 13, 15, 16, 19, 19], 1), ("sampleLevel", [12], 0),
        ("textureLoad", [4, 4, 4, 6, 6], None), ("bufferLoad", [17, 20, 20], None),
    ]:
        wanted.update((kind, i, sampler) for i in indices)
    need(Counter(images) == wanted, "changed typed image or sampler usage")
    check_dominance(rows, drop)
    projected = canonical([(k, edits.get(k, op)) for k, op in rows if k not in drop])
    proof = dict(cbv_loads=dict(counts), shift_bits=[0, 8, 16], raw_lane_offset_mask=raw,
                 typed_view_sampler=images, added_instructions=len(drop), native_body_sha256=body_sha(projected))
    return projected, proof


def audit_ir(text, native=None):
    rows = body(text)
    projected, proof = dependencies(rows)
    need(proof["native_body_sha256"] == NATIVE_BODY, "unreviewed change to projected native body")
    if native is not None:
        need(projected == canonical(body(native)), "native and projected instructions differ")
    proof["compared_rows_including_labels"] = len(projected)
    return proof


def audit(directory, dxc):
    import blake3

    source = ref.SHADER.read_text(encoding="utf-8")
    native, _ = ref.reference(source)
    inputs = {"original": source, "native": native, "bundle": variant(source)}
    shaders, texts = {}, {}
    for name, (size, pin) in PINS.items():
        path = directory / (name + ".dxil")
        need(path.with_suffix(".hlsl").read_bytes() == inputs[name].encode(), "source mismatch for " + name)
        blob = path.read_bytes()
        need(len(blob) == size and blake3.blake3(blob).hexdigest() == pin, "unreviewed SDK output for " + name)
        if name == "bundle":
            records = audit_psv(blob)
        text = subprocess.check_output([str(dxc), "-dumpbin", path], text=True, encoding="utf-8", timeout=30)
        need(path.read_bytes() == blob, "binary changed during SDK inspection")
        texts[name] = text
        shaders[name] = dict(bytes=size, blake3=pin, dxil_sha256=ref.sha(blob),
                             source_sha256=ref.sha(inputs[name].encode()), **ref.shader_stats(text))
    for name in ("native", "bundle"):
        ref.audit(texts["original"], texts[name])
    proof = audit_ir(texts["bundle"], texts["native"])
    return dict(shaders=shaders, flags=ref.FLAGS, entries=ENTRIES, psv_records=records,
                cb_sizes=CB_SIZES, srv_kinds=KINDS, static_audit=proof,
                root_b131="exp_bytes | frm_bytes << 8 | tone_bytes << 16. Upper byte zero.",
                allowed_shift_bytes=[0, 4, 8, 12], runtime_verified=False)


def write_report(directory, dxc):
    result = audit(directory, dxc)
    with (directory / "bundle.json").open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="fresh private SDK output directory")
    parser.add_argument("--dxc", default="dxc")
    parser.add_argument("--audit-only", action="store_true", help="read and recheck a previous generation")
    args = parser.parse_args()
    if args.audit_only:
        report = audit(args.directory, args.dxc)
    else:
        compile_shaders(args.directory, args.dxc)
        report = write_report(args.directory, args.dxc)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
